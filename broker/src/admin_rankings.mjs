// Admin API (/api/v1/admin/*) with double auth gate (CF Access OR 256-bit X-Admin-Key)
// + immutable admin_audit_log, media/clip review, observability, and webhooks;
// plus Public Vue 3 Rankings API (/api/v1/rankings/*) with strict opt-in privacy.

import { CREDIT_RATES, getSystemSetting, recordLedgerMutation, setSystemSetting, utcDayKey } from "./credits.mjs";
import { dispatchAdminWebhook, isValidWebhookUrl, resolveWebhookUrl } from "./webhooks.mjs";

const SAFE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const encoder = new TextEncoder();

export function parseAdminIds(env) {
  return String(env.ADMIN_JTECH_USER_IDS || "")
    .split(",")
    .map(s => s.trim())
    .filter(s => /^[1-9]\d*$/.test(s))
    .map(Number);
}

async function constantTimeSecretMatch(provided, expected) {
  if (!provided || !expected || typeof provided !== "string" || typeof expected !== "string") return false;
  if (expected.length < 32) return false;
  const [a, b] = await Promise.all([
    crypto.subtle.digest("SHA-256", encoder.encode(provided)),
    crypto.subtle.digest("SHA-256", encoder.encode(expected)),
  ]);
  const ua = new Uint8Array(a);
  const ub = new Uint8Array(b);
  let diff = ua.length ^ ub.length;
  for (let i = 0; i < ua.length; i++) diff |= ua[i] ^ ub[i];
  return diff === 0;
}

export async function verifyAdminApiKey(request, env) {
  const expected = env.ADMIN_API_SECRET || "";
  if (expected.length < 32) return false;
  const xKey = request.headers.get("x-admin-key") || "";
  if (xKey && (await constantTimeSecretMatch(xKey, expected))) return true;
  const auth = request.headers.get("authorization") || "";
  if (auth.startsWith("Bearer ") && !auth.startsWith("Bearer 3y_tok_")) {
    const bearer = auth.slice(7).trim();
    if (bearer && (await constantTimeSecretMatch(bearer, expected))) return true;
  }
  return false;
}

function parseAdminActor(request, fallback) {
  const raw = (request.headers.get("x-admin-actor") || "").trim();
  if (!raw) return fallback;
  const clean = raw.replace(/[^A-Za-z0-9._:/@-]/g, "").slice(0, 64);
  return clean || fallback;
}

function maskWebhookHost(rawUrl) {
  if (!rawUrl) return null;
  try {
    const u = new URL(rawUrl);
    return `${u.protocol}//${u.host}/...`;
  } catch {
    return null;
  }
}

