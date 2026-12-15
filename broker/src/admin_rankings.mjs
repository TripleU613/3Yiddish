// Admin API (/api/v1/admin/*) with double auth gate + immutable admin_audit_log,
// and Public Vue 3 Rankings API (/api/v1/rankings/*) with strict opt-in privacy.

import { CREDIT_RATES, getSystemSetting, recordLedgerMutation, setSystemSetting, utcDayKey } from "./credits.mjs";

const SAFE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

function parseAdminIds(env) {
  return new Set(
    String(env.ADMIN_JTECH_USER_IDS || "")
      .split(",")
      .map(s => s.trim())
      .filter(s => /^[1-9]\d*$/.test(s))
      .map(Number)
  );
}

async function audit(sql, makeId, hashFn, request, adminUserId, action, targetType, targetId, detailObj, nowSec) {
  const ip = request.headers.get("cf-connecting-ip") || "unknown";
  const ipHash = await hashFn("ip:" + ip);
  await sql(
    "INSERT INTO admin_audit_log(id, admin_jtech_user_id, action, target_type, target_id, detail_json, ip_hash, created_at) VALUES(?,?,?,?,?,?,?,?)",
    makeId("aud"),
    adminUserId,
    action,
    targetType,
    String(targetId),
    detailObj ? JSON.stringify(detailObj) : null,
    ipHash.slice(0, 24),
    nowSec
  ).run();
}

export async function handlePublicRankings(route, url, sql, headers) {
  if (route === "GET rankings/contributors") {
    const windowParam = url.searchParams.get("window") || "all";
    const nowSec = Math.floor(Date.now() / 1000);
    const since =
      windowParam === "week" ? nowSec - 7 * 86400 : windowParam === "month" ? nowSec - 30 * 86400 : 0;

    // Strictly opt-in ONLY (leaderboard_opt_in = 1), banned users & frozen farmers excluded.
    // Returns ZERO PII: never exposes jtech_user_id, email, or credit balance!
    const rows = (
      await sql(
        `SELECT u.jtech_username, u.display_name, u.canary_seen, u.canary_passed,
                (SELECT COUNT(*) FROM contribute_corrections c
                  WHERE c.user_id = u.jtech_user_id AND c.status = 'accepted' AND c.created_at >= ?) AS corr_ok,
                (SELECT COALESCE(SUM(z.approved_clean_minutes), 0) FROM zip_submissions z
                  WHERE z.user_id = u.jtech_user_id AND z.status = 'approved' AND z.updated_at >= ?) AS zip_mins
           FROM users u
          WHERE u.leaderboard_opt_in = 1 AND u.banned_at IS NULL AND u.earning_frozen = 0`,
        since,
        since
      ).all()
    ).results || [];

    const ranked = [];
    for (const r of rows) {
      const corrOk = Number(r.corr_ok || 0);
      const zipMins = Number(r.zip_mins || 0);
      const totalVerified = corrOk + (zipMins > 0 ? 5 : 0);
      const canarySeen = Number(r.canary_seen || 0);
      const canaryAcc = canarySeen > 0 ? Number(r.canary_passed || 0) / canarySeen : 1.0;
      if (totalVerified < 5 || canaryAcc < 0.85) continue;
      const qualMult = Math.max(0, Math.min(1, (canaryAcc - 0.7) / 0.3));
      const points = Math.floor(corrOk * 10 * qualMult + zipMins * 25);
      if (points <= 0) continue;
      const tier = points >= 5000 ? "Platinum" : points >= 1500 ? "Gold" : points >= 400 ? "Silver" : "Builder";
      ranked.push({
        display_name: (r.display_name && r.display_name.trim()) || `@${r.jtech_username}`,
        points,
        tier_badge: tier,
        accepted_clips_count: corrOk,
        approved_zip_minutes: zipMins,
      });
    }
    ranked.sort((a, b) => b.points - a.points || a.display_name.localeCompare(b.display_name));
    const contributors = ranked.slice(0, 100).map((item, i) => ({ rank: i + 1, ...item }));
    return Response.json({ window: windowParam, contributors }, { headers });
  }

  if (route === "GET rankings/benchmark") {
    const sealed = await sql("SELECT COUNT(*) AS n FROM bench_sealed").first();
    const runs = (
      await sql(
        "SELECT id, model_name, ww100, ci95, conversational, lk, fast_yinglish, silence_fp, hosted_or_local, clips_count, speakers_count, created_at FROM bench_runs ORDER BY ww100 ASC, created_at DESC LIMIT 50"
      ).all()
    ).results || [];
    return Response.json(
      {
        metric: "WW/100 v2",
        sealed_clips: Number(sealed?.n || 0),
        public_threshold_clips: 150,
        public_threshold_speakers: 20,
        runs,
      },
      { headers }
    );
  }
  return null;
}

export async function handleAdminRoutes({ request, route, url, env, sql, user, now, headers, error, makeId, hash }) {
  // Double Gate (Section 10.1):
  // 1) Cloudflare Access authenticated email header (must be present unless explicitly in local test mode with ADMIN_BYPASS_CF_ACCESS=1)
  // 2) Active JTech session whose numeric jtech_user_id is pinned in env.ADMIN_JTECH_USER_IDS
  const cfEmail = request.headers.get("cf-access-authenticated-user-email") || "";
  const adminIds = parseAdminIds(env);
  if (!adminIds.has(user.jtech_user_id) || (!cfEmail && env.ADMIN_BYPASS_CF_ACCESS !== "1")) {
    return error(403, "Admin access required.");
  }

  if (route === "GET admin/uploads") {
    const status = url.searchParams.get("status") || "review";
    const rows = (
      await sql(
        `SELECT z.submission_id, z.user_id, u.jtech_username, u.trust_level, z.filename, z.bytes,
                z.user_note, z.status, z.scan_status, z.scan_summary_json, z.credits_awarded, z.created_at
           FROM zip_submissions z JOIN users u ON u.jtech_user_id = z.user_id
          WHERE z.status = ? ORDER BY z.created_at DESC LIMIT 100`,
        status
      ).all()
    ).results || [];
    await audit(sql, makeId, hash, request, user.jtech_user_id, "list_uploads", "system", status, { count: rows.length }, now);
    return Response.json({ uploads: rows }, { headers });
  }

  const mApprove = /^POST admin\/uploads\/([A-Za-z0-9_-]{1,128})\/approve$/.exec(route);
  if (mApprove) {
    const subId = mApprove[1];
    const body = (await request.json().catch(() => null)) ?? {};
    const credits = Number(body.credits);
    const cleanMinutes = Math.max(0, Math.floor(Number(body.clean_minutes || 0)));
    const adminNote = String(body.note || "").slice(0, 500);
    if (!Number.isInteger(credits) || credits < 100 || credits > 10000) {
      return error(400, "Credits bounty must be an integer between 100 and 10000.");
    }
    const sub = await sql("SELECT * FROM zip_submissions WHERE submission_id = ? AND status = 'review'", subId).first();
    if (!sub) return error(404, "Pending submission not found.");
    await sql(
      "UPDATE zip_submissions SET status='approved', credits_awarded=?, approved_clean_minutes=?, admin_note=?, updated_at=? WHERE submission_id=?",
      credits,
      cleanMinutes,
      adminNote,
      now,
      subId
    ).run();
    const mut = await recordLedgerMutation(env, sql, makeId, {
      userId: sub.user_id,
      delta: credits,
      reason: "zip_reward",
      refId: subId,
      nowSec: now,
    });
    await audit(sql, makeId, hash, request, user.jtech_user_id, "approve_zip", "submission", subId, { credits, cleanMinutes, adminNote }, now);
    return Response.json({ status: "approved", submission_id: subId, credits_awarded: credits, balance_after: mut.balance }, { headers });
  }

  const mReject = /^POST admin\/uploads\/([A-Za-z0-9_-]{1,128})\/reject$/.exec(route);
  if (mReject) {
    const subId = mReject[1];
    const body = (await request.json().catch(() => null)) ?? {};
    const reason = String(body.reason || "rejected").slice(0, 300);
    const sub = await sql("SELECT submission_id FROM zip_submissions WHERE submission_id = ? AND status = 'review'", subId).first();
    if (!sub) return error(404, "Pending submission not found.");
    await sql("UPDATE zip_submissions SET status='rejected', admin_note=?, updated_at=? WHERE submission_id=?", reason, now, subId).run();
    await audit(sql, makeId, hash, request, user.jtech_user_id, "reject_zip", "submission", subId, { reason }, now);
    return Response.json({ status: "rejected", submission_id: subId }, { headers });
  }

  if (route === "POST admin/benchmark/seal") {
    const body = (await request.json().catch(() => null)) ?? {};
    const clipId = String(body.clip_id || "");
    const slice = String(body.slice || "general");
    const goldText = String(body.gold_text || "").trim();
    const variants = Array.isArray(body.acceptable_variants) ? body.acceptable_variants.slice(0, 50) : [];
    if (!SAFE_ID_RE.test(clipId) || !goldText) return error(400, "Invalid seal request.");
    const clip = await sql("SELECT clip_id FROM contribute_clips WHERE clip_id = ?", clipId).first();
    if (!clip) return error(404, "Clip not found.");
    await sql(
      "INSERT INTO bench_sealed(clip_id, slice, gold_text, acceptable_variants_json, sealed_by, sealed_at) VALUES(?,?,?,?,?,?) ON CONFLICT(clip_id) DO UPDATE SET slice=excluded.slice, gold_text=excluded.gold_text, acceptable_variants_json=excluded.acceptable_variants_json, sealed_by=excluded.sealed_by, sealed_at=excluded.sealed_at",
      clipId,
      slice,
      goldText,
      JSON.stringify(variants),
      user.jtech_user_id,
      now
    ).run();
    await sql("UPDATE contribute_clips SET status='sealed', consensus_text=? WHERE clip_id=?", goldText, clipId).run();
    await audit(sql, makeId, hash, request, user.jtech_user_id, "seal_bench", "clip", clipId, { slice }, now);
    return Response.json({ status: "sealed", clip_id: clipId }, { headers });
  }

  const mAdj = /^POST admin\/users\/([1-9]\d*)\/adjust$/.exec(route);
  if (mAdj) {
    const targetUid = Number(mAdj[1]);
    const body = (await request.json().catch(() => null)) ?? {};
    const delta = body.delta !== undefined ? Number(body.delta) : 0;
    const reason = String(body.reason || "admin_adjust").slice(0, 200);
    if (!Number.isInteger(delta) || Math.abs(delta) > 100000) return error(400, "Invalid credit delta.");
    const target = await sql("SELECT jtech_user_id FROM users WHERE jtech_user_id = ?", targetUid).first();
    if (!target) return error(404, "User not found.");
    let balance = null;
    if (delta !== 0) {
      const mut = await recordLedgerMutation(env, sql, makeId, {
        userId: targetUid,
        delta,
        reason: body.dispute ? "dispute_refund" : "admin_adjust",
        refId: `adm:${user.jtech_user_id}`,
        nowSec: now,
      });
      balance = mut.balance;
    }
    if (typeof body.earning_frozen === "boolean") {
      await sql("UPDATE users SET earning_frozen=? WHERE jtech_user_id=?", body.earning_frozen ? 1 : 0, targetUid).run();
    }
    if (typeof body.banned === "boolean") {
      await sql("UPDATE users SET banned_at=? WHERE jtech_user_id=?", body.banned ? now : null, targetUid).run();
      if (body.banned) await sql("DELETE FROM auth_sessions WHERE user_id=?", targetUid).run();
    }
    await audit(sql, makeId, hash, request, user.jtech_user_id, "admin_adjust", "user", targetUid, { delta, reason, earning_frozen: body.earning_frozen, banned: body.banned }, now);
    return Response.json({ status: "ok", user_id: targetUid, balance_credits: balance }, { headers });
  }

  if (route === "GET admin/ops") {
    const dayKey = `daily_spend_cents_${utcDayKey(now)}`;
    const paused = (await getSystemSetting(sql, "hosted_paused", "0")) === "1";
    const capCents = Number(await getSystemSetting(sql, "daily_spend_cap_cents", String(CREDIT_RATES.DEFAULT_DAILY_SPEND_CAP_CENTS)));
    const spentCents = Number(await getSystemSetting(sql, dayKey, "0"));
    return Response.json({ hosted_paused: paused, daily_spend_cap_cents: capCents, today_spend_cents: spentCents, utc_day: utcDayKey(now) }, { headers });
  }

  if (route === "POST admin/ops") {
    const body = (await request.json().catch(() => null)) ?? {};
    if (typeof body.hosted_paused === "boolean") {
      await setSystemSetting(sql, "hosted_paused", body.hosted_paused ? "1" : "0", now);
    }
    if (body.daily_spend_cap_cents !== undefined) {
      const cap = Number(body.daily_spend_cap_cents);
      if (!Number.isInteger(cap) || cap < 0 || cap > 50000) return error(400, "Invalid daily_spend_cap_cents.");
      await setSystemSetting(sql, "daily_spend_cap_cents", String(cap), now);
    }
    await audit(sql, makeId, hash, request, user.jtech_user_id, "update_ops", "system", "ops", body, now);
    return Response.json({ status: "ok" }, { headers });
  }

  if (route === "GET admin/audit-log") {
    const rows = (
      await sql(
        "SELECT id, admin_jtech_user_id, action, target_type, target_id, detail_json, ip_hash, created_at FROM admin_audit_log ORDER BY created_at DESC LIMIT 200"
      ).all()
    ).results || [];
    return Response.json({ entries: rows }, { headers });
  }

  return error(404, "Not found");
}