async function audit(sql, makeId, hashFn, request, adminUserId, actor, action, targetType, targetId, detailObj, nowSec) {
  const ip = request.headers.get("cf-connecting-ip") || "unknown";
  const ipHash = await hashFn("ip:" + ip);
  const payload = actor ? { actor, ...(detailObj || {}) } : detailObj || null;
  await sql(
    "INSERT INTO admin_audit_log(id, admin_jtech_user_id, action, target_type, target_id, detail_json, ip_hash, created_at) VALUES(?,?,?,?,?,?,?,?)",
    makeId("aud"),
    adminUserId,
    action,
    targetType,
    String(targetId),
    payload ? JSON.stringify(payload) : null,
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

function parseJsonSafe(raw) {
  if (!raw) return null;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

export async function handleAdminRoutes({ request, route, url, env, sql, user, adminKeyValid = false, now, headers, error, makeId, hash }) {
  const adminIdsList = parseAdminIds(env);
  const adminIds = new Set(adminIdsList);
  if (adminIds.size === 0) {
    return error(403, "Admin access is disabled.");
  }

  const cfEmail = request.headers.get("cf-access-authenticated-user-email") || "";
  const keyOk = adminKeyValid || (await verifyAdminApiKey(request, env));

  // Two authorized admin paths:
  // A) Signed-in JTech admin (user.jtech_user_id in ADMIN_JTECH_USER_IDS) + (CF Access OR X-Admin-Key OR local test bypass)
  // B) Headless ops agent using valid 256-bit ADMIN_API_SECRET (when no non-admin JTech user token is attached)
  let adminUserId = null;
  let actor = null;
  if (user) {
    if (!adminIds.has(user.jtech_user_id)) {
      return error(403, "Admin access required.");
    }
    if (!cfEmail && !keyOk && env.ADMIN_BYPASS_CF_ACCESS !== "1") {
      return error(403, "Admin access required.");
    }
    adminUserId = user.jtech_user_id;
    actor = parseAdminActor(request, keyOk ? `user:${user.jtech_user_id}+key` : cfEmail || `user:${user.jtech_user_id}`);
  } else if (keyOk) {
    adminUserId = adminIdsList[0];
    actor = parseAdminActor(request, "agent-key");
  } else {
    return error(403, "Admin access required.");
  }

  // 1. 1-Call Live Ops Overview (agent dashboard replacement)
  if (route === "GET admin/overview") {
    const since24h = now - 86400;
    const since30d = now - 30 * 86400;
    const dayKey = `daily_spend_cents_${utcDayKey(now)}`;

    const userStats = await sql(
      `SELECT COUNT(*) AS total,
              SUM(CASE WHEN banned_at IS NOT NULL THEN 1 ELSE 0 END) AS banned,
              SUM(CASE WHEN earning_frozen = 1 THEN 1 ELSE 0 END) AS frozen,
              SUM(CASE WHEN consent_model_sharing = 1 THEN 1 ELSE 0 END) AS opted_in_sharing,
              SUM(CASE WHEN leaderboard_opt_in = 1 THEN 1 ELSE 0 END) AS opted_in_leaderboard
         FROM users`
    ).first();
    const activeRow = await sql("SELECT COUNT(DISTINCT user_id) AS n FROM auth_sessions WHERE last_used_at >= ?", since24h).first();
    const jobsByMode = (
      await sql(
        `SELECT mode, status, COUNT(*) AS count, COALESCE(SUM(duration_ms), 0) AS total_ms
           FROM jobs WHERE created_at >= ? GROUP BY mode, status`,
        since24h
      ).all()
    ).results || [];
    const creditFlow = await sql(
      `SELECT COALESCE(SUM(CASE WHEN delta > 0 THEN delta ELSE 0 END), 0) AS granted,
              COALESCE(SUM(CASE WHEN delta < 0 THEN -delta ELSE 0 END), 0) AS spent
         FROM credit_ledger WHERE created_at >= ?`,
      since24h
    ).first();
    const uploadCounts = (
      await sql("SELECT status, COUNT(*) AS count, COALESCE(SUM(bytes), 0) AS total_bytes FROM zip_submissions GROUP BY status").all()
    ).results || [];
    const clipCounts = (
      await sql("SELECT status, SUM(CASE WHEN is_canary = 1 THEN 1 ELSE 0 END) AS canaries, COUNT(*) AS count FROM contribute_clips GROUP BY status").all()
    ).results || [];
    const dl24 = await sql("SELECT COUNT(*) AS n FROM telemetry_events WHERE kind='model_download' AND created_at >= ?", since24h).first();
    const dl30 = await sql("SELECT COUNT(*) AS n FROM telemetry_events WHERE kind='model_download' AND created_at >= ?", since30d).first();

    const hostedPaused = (await getSystemSetting(sql, "hosted_paused", "0")) === "1";
    const modelPaused = (await getSystemSetting(sql, "model_downloads_paused", "0")) === "1";
    const modelMinTl = Number(await getSystemSetting(sql, "model_download_min_tl", "0"));
    const capCents = Number(await getSystemSetting(sql, "daily_spend_cap_cents", String(CREDIT_RATES.DEFAULT_DAILY_SPEND_CAP_CENTS)));
    const spentCents = Number(await getSystemSetting(sql, dayKey, "0"));
    const webhookUrl = await resolveWebhookUrl(env, sql);

    const uploadsMap = { review: 0, uploading: 0, approved: 0, rejected: 0, pending_bytes: 0 };
    for (const r of uploadCounts) {
      uploadsMap[r.status] = Number(r.count || 0);
      if (r.status === "review") uploadsMap.pending_bytes = Number(r.total_bytes || 0);
    }
    const clipsMap = { open: 0, consensus: 0, sealed: 0, rejected: 0, canaries: 0 };
    for (const r of clipCounts) {
      clipsMap[r.status] = Number(r.count || 0);
      clipsMap.canaries += Number(r.canaries || 0);
    }

    return Response.json(
      {
        timestamp: now,
        utc_day: utcDayKey(now),
        users: {
          total: Number(userStats?.total || 0),
          active_24h: Number(activeRow?.n || 0),
          banned: Number(userStats?.banned || 0),
          frozen: Number(userStats?.frozen || 0),
          opted_in_sharing: Number(userStats?.opted_in_sharing || 0),
          opted_in_leaderboard: Number(userStats?.opted_in_leaderboard || 0),
        },
        jobs_24h: jobsByMode.map(r => ({
          mode: r.mode,
          status: r.status,
          count: Number(r.count || 0),
          audio_minutes: Math.round((Number(r.total_ms || 0) / 60000) * 100) / 100,
        })),
        credits_24h: {
          granted: Number(creditFlow?.granted || 0),
          spent: Number(creditFlow?.spent || 0),
          net: Number(creditFlow?.granted || 0) - Number(creditFlow?.spent || 0),
        },
        uploads: uploadsMap,
        clips: clipsMap,
        model_downloads: {
          last_24h: Number(dl24?.n || 0),
          last_30d: Number(dl30?.n || 0),
        },
        ops: {
          hosted_paused: hostedPaused,
          model_downloads_paused: modelPaused,
          model_download_min_tl: modelMinTl,
          daily_spend_cap_cents: capCents,
          today_spend_cents: spentCents,
          webhook_configured: Boolean(webhookUrl),
          webhook_target: maskWebhookHost(webhookUrl),
          private_gate_active: Boolean(String(env.PRIVATE_ALLOWED_JTECH_USER_IDS || "").trim()),
          starter_credits_enabled: env.STARTER_CREDITS === "1",
          r2_contribute_bound: Boolean(env.R2_CONTRIBUTE),
          r2_quarantine_bound: Boolean(env.R2_QUARANTINE),
        },
      },
      { headers }
    );
  }

  // 2. User Search & Single-User Dossier
  if (route === "GET admin/users") {
    const q = (url.searchParams.get("q") || "").trim();
    const limit = Math.max(1, Math.min(200, Number(url.searchParams.get("limit") || 50)));
    let rows;
    if (!q) {
      rows = (
        await sql(
          `SELECT jtech_user_id, jtech_username, display_name, trust_level, balance_credits,
                  accepted_corrections, canary_seen, canary_passed, earning_frozen, banned_at,
                  consent_model_sharing, leaderboard_opt_in, created_at, last_login_at
             FROM users ORDER BY last_login_at DESC LIMIT ?`,
          limit
        ).all()
      ).results || [];
    } else if (/^[1-9]\d*$/.test(q)) {
      rows = (
        await sql(
          `SELECT jtech_user_id, jtech_username, display_name, trust_level, balance_credits,
                  accepted_corrections, canary_seen, canary_passed, earning_frozen, banned_at,
                  consent_model_sharing, leaderboard_opt_in, created_at, last_login_at
             FROM users WHERE jtech_user_id = ? OR LOWER(jtech_username) LIKE LOWER(?) ORDER BY last_login_at DESC LIMIT ?`,
          Number(q),
          `%${q}%`,
          limit
        ).all()
      ).results || [];
    } else {
      const like = `%${q.replace(/^@/, "")}%`;
      rows = (
        await sql(
          `SELECT jtech_user_id, jtech_username, display_name, trust_level, balance_credits,
                  accepted_corrections, canary_seen, canary_passed, earning_frozen, banned_at,
                  consent_model_sharing, leaderboard_opt_in, created_at, last_login_at
             FROM users WHERE LOWER(jtech_username) LIKE LOWER(?) OR LOWER(COALESCE(display_name, '')) LIKE LOWER(?)
            ORDER BY last_login_at DESC LIMIT ?`,
          like,
          like,
          limit
        ).all()
      ).results || [];
    }
    return Response.json({ users: rows }, { headers });
  }

  const mUserGet = /^GET admin\/users\/([1-9]\d*)$/.exec(route);
  if (mUserGet) {
    const targetUid = Number(mUserGet[1]);
    const profile = await sql(
      `SELECT jtech_user_id, jtech_username, display_name, trust_level, balance_credits,
              starter_granted, accepted_corrections, canary_seen, canary_passed,
              earning_frozen, banned_at, consent_diagnostics, consent_model_sharing,
              leaderboard_opt_in, created_at, last_login_at
         FROM users WHERE jtech_user_id = ?`,
      targetUid
    ).first();
    if (!profile) return error(404, "User not found.");
    const ledger = (
      await sql(
        "SELECT id, delta, balance_after, reason, ref_id, created_at FROM credit_ledger WHERE user_id = ? ORDER BY created_at DESC LIMIT 30",
        targetUid
      ).all()
    ).results || [];
    const jobs = (
      await sql(
        "SELECT job_id, mode, status, duration_ms, credits_held, credits_final, private_note, error_msg, created_at FROM jobs WHERE user_id = ? ORDER BY created_at DESC LIMIT 20",
        targetUid
      ).all()
    ).results || [];
    const uploads = (
      await sql(
        "SELECT submission_id, filename, bytes, status, scan_status, credits_awarded, created_at FROM zip_submissions WHERE user_id = ? ORDER BY created_at DESC LIMIT 20",
        targetUid
      ).all()
    ).results || [];
    const sessions = (
      await sql(
        "SELECT session_id, platform, device_label, ip_country, created_at, last_used_at, expires AS expires_at FROM auth_sessions WHERE user_id = ? ORDER BY last_used_at DESC LIMIT 20",
        targetUid
      ).all()
    ).results || [];
    return Response.json({ user: profile, ledger, jobs, uploads, sessions }, { headers });
  }

  // 3. Recent Jobs Metadata View
  if (route === "GET admin/jobs") {
    const status = (url.searchParams.get("status") || "").trim();
    const mode = (url.searchParams.get("mode") || "").trim();
    const userId = url.searchParams.get("user_id");
    const limit = Math.max(1, Math.min(200, Number(url.searchParams.get("limit") || 50)));
    const conds = [];
    const params = [];
    if (status) {
      conds.push("j.status = ?");
      params.push(status);
    }
    if (mode) {
      conds.push("j.mode = ?");
      params.push(mode);
    }
    if (userId && /^[1-9]\d*$/.test(userId)) {
      conds.push("j.user_id = ?");
      params.push(Number(userId));
    }
    const where = conds.length ? `WHERE ${conds.join(" AND ")}` : "";
    params.push(limit);
    const rows = (
      await sql(
        `SELECT j.job_id, j.user_id, u.jtech_username, j.mode, j.status, j.duration_ms,
                j.credits_held, j.credits_final, j.private_note, j.error_msg, j.created_at, j.updated_at
           FROM jobs j JOIN users u ON u.jtech_user_id = j.user_id
           ${where}
          ORDER BY j.created_at DESC LIMIT ?`,
        ...params
      ).all()
    ).results || [];
    return Response.json({ jobs: rows }, { headers });
  }

  // 4. ZIP Upload Review Queue, Detail, Direct R2 Download, Approve & Reject
  if (route === "GET admin/uploads") {
    const status = url.searchParams.get("status") || "review";
    const rows = (
      status === "all"
        ? await sql(
            `SELECT z.submission_id, z.user_id, u.jtech_username, u.trust_level, z.filename, z.bytes,
                    z.user_note, z.status, z.scan_status, z.scan_summary_json, z.credits_awarded,
                    z.approved_clean_minutes, z.admin_note, z.created_at, z.updated_at
               FROM zip_submissions z JOIN users u ON u.jtech_user_id = z.user_id
              ORDER BY z.created_at DESC LIMIT 100`
          ).all()
        : await sql(
            `SELECT z.submission_id, z.user_id, u.jtech_username, u.trust_level, z.filename, z.bytes,
                    z.user_note, z.status, z.scan_status, z.scan_summary_json, z.credits_awarded,
                    z.approved_clean_minutes, z.admin_note, z.created_at, z.updated_at
               FROM zip_submissions z JOIN users u ON u.jtech_user_id = z.user_id
              WHERE z.status = ? ORDER BY z.created_at DESC LIMIT 100`,
            status
          ).all()
    ).results || [];
    const uploads = rows.map(r => ({
      ...r,
      scan_summary: parseJsonSafe(r.scan_summary_json),
      download_path: `/api/v1/admin/uploads/${r.submission_id}/download`,
    }));
    await audit(sql, makeId, hash, request, adminUserId, actor, "list_uploads", "system", status, { count: uploads.length }, now);
    return Response.json({ uploads }, { headers });
  }

  const mUploadGet = /^GET admin\/uploads\/([A-Za-z0-9_-]{1,128})$/.exec(route);
  if (mUploadGet) {
    const subId = mUploadGet[1];
    const row = await sql(
      `SELECT z.*, u.jtech_username, u.trust_level, u.accepted_corrections, u.canary_seen, u.canary_passed, u.earning_frozen
         FROM zip_submissions z JOIN users u ON u.jtech_user_id = z.user_id
        WHERE z.submission_id = ?`,
      subId
    ).first();
    if (!row) return error(404, "Submission not found.");
    let r2Present = false;
    if (row.r2_key && env.R2_QUARANTINE && typeof env.R2_QUARANTINE.head === "function") {
      r2Present = Boolean(await env.R2_QUARANTINE.head(row.r2_key).catch(() => null));
    } else if (row.r2_key && env.R2_QUARANTINE && typeof env.R2_QUARANTINE.get === "function") {
      r2Present = Boolean(await env.R2_QUARANTINE.get(row.r2_key).catch(() => null));
    }
    return Response.json(
      {
        upload: {
          ...row,
          scan_summary: parseJsonSafe(row.scan_summary_json),
          r2_present: r2Present,
          download_path: `/api/v1/admin/uploads/${subId}/download`,
        },
      },
      { headers }
    );
  }

  const mUploadDownload = /^GET admin\/uploads\/([A-Za-z0-9_-]{1,128})\/download$/.exec(route);
  if (mUploadDownload) {
    const subId = mUploadDownload[1];
    const sub = await sql("SELECT submission_id, filename, r2_key, bytes FROM zip_submissions WHERE submission_id = ?", subId).first();
    if (!sub || !sub.r2_key) return error(404, "Submission not found.");
    if (!env.R2_QUARANTINE || typeof env.R2_QUARANTINE.get !== "function") {
      return error(503, "Quarantine R2 bucket not bound.");
    }
    const obj = await env.R2_QUARANTINE.get(sub.r2_key);
    if (!obj) return error(404, "Archive object not found in quarantine storage.");
    await audit(sql, makeId, hash, request, adminUserId, actor, "download_zip", "submission", subId, { bytes: sub.bytes }, now);
    const safeFile = String(sub.filename || `${subId}.zip`).replace(/[^A-Za-z0-9._-]/g, "_");
    return new Response(obj.body, {
      status: 200,
      headers: {
        ...headers,
        "Content-Type": "application/zip",
        "Content-Disposition": `attachment; filename="${safeFile}"`,
      },
    });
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
    const sub = await sql(
      "UPDATE zip_submissions SET status='approved', credits_awarded=?, approved_clean_minutes=?, admin_note=?, updated_at=? WHERE submission_id=? AND status='review' RETURNING submission_id, user_id, r2_key",
      credits,
      cleanMinutes,
      adminNote,
      now,
      subId
    ).first();
    if (!sub) return error(404, "Pending submission not found.");
    if (body.delete_quarantine === true && sub.r2_key && env.R2_QUARANTINE && typeof env.R2_QUARANTINE.delete === "function") {
      await env.R2_QUARANTINE.delete(sub.r2_key).catch(() => {});
    }
    const mut = await recordLedgerMutation(env, sql, makeId, {
      userId: sub.user_id,
      delta: credits,
      reason: "zip_reward",
      refId: subId,
      nowSec: now,
    });
    await audit(sql, makeId, hash, request, adminUserId, actor, "approve_zip", "submission", subId, { credits, cleanMinutes, adminNote }, now);
    return Response.json({ status: "approved", submission_id: subId, credits_awarded: credits, balance_after: mut.balance }, { headers });
  }

  const mReject = /^POST admin\/uploads\/([A-Za-z0-9_-]{1,128})\/reject$/.exec(route);
  if (mReject) {
    const subId = mReject[1];
    const body = (await request.json().catch(() => null)) ?? {};
    const reason = String(body.reason || "rejected").slice(0, 300);
    const sub = await sql(
      "UPDATE zip_submissions SET status='rejected', admin_note=?, updated_at=? WHERE submission_id=? AND status='review' RETURNING submission_id, r2_key",
      reason,
      now,
      subId
    ).first();
    if (!sub) return error(404, "Pending submission not found.");
    // Default true: purge rejected archive from R2 quarantine so junk does not accumulate
    if (body.delete_quarantine !== false && sub.r2_key && env.R2_QUARANTINE && typeof env.R2_QUARANTINE.delete === "function") {
      await env.R2_QUARANTINE.delete(sub.r2_key).catch(() => {});
    }
    await audit(sql, makeId, hash, request, adminUserId, actor, "reject_zip", "submission", subId, { reason }, now);
    return Response.json({ status: "rejected", submission_id: subId }, { headers });
  }

  // 5. Shared Opt-In Clips & Community Corrections Media Review
  if (route === "GET admin/clips") {
    const status = url.searchParams.get("status") || "open";
    const limit = Math.max(1, Math.min(200, Number(url.searchParams.get("limit") || 50)));
    const rows = (
      status === "all"
        ? await sql(
            `SELECT c.clip_id, c.source_user_id, c.draft_text, c.consensus_text, c.duration_ms,
                    c.pool, c.is_canary, c.status, c.created_at,
                    (SELECT COUNT(*) FROM contribute_corrections k WHERE k.clip_id = c.clip_id) AS corrections_count
               FROM contribute_clips c ORDER BY c.created_at DESC LIMIT ?`,
            limit
          ).all()
        : await sql(
            `SELECT c.clip_id, c.source_user_id, c.draft_text, c.consensus_text, c.duration_ms,
                    c.pool, c.is_canary, c.status, c.created_at,
                    (SELECT COUNT(*) FROM contribute_corrections k WHERE k.clip_id = c.clip_id) AS corrections_count
               FROM contribute_clips c WHERE c.status = ? ORDER BY c.created_at DESC LIMIT ?`,
            status,
            limit
          ).all()
    ).results || [];
    const clips = rows.map(r => ({ ...r, audio_path: `/api/v1/admin/clips/${r.clip_id}/audio` }));
    return Response.json({ clips }, { headers });
  }

  if (route === "POST admin/clips/seed") {
    const ct = (request.headers.get("content-type") || "").toLowerCase();
    if (!ct.includes("multipart/form-data")) return error(400, "Multipart form-data with audio file required.");
    if (!env.R2_CONTRIBUTE || typeof env.R2_CONTRIBUTE.put !== "function") {
      return error(503, "Contribute R2 bucket not bound.");
    }
    const form = await request.formData();
    const file = form.get("file");
    if (!file || typeof file.arrayBuffer !== "function") return error(400, "Missing audio file.");
    const audioBuf = await file.arrayBuffer();
    if (audioBuf.byteLength < 44 || audioBuf.byteLength > 25 * 1024 * 1024) {
      return error(400, "Audio clip must be between 44 bytes and 25 MiB.");
    }
    const draftText = String(form.get("draft_text") || "").trim().slice(0, 4000);
    if (!draftText) return error(400, "draft_text is required.");
    const durationMs = Math.max(500, Math.min(600000, Math.floor(Number(form.get("duration_ms") || 15000))));
    const pool = form.get("pool") === "bench_pool" ? "bench_pool" : "train_pool";
    const isCanary = form.get("is_canary") === "1" || form.get("is_canary") === "true" ? 1 : 0;
    const canaryGold = isCanary ? String(form.get("canary_gold_text") || draftText).trim().slice(0, 4000) : null;
    const clipId = makeId("clip");
    const r2Key = `contribute/${clipId}.wav`;
    await env.R2_CONTRIBUTE.put(r2Key, audioBuf, { httpMetadata: { contentType: "audio/wav" } });
    await sql(
      `INSERT INTO contribute_clips(clip_id, source_user_id, r2_audio_key, draft_text, duration_ms, pool, is_canary, canary_gold_text, status, created_at)
       VALUES(?, NULL, ?, ?, ?, ?, ?, ?, 'open', ?)`,
      clipId,
      r2Key,
      draftText,
      durationMs,
      pool,
      isCanary,
      canaryGold,
      now
    ).run();
    await audit(sql, makeId, hash, request, adminUserId, actor, "seed_clip", "clip", clipId, { pool, isCanary, durationMs }, now);
    return Response.json(
      { status: "created", clip_id: clipId, pool, is_canary: Boolean(isCanary), audio_path: `/api/v1/admin/clips/${clipId}/audio` },
      { status: 201, headers }
    );
  }

  const mClipGet = /^GET admin\/clips\/([A-Za-z0-9_-]{1,128})$/.exec(route);
  if (mClipGet) {
    const clipId = mClipGet[1];
    const clip = await sql("SELECT * FROM contribute_clips WHERE clip_id = ?", clipId).first();
    if (!clip) return error(404, "Clip not found.");
    const corrections = (
      await sql(
        `SELECT k.id, k.user_id, u.jtech_username, k.corrected_text, k.dwell_ms, k.status, k.credits_awarded, k.created_at
           FROM contribute_corrections k LEFT JOIN users u ON u.jtech_user_id = k.user_id
          WHERE k.clip_id = ? ORDER BY k.created_at ASC`,
        clipId
      ).all()
    ).results || [];
    const sealed = await sql("SELECT slice, gold_text, acceptable_variants_json, sealed_by, sealed_at FROM bench_sealed WHERE clip_id = ?", clipId).first();
    return Response.json(
      {
        clip: { ...clip, audio_path: `/api/v1/admin/clips/${clipId}/audio` },
        corrections,
        sealed: sealed ? { ...sealed, acceptable_variants: parseJsonSafe(sealed.acceptable_variants_json) || [] } : null,
      },
      { headers }
    );
  }

  const mClipAudio = /^GET admin\/clips\/([A-Za-z0-9_-]{1,128})\/audio$/.exec(route);
  if (mClipAudio) {
    const clipId = mClipAudio[1];
    const clip = await sql("SELECT r2_audio_key FROM contribute_clips WHERE clip_id = ?", clipId).first();
    if (!clip || !clip.r2_audio_key) return error(404, "Clip not found.");
    if (!env.R2_CONTRIBUTE || typeof env.R2_CONTRIBUTE.get !== "function") {
      return error(503, "Contribute R2 bucket not bound.");
    }
    const obj = await env.R2_CONTRIBUTE.get(clip.r2_audio_key);
    if (!obj) return error(404, "Clip audio object not found.");
    return new Response(obj.body, {
      status: 200,
      headers: {
        ...headers,
        "Content-Type": "audio/wav",
        "Content-Disposition": `inline; filename="${clipId}.wav"`,
      },
    });
  }

  const mClipReview = /^POST admin\/clips\/([A-Za-z0-9_-]{1,128})\/review$/.exec(route);
  if (mClipReview) {
    const clipId = mClipReview[1];
    const body = (await request.json().catch(() => null)) ?? {};
    const action = String(body.action || "");
    const clip = await sql("SELECT * FROM contribute_clips WHERE clip_id = ?", clipId).first();
    if (!clip) return error(404, "Clip not found.");

    if (action === "approve") {
      const goldText = String(body.gold_text || clip.consensus_text || clip.draft_text || "").trim();
      if (!goldText) return error(400, "gold_text required.");
      const sealSlice = body.seal_slice ? String(body.seal_slice).trim().slice(0, 64) : "";
      const nextStatus = sealSlice ? "sealed" : "consensus";
      const bonus = Number(body.reward_credits || 0);
      const wantsBonus = Number.isInteger(bonus) && bonus > 0 && bonus <= 1000 && Boolean(clip.source_user_id);
      let claimedOpen = false;
      if (wantsBonus) {
        const claimed = await sql(
          "UPDATE contribute_clips SET status=?, consensus_text=? WHERE clip_id=? AND status='open' RETURNING clip_id",
          nextStatus,
          goldText,
          clipId
        ).first();
        claimedOpen = Boolean(claimed);
        if (!claimedOpen && clip.status === "open") {
          return error(409, "Clip already reviewed.");
        }
      }
      if (!claimedOpen) {
        await sql("UPDATE contribute_clips SET status=?, consensus_text=? WHERE clip_id=?", nextStatus, goldText, clipId).run();
      }
      if (sealSlice) {
        const variants = Array.isArray(body.acceptable_variants) ? body.acceptable_variants.slice(0, 50) : [];
        await sql(
          "INSERT INTO bench_sealed(clip_id, slice, gold_text, acceptable_variants_json, sealed_by, sealed_at) VALUES(?,?,?,?,?,?) ON CONFLICT(clip_id) DO UPDATE SET slice=excluded.slice, gold_text=excluded.gold_text, acceptable_variants_json=excluded.acceptable_variants_json, sealed_by=excluded.sealed_by, sealed_at=excluded.sealed_at",
          clipId,
          sealSlice,
          goldText,
          JSON.stringify(variants),
          adminUserId,
          now
        ).run();
      }
      let bonusBalance = null;
      if (wantsBonus && claimedOpen) {
        const mut = await recordLedgerMutation(env, sql, makeId, {
          userId: clip.source_user_id,
          delta: bonus,
          reason: "clip_review_bonus",
          refId: clipId,
          nowSec: now,
        });
        bonusBalance = mut.balance;
      }
      await audit(sql, makeId, hash, request, adminUserId, actor, "review_clip_approve", "clip", clipId, { nextStatus, sealSlice, bonus: wantsBonus && claimedOpen ? bonus : 0 }, now);
      return Response.json({ status: nextStatus, clip_id: clipId, bonus_balance_after: bonusBalance }, { headers });
    }

    if (action === "reject") {
      const reason = String(body.reason || "rejected").slice(0, 200);
      await sql("UPDATE contribute_clips SET status='rejected' WHERE clip_id=?", clipId).run();
      if (body.delete_audio !== false && clip.r2_audio_key && env.R2_CONTRIBUTE && typeof env.R2_CONTRIBUTE.delete === "function") {
        await env.R2_CONTRIBUTE.delete(clip.r2_audio_key).catch(() => {});
      }
      await audit(sql, makeId, hash, request, adminUserId, actor, "review_clip_reject", "clip", clipId, { reason }, now);
      return Response.json({ status: "rejected", clip_id: clipId }, { headers });
    }

    if (action === "make_canary") {
      const goldText = String(body.gold_text || clip.consensus_text || clip.draft_text || "").trim();
      if (!goldText) return error(400, "gold_text required for canary.");
      await sql("UPDATE contribute_clips SET is_canary=1, canary_gold_text=?, status='open' WHERE clip_id=?", goldText, clipId).run();
      await audit(sql, makeId, hash, request, adminUserId, actor, "review_clip_canary", "clip", clipId, {}, now);
      return Response.json({ status: "open", is_canary: true, clip_id: clipId }, { headers });
    }

    return error(400, "action must be approve, reject, or make_canary.");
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
      adminUserId,
      now
    ).run();
    await sql("UPDATE contribute_clips SET status='sealed', consensus_text=? WHERE clip_id=?", goldText, clipId).run();
    await audit(sql, makeId, hash, request, adminUserId, actor, "seal_bench", "clip", clipId, { slice }, now);
    return Response.json({ status: "sealed", clip_id: clipId }, { headers });
  }

  // 6. User Balance / Freeze / Ban Adjustment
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
        refId: `adm:${adminUserId}`,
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
    await audit(sql, makeId, hash, request, adminUserId, actor, "admin_adjust", "user", targetUid, { delta, reason, earning_frozen: body.earning_frozen, banned: body.banned }, now);
    return Response.json({ status: "ok", user_id: targetUid, balance_credits: balance }, { headers });
  }

  // 7. System Ops Switches & Webhook Controls
  if (route === "GET admin/ops") {
    const dayKey = `daily_spend_cents_${utcDayKey(now)}`;
    const paused = (await getSystemSetting(sql, "hosted_paused", "0")) === "1";
    const modelPaused = (await getSystemSetting(sql, "model_downloads_paused", "0")) === "1";
    const modelMinTl = Number(await getSystemSetting(sql, "model_download_min_tl", "0"));
    const capCents = Number(await getSystemSetting(sql, "daily_spend_cap_cents", String(CREDIT_RATES.DEFAULT_DAILY_SPEND_CAP_CENTS)));
    const spentCents = Number(await getSystemSetting(sql, dayKey, "0"));
    const webhookUrl = await resolveWebhookUrl(env, sql);
    return Response.json(
      {
        hosted_paused: paused,
        model_downloads_paused: modelPaused,
        model_download_min_tl: modelMinTl,
        daily_spend_cap_cents: capCents,
        today_spend_cents: spentCents,
        utc_day: utcDayKey(now),
        webhook_configured: Boolean(webhookUrl),
        webhook_target: maskWebhookHost(webhookUrl),
      },
      { headers }
    );
  }

  if (route === "POST admin/ops") {
    const body = (await request.json().catch(() => null)) ?? {};
    const audited = {};
    if (typeof body.hosted_paused === "boolean") {
      await setSystemSetting(sql, "hosted_paused", body.hosted_paused ? "1" : "0", now);
      audited.hosted_paused = body.hosted_paused;
    }
    if (typeof body.model_downloads_paused === "boolean") {
      await setSystemSetting(sql, "model_downloads_paused", body.model_downloads_paused ? "1" : "0", now);
      audited.model_downloads_paused = body.model_downloads_paused;
    }
    if (body.model_download_min_tl !== undefined) {
      const minTl = Number(body.model_download_min_tl);
      if (!Number.isInteger(minTl) || minTl < 0 || minTl > 4) return error(400, "model_download_min_tl must be 0..4.");
      await setSystemSetting(sql, "model_download_min_tl", String(minTl), now);
      audited.model_download_min_tl = minTl;
    }
    if (body.daily_spend_cap_cents !== undefined) {
      const cap = Number(body.daily_spend_cap_cents);
      if (!Number.isInteger(cap) || cap < 0 || cap > 50000) return error(400, "Invalid daily_spend_cap_cents.");
      await setSystemSetting(sql, "daily_spend_cap_cents", String(cap), now);
      audited.daily_spend_cap_cents = cap;
    }
    if (body.admin_webhook_url !== undefined) {
      const rawUrl = String(body.admin_webhook_url || "").trim();
      if (rawUrl && !isValidWebhookUrl(rawUrl)) {
        return error(400, "admin_webhook_url must be a valid https:// URL (or empty string to clear).");
      }
      await setSystemSetting(sql, "admin_webhook_url", rawUrl, now);
      audited.admin_webhook_url = rawUrl ? maskWebhookHost(rawUrl) : "cleared";
    }
    await audit(sql, makeId, hash, request, adminUserId, actor, "update_ops", "system", "ops", audited, now);
    return Response.json({ status: "ok", updated: audited }, { headers });
  }

  if (route === "POST admin/webhooks/test") {
    const res = await dispatchAdminWebhook(env, sql, "admin.test", { actor, utc_day: utcDayKey(now) }, now);
    await audit(sql, makeId, hash, request, adminUserId, actor, "test_webhook", "system", "webhook", res, now);
    return Response.json(res, { headers });
  }

  if (route === "GET admin/audit-log") {
    const limit = Math.max(1, Math.min(200, Number(url.searchParams.get("limit") || 200)));
    const rows = (
      await sql(
        "SELECT id, admin_jtech_user_id, action, target_type, target_id, detail_json, ip_hash, created_at FROM admin_audit_log ORDER BY created_at DESC LIMIT ?",
        limit
      ).all()
    ).results || [];
    return Response.json({ entries: rows }, { headers });
  }

  return error(404, "Not found");
}
