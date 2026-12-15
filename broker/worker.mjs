import { handleAdminRoutes, handlePublicRankings, verifyAdminApiKey } from "./src/admin_rankings.mjs";
import {
  CREDIT_RATES,
  checkGlobalOpsGate,
  effectiveDailyAudioLimitMin,
  estimateJobCredits,
  estimateSharingCashback,
  getSystemSetting,
  recordLedgerMutation,
  setSystemSetting,
  utcDayKey,
} from "./src/credits.mjs";
import { createPresignedR2GetUrl, createPresignedR2PutUrl } from "./src/r2_sign.mjs";
import {
  SECURITY_LIMITS,
  checkRateLimit,
  findDuplicateHash,
  getClientIpHash,
  normalizeMediaUrl,
  registerMediaHash,
  sanitizePromptText,
  sanitizeUserNote,
  sha256Hex,
} from "./src/security.mjs";
import { applyZeroHarmWatermark, deriveWatermarkBits } from "./src/watermark.mjs";
import { enqueueAdminWebhook } from "./src/webhooks.mjs";

const PRIMARY_ORIGIN = "https://3yiddish.tripleu.org";
const LEGACY_ORIGIN = "https://yiddish.tripleu.org";
const ALLOWED_ORIGINS = new Set([PRIMARY_ORIGIN, LEGACY_ORIGIN]);
const base = "/api/v1/";
const AUDIO_LIMIT_BYTES = 25 * 1024 * 1024;
const ZIP_LIMIT_BYTES = 250 * 1024 * 1024;
const SESSION_TTL_SEC = 30 * 86400;
const ROTATION_GRACE_SEC = 60;
const SAFE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

const encoder = new TextEncoder();
const hex = bytes => Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2, "0")).join("");
const random = (n = 32) => crypto.getRandomValues(new Uint8Array(n));
const opaque = () => btoa(String.fromCharCode(...random(32))).replaceAll("+", "-").replaceAll("/", "_").slice(0, 43);
const makeId = prefix => `${prefix}_${opaque().slice(0, 22)}`;
const hash = async text => hex(await crypto.subtle.digest("SHA-256", encoder.encode(text)));

const headers = {
  "Cache-Control": "no-store",
  "Referrer-Policy": "no-referrer",
  "Content-Security-Policy": "default-src 'none'; frame-ancestors 'none'; base-uri 'none'",
  "X-Content-Type-Options": "nosniff",
};
const error = (status, message) => new Response(message, { status, headers });
const invalid = () => error(400, "Invalid or expired sign-in. Start again in 3Yiddish.");
const redirect = url => new Response(null, { status: 302, headers: { ...headers, Location: url.href } });
const single = (params, key) => (params.getAll(key).length === 1 ? params.get(key) : "");
const isHex = (value, n = 64) => typeof value === "string" && value.length === n && /^[a-f0-9]+$/.test(value);

async function hmacHex(secret, message) {
  const key = await crypto.subtle.importKey(
    "raw",
    encoder.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"]
  );
  return hex(await crypto.subtle.sign("HMAC", key, encoder.encode(message)));
}

async function verifyHmacHex(secret, message, sigHex) {
  if (!secret || !isHex(sigHex)) return false;
  const key = await crypto.subtle.importKey(
    "raw",
    encoder.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["verify"]
  );
  const sigBytes = Uint8Array.from(sigHex.match(/../g), x => parseInt(x, 16));
  return await crypto.subtle.verify("HMAC", key, sigBytes, encoder.encode(message));
}

function parseAllowedOwnerIds(env) {
  const raw = String(env.PRIVATE_ALLOWED_JTECH_USER_IDS || "").trim();
  if (!raw) return null;
  const ids = raw
    .split(",")
    .map(s => s.trim())
    .filter(s => /^[1-9]\d*$/.test(s))
    .map(Number);
  return new Set(ids);
}

function allowed(platform, target) {
  if (platform === "android") return target === "threeyiddish://auth/callback";
  if (platform === "web") return target === PRIMARY_ORIGIN + "/auth/callback" || target === LEGACY_ORIGIN + "/auth/callback";
  if (platform !== "desktop" && platform !== "cli") return false;
  const match = /^http:\/\/127\.0\.0\.1:([1-9]\d{3,4})\/callback$/.exec(target);
  return !!match && +match[1] >= 1024 && +match[1] <= 65535;
}

function normalizeConsensus(text) {
  return String(text || "")
    .normalize("NFKC")
    .replace(/[\u0591-\u05C7]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

function hasForbiddenDiagField(obj) {
  const bannedKeys = new Set(["path", "filepath", "file_path", "audio", "audio_bytes", "transcript", "text", "token", "secret", "email"]);
  const stack = [obj];
  while (stack.length) {
    const cur = stack.pop();
    if (!cur || typeof cur !== "object") continue;
    for (const [k, v] of Object.entries(cur)) {
      if (bannedKeys.has(k.toLowerCase())) return true;
      if (typeof v === "string" && (/^(\/home\/|\/Users\/|[A-Za-z]:\\)/.test(v) || v.length > 512)) return true;
      if (v && typeof v === "object") stack.push(v);
    }
  }
  return false;
}

function splitSpeechEnOutput(raw) {
  const s = String(raw || "");
  const m = /\r?\nEnglish:\r?\n/i.exec(s);
  if (!m) {
    return { yiddish: "", english: s.trim(), hasSplit: false };
  }
  return {
    yiddish: s.slice(0, m.index).trim(),
    english: s.slice(m.index + m[0].length).trim(),
    hasSplit: true,
  };
}

async function authenticateBearer(request, sql, now, allowedOwners, ctx) {
  const auth = request.headers.get("authorization") || "";
  if (!/^Bearer 3y_tok_[A-Za-z0-9_-]{43}$/.test(auth)) return null;
  const digest = await hash(auth.slice(7));
  const row = await sql(
    `SELECT u.jtech_user_id, u.jtech_username, u.balance_credits, u.trust_level, u.role,
            u.leaderboard_opt_in, u.display_name, u.consent_diagnostics, u.consent_model_sharing,
            u.accepted_corrections, u.canary_seen, u.canary_passed, u.earning_frozen,
            s.digest AS session_digest, s.session_id, s.platform, s.device_label,
            s.expires AS session_expires, s.rotated_grace_until, s.last_used_at
       FROM users u JOIN auth_sessions s ON u.jtech_user_id = s.user_id
      WHERE s.digest = ? AND s.expires > ? AND u.banned_at IS NULL
        AND (s.rotated_grace_until IS NULL OR s.rotated_grace_until > ?)`,
    digest,
    now,
    now
  ).first();
  if (!row) return null;
  if (allowedOwners && !allowedOwners.has(row.jtech_user_id)) return null;
  if (!row.rotated_grace_until) {
    const sid = row.session_id || makeId("ses");
    const needsTouch = !row.session_id || now - Number(row.last_used_at || 0) >= 300;
    if (needsTouch) {
      const touch = sql(
        "UPDATE auth_sessions SET expires = ?, last_used_at = ?, session_id = COALESCE(session_id, ?) WHERE digest = ?",
        now + SESSION_TTL_SEC,
        now,
        sid,
        digest
      ).run();
      if (ctx && typeof ctx.waitUntil === "function" && row.session_id) {
        ctx.waitUntil(touch.catch(() => {}));
      } else {
        await touch;
      }
    }
    row.session_id = sid;
  }
  return row;
}

const POD_SYNC_AUDIO_MAX_BYTES = 6 * 1024 * 1024;
const POD_SYNC_AUDIO_MAX_MS = 120000;
const LIVE_CHUNK_MAX_BYTES = 2 * 1024 * 1024;
const LIVE_FREE_PREVIEWS_BETWEEN_FINALS = 3;
const FRONTIER_V4_MODEL = {
  version: "2026.12.14-frontier-v4",
  model_id: "frontier-v4",
  filename: "yiddish-frontier-v4-q4_k_m.gguf",
  r2_key: "v4/yiddish-frontier-v4-q4_k_m.gguf",
  bytes: 8639907264,
  sha256: "09fc60a3bf1ccac94e0469e6bcdb396614b1f5522e585ebf9ae63567766c971e",
};
const MODEL_DOWNLOAD_TTL_SEC = 1800;
const MODEL_DOWNLOADS_PER_30D = 5;

async function dispatchToPod(env, payload) {
  if (typeof env.POD_DISPATCH === "function") {
    return await env.POD_DISPATCH(payload);
  }
  const baseUrl = String(env.POD_INFERENCE_URL || "").trim().replace(/\/+$/, "");
  const apiKey = String(env.POD_API_KEY || "").trim();
  if (!baseUrl || !apiKey) return null;
  try {
    const isTranslate = payload.mode === "translate";
    const reqHeaders = {
      Authorization: `Bearer ${apiKey}`,
      "User-Agent": "3Yiddish-Broker/1.0",
    };
    let body;
    if (isTranslate) {
      reqHeaders["Content-Type"] = "application/json";
      body = JSON.stringify({
        mode: "translate",
        direction: payload.direction,
        text: payload.text,
      });
    } else {
      reqHeaders["Content-Type"] = "application/octet-stream";
      reqHeaders["X-3Y-Mode"] = payload.mode;
      reqHeaders["X-3Y-Filename"] = payload.filename || "audio.wav";
      if (payload.live) {
        reqHeaders["X-3Y-Live"] = "1";
        reqHeaders["X-3Y-Final"] = payload.isFinal ? "1" : "0";
      }
      body = payload.audioBytes;
    }
    const resp = await fetch(`${baseUrl}/v1/infer`, {
      method: "POST",
      headers: reqHeaders,
      body,
      signal: AbortSignal.timeout(payload.timeoutMs || 45000),
    });
    if (resp.status === 409) {
      const out = await resp.json().catch(() => null);
      if (out && out.error === "stale_preview") {
        return { status: "STALE_PREVIEW" };
      }
    }
    if (!resp.ok) return null;
    const out = await resp.json().catch(() => null);
    if (!out || typeof out !== "object" || typeof out.error === "string") return null;
    return { status: "COMPLETED", output: out };
  } catch {
    return null;
  }
}

async function dispatchToRunpod(env, payload) {
  if (typeof env.RUNPOD_DISPATCH === "function") {
    try {
      return await env.RUNPOD_DISPATCH(payload);
    } catch {
      return { unavailable: true, error: "network_error" };
    }
  }
  if (!env.RUNPOD_ENDPOINT_ID || !env.RUNPOD_API_KEY) {
    return { unavailable: true };
  }
  const route = payload.sync ? "runsync" : "run";
  try {
    const resp = await fetch(`https://api.runpod.ai/v2/${env.RUNPOD_ENDPOINT_ID}/${route}`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${env.RUNPOD_API_KEY}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify({ input: payload.input }),
      signal: AbortSignal.timeout(25000),
    });
    if (!resp.ok) return { unavailable: true, status: resp.status };
    return await resp.json();
  } catch {
    return { unavailable: true, error: "network_error" };
  }
}

async function pollRunpodStatus(env, runpodJobId) {
  if (typeof env.RUNPOD_STATUS === "function") {
    try {
      return await env.RUNPOD_STATUS(runpodJobId);
    } catch {
      return null;
    }
  }
  if (!env.RUNPOD_ENDPOINT_ID || !env.RUNPOD_API_KEY) return null;
  try {
    const resp = await fetch(`https://api.runpod.ai/v2/${env.RUNPOD_ENDPOINT_ID}/status/${runpodJobId}`, {
      headers: { Authorization: `Bearer ${env.RUNPOD_API_KEY}` },
      signal: AbortSignal.timeout(25000),
    });
    if (!resp.ok) return null;
    return await resp.json();
  } catch {
    return null;
  }
}

async function finalizeCompletedJob(env, sql, job, user, output, now, { rawAudioBytes = null, ctx = null } = {}) {
  const actualMs = Number(output?.audio_ms || (output?.duration ? output.duration * 1000 : 0) || job.duration_ms || 0);
  const actualCredits =
    job.mode === "translate"
      ? job.credits_held
      : estimateJobCredits(job.mode, { durationMs: actualMs });
  const finalCredits = actualCredits;

  const delta = job.credits_held - finalCredits;
  if (delta > 0) {
    await recordLedgerMutation(env, sql, makeId, {
      userId: job.user_id,
      delta,
      reason: job.mode === "speech_en" ? "speech_en_refund" : "stt_refund",
      refId: job.job_id,
      nowSec: now,
    });
  } else if (delta < 0) {
    await recordLedgerMutation(env, sql, makeId, {
      userId: job.user_id,
      delta,
      reason: job.mode === "speech_en" ? "speech_en_settle" : "stt_settle",
      refId: job.job_id,
      nowSec: now,
      requireNonNegative: false,
    });
  }

  // Opt-in sharing cashback (+2 cr/min) strictly blocked on Private Note!
  // Paid only when R2_CONTRIBUTE stores a unique (non-duplicate) clip.
  const cashback = estimateSharingCashback(job.mode, actualMs, user.consent_model_sharing === 1, job.private_note === 1);

  // Record estimated daily Runpod burn (cents) for $5/day global circuit breaker
  if (job.mode !== "translate") {
    const dayKey = `daily_spend_cents_${utcDayKey(now)}`;
    const prev = Number(await getSystemSetting(sql, dayKey, "0"));
    const addCents = Math.max(1, Math.ceil((actualMs / 60000) * CREDIT_RATES.EST_CENTS_PER_AUDIO_MIN));
    const nextSpent = prev + addCents;
    await setSystemSetting(sql, dayKey, String(nextSpent), now);
    const capCents = Number(await getSystemSetting(sql, "daily_spend_cap_cents", String(CREDIT_RATES.DEFAULT_DAILY_SPEND_CAP_CENTS)));
    if (prev < capCents && nextSpent >= capCents) {
      enqueueAdminWebhook(ctx, env, sql, "ops.spend_cap_hit", {
        utc_day: utcDayKey(now),
        spent_cents: nextSpent,
        cap_cents: capCents,
      }, now);
    }
  }

  // Zero-harm 64-bit orthographic watermark on hosted Yiddish text output
  const wmBits = await deriveWatermarkBits(env.WATERMARK_SECRET, job.user_id, job.job_id, now);
  const result = { ...output };
  if (typeof result.text === "string" && wmBits && job.mode !== "translate") {
    result.text = applyZeroHarmWatermark(result.text, wmBits).text;
  } else if (typeof result.text === "string" && wmBits && job.direction === "en-yi") {
    result.text = applyZeroHarmWatermark(result.text, wmBits).text;
  }

  // If user explicitly opted into Model Improvement Sharing AND this is NOT a Private Note,
  // copy unique audio to anonymized contribute queue BEFORE deleting ephemeral R2 object.
  if (
    cashback > 0 &&
    job.private_note === 0 &&
    user.consent_model_sharing === 1 &&
    typeof output?.text === "string" &&
    output.text.trim() &&
    env.R2_CONTRIBUTE &&
    typeof env.R2_CONTRIBUTE.put === "function"
  ) {
    let audioPayload = rawAudioBytes;
    if (!audioPayload && job.r2_audio_key && env.R2_EPHEMERAL && typeof env.R2_EPHEMERAL.get === "function") {
      const obj = await env.R2_EPHEMERAL.get(job.r2_audio_key).catch(() => null);
      if (obj && obj.body) audioPayload = obj.body;
    }
    let audioBuf = null;
    if (audioPayload instanceof Uint8Array) {
      audioBuf = audioPayload;
    } else if (audioPayload instanceof ArrayBuffer) {
      audioBuf = new Uint8Array(audioPayload);
    } else if (audioPayload) {
      audioBuf = new Uint8Array(await new Response(audioPayload).arrayBuffer());
    }
    if (audioBuf && audioBuf.byteLength > 0) {
      const audioSha = await sha256Hex(audioBuf);
      const dup = await findDuplicateHash(sql, audioSha);
      if (!dup) {
        await recordLedgerMutation(env, sql, makeId, {
          userId: job.user_id,
          delta: cashback,
          reason: "sharing_cashback",
          refId: job.job_id,
          nowSec: now,
        });
        const clipId = makeId("clp");
        const conKey = `shared/${clipId}.wav`;
        await env.R2_CONTRIBUTE.put(conKey, audioBuf, { httpMetadata: { contentType: "audio/wav" } });
        await sql(
          "INSERT INTO contribute_clips(clip_id, source_user_id, source_job_id, r2_audio_key, draft_text, duration_ms, audio_sha256, pool, status, created_at) VALUES(?,?,?,?,?,?,?, 'train_pool', 'open', ?)",
          clipId,
          job.user_id,
          job.job_id,
          conKey,
          output.text.trim(),
          actualMs,
          audioSha,
          now
        ).run();
        await registerMediaHash(sql, audioSha, "clip", clipId, now);
        enqueueAdminWebhook(ctx, env, sql, "clip.shared", {
          clip_id: clipId,
          duration_ms: actualMs,
          pool: "train_pool",
          audio_path: `/api/v1/admin/clips/${clipId}/audio`,
        }, now);
      }
    }
  }

  // Delete ephemeral R2 audio object immediately after inference (zero retention!)
  if (job.r2_audio_key && env.R2_EPHEMERAL && typeof env.R2_EPHEMERAL.delete === "function") {
    await env.R2_EPHEMERAL.delete(job.r2_audio_key).catch(() => {});
  }

  // Private Note strictly prevents storing transcript or result payload in D1!
  const storedJson = job.private_note === 1 ? null : JSON.stringify(result);
  await sql(
    "UPDATE jobs SET status='completed', credits_final=?, duration_ms=?, watermark_bits=?, r2_audio_key=NULL, result_json=?, updated_at=? WHERE job_id=?",
    finalCredits,
    actualMs,
    wmBits,
    storedJson,
    now,
    job.job_id
  ).run();

  return { status: "completed", job_id: job.job_id, ...result };
}

async function broker(request, env, ctx) {
  const url = new URL(request.url);
  if (!ALLOWED_ORIGINS.has(url.origin)) return error(404, "Not found");
  const reqOrigin = url.origin;
  if (!url.pathname.startsWith(base)) {
    // Forward legacy local-sharing relay endpoints (/send, /log) internally to 3yiddish-contribute
    if (request.method === "POST" && (url.pathname === "/send" || url.pathname === "/log")) {
      if (env.RELAY && typeof env.RELAY.fetch === "function") {
        return await env.RELAY.fetch(request);
      }
      return error(503, "Contribution relay unavailable.");
    }
    // Redirect browser/installer visits from legacy yiddish.tripleu.org to primary 3yiddish.tripleu.org
    if (reqOrigin === LEGACY_ORIGIN && (request.method === "GET" || request.method === "HEAD")) {
      return new Response(null, {
        status: 301,
        headers: { ...headers, Location: `${PRIMARY_ORIGIN}${url.pathname}${url.search}` },
      });
    }
    if (env.ASSETS && typeof env.ASSETS.fetch === "function" && (request.method === "GET" || request.method === "HEAD")) {
      const p = url.pathname;
      if (p.startsWith("/__")) return error(404, "Not found");
      if (
        p === "/" ||
        p === "/rankings" ||
        p === "/rankings/" ||
        p === "/benchmark" ||
        p === "/benchmark/" ||
        p === "/privacy" ||
        p === "/privacy/" ||
        p === "/terms" ||
        p === "/terms/"
      ) {
        return await env.ASSETS.fetch(new Request(`${PRIMARY_ORIGIN}/index.html`, request));
      }
      const assetRes = await env.ASSETS.fetch(request);
      if (assetRes.status !== 404) {
        if (p === "/install-app.sh" || p === "/install-app.ps1") {
          const h = new Headers(assetRes.headers);
          h.set("Content-Type", "text/plain; charset=utf-8");
          h.set("X-Content-Type-Options", "nosniff");
          return new Response(assetRes.body, { status: assetRes.status, headers: h });
        }
        return assetRes;
      }
    }
    return error(404, "Not found");
  }
  const route = request.method + " " + url.pathname.slice(base.length);
  const now = Math.floor(Date.now() / 1000);
  const sql = (query, ...args) => env.DB.prepare(query).bind(...args);
  const param = key => single(url.searchParams, key);
  const allowedOwners = parseAllowedOwnerIds(env);
  const ipHash = await getClientIpHash(request, env);

  // 1. Public Vue 3 Rankings (strictly disabled / 404 while private preview gate is active)
  if (route.startsWith("GET rankings/")) {
    if (allowedOwners) return error(404, "Not found");
    if (ipHash !== null) {
      const rl = await checkRateLimit(sql, "rl:rank:" + ipHash, SECURITY_LIMITS.RANKINGS_PER_IP_MIN, 60, now);
      if (!rl.ok) return error(429, "Too many requests. Please try again shortly.");
    }
    const res = await handlePublicRankings(route, url, sql, headers);
    if (res) return res;
  }

  // 1b. Internal HMAC-signed ephemeral audio fetch for Runpod Serverless worker (zero R2 keys on Runpod!)
  const mEph = /^GET internal\/ephemeral\/([A-Za-z0-9_-]{1,128})$/.exec(route);
  if (mEph) {
    if (!env.EPHEMERAL_FETCH_SECRET || !env.R2_EPHEMERAL || typeof env.R2_EPHEMERAL.get !== "function") {
      return error(404, "Not found");
    }
    const jobId = mEph[1];
    const expStr = param("exp");
    const sig = param("sig");
    const exp = Number(expStr);
    if (!/^\d{10,12}$/.test(expStr) || !Number.isFinite(exp) || exp < now || exp > now + 1800) {
      return error(403, "Expired or invalid fetch link.");
    }
    if (!(await verifyHmacHex(env.EPHEMERAL_FETCH_SECRET, `${jobId}:${expStr}`, sig))) {
      return error(403, "Invalid fetch signature.");
    }
    const job = await sql(
      "SELECT r2_audio_key FROM jobs WHERE job_id = ? AND status IN ('queued','running') AND r2_audio_key IS NOT NULL",
      jobId
    ).first();
    if (!job || !job.r2_audio_key) return error(404, "Audio expired or already deleted.");
    const obj = await env.R2_EPHEMERAL.get(job.r2_audio_key);
    if (!obj) return error(404, "Audio object unavailable.");
    return new Response(obj.body, {
      status: 200,
      headers: { ...headers, "Content-Type": "application/octet-stream" },
    });
  }

  // 1d. Signed JTech-issued model weight download (GET/HEAD /api/v1/models/v4/file?uid=...&exp=...&sig=...)
  if (route === "GET models/v4/file" || route === "HEAD models/v4/file") {
    const signSecret = env.MODEL_SIGN_SECRET || env.EPHEMERAL_FETCH_SECRET;
    if (!signSecret || !env.R2_MODELS || typeof env.R2_MODELS.head !== "function") {
      return error(503, "Model storage unavailable.");
    }
    const uid = param("uid");
    const expStr = param("exp");
    const sig = param("sig");
    const rawIpParam = param("ip");
    const ipTag = rawIpParam || "any";
    const exp = Number(expStr);
    if (
      !/^[1-9]\d{0,12}$/.test(uid) ||
      !/^\d{10,12}$/.test(expStr) ||
      !Number.isFinite(exp) ||
      exp < now ||
      exp > now + MODEL_DOWNLOAD_TTL_SEC + 60 ||
      (ipTag !== "any" && !/^[a-f0-9]{12}$/.test(ipTag))
    ) {
      return error(403, "Expired or invalid model download link.");
    }
    const sigValid =
      (await verifyHmacHex(signSecret, `model:v4:${uid}:${expStr}:${ipTag}`, sig)) ||
      (ipTag === "any" && rawIpParam === "" && (await verifyHmacHex(signSecret, `model:v4:${uid}:${expStr}`, sig)));
    if (!sigValid) {
      return error(403, "Invalid model download signature.");
    }
    if (ipTag !== "any" && (!ipHash || ipHash.slice(0, 12) !== ipTag)) {
      return error(403, "Download link is bound to the requesting IP. Refresh in 3Yiddish.");
    }
    const head = await env.R2_MODELS.head(FRONTIER_V4_MODEL.r2_key);
    if (!head) return error(404, "Model file not available yet.");
    const totalSize = Number(head.size);
    const baseHeaders = {
      ...headers,
      "Cache-Control": "private, no-store",
      "Content-Type": "application/octet-stream",
      "Content-Disposition": `attachment; filename="${FRONTIER_V4_MODEL.filename}"`,
      "Accept-Ranges": "bytes",
      ...(head.httpEtag ? { ETag: head.httpEtag } : {}),
    };
    if (request.method === "HEAD") {
      return new Response(null, { status: 200, headers: { ...baseHeaders, "Content-Length": String(totalSize) } });
    }
    const rangeHdr = request.headers.get("range");
    if (rangeHdr) {
      const m = /^bytes=(\d+)-(\d*)$/.exec(rangeHdr.trim());
      if (!m) {
        return new Response("Invalid Range", { status: 416, headers: { ...headers, "Content-Range": `bytes */${totalSize}` } });
      }
      const start = Number(m[1]);
      const end = m[2] ? Math.min(totalSize - 1, Number(m[2])) : totalSize - 1;
      if (!Number.isFinite(start) || !Number.isFinite(end) || start >= totalSize || end < start) {
        return new Response("Range Not Satisfiable", { status: 416, headers: { ...headers, "Content-Range": `bytes */${totalSize}` } });
      }
      const length = end - start + 1;
      const obj = await env.R2_MODELS.get(FRONTIER_V4_MODEL.r2_key, { range: { offset: start, length } });
      if (!obj) return error(404, "Model file not available.");
      return new Response(obj.body, {
        status: 206,
        headers: {
          ...baseHeaders,
          "Content-Length": String(length),
          "Content-Range": `bytes ${start}-${end}/${totalSize}`,
        },
      });
    }
    const obj = await env.R2_MODELS.get(FRONTIER_V4_MODEL.r2_key);
    if (!obj) return error(404, "Model file not available.");
    return new Response(obj.body, {
      status: 200,
      headers: { ...baseHeaders, "Content-Length": String(totalSize) },
    });
  }

  // 1e. Native HMAC-signed ZIP upload directly to R2_QUARANTINE (PUT /api/v1/contribute/upload/{submission_id})
  const mZipPut = /^PUT contribute\/upload\/([A-Za-z0-9_-]{1,128})$/.exec(route);
  if (mZipPut) {
    const signSecret = env.EPHEMERAL_FETCH_SECRET;
    if (!signSecret || !env.R2_QUARANTINE || typeof env.R2_QUARANTINE.put !== "function") {
      return error(503, "ZIP upload storage unavailable.");
    }
    const subId = mZipPut[1];
    const expStr = param("exp");
    const lenStr = param("len");
    const sig = param("sig");
    const exp = Number(expStr);
    const expectedLen = Number(lenStr);
    if (
      !/^\d{10,12}$/.test(expStr) ||
      !/^\d{1,12}$/.test(lenStr) ||
      !Number.isFinite(exp) ||
      exp < now ||
      exp > now + 1800 ||
      !Number.isInteger(expectedLen) ||
      expectedLen < 4 ||
      expectedLen > ZIP_LIMIT_BYTES
    ) {
      return error(403, "Expired or invalid upload link.");
    }
    if (!(await verifyHmacHex(signSecret, `zip:${subId}:${expStr}:${lenStr}`, sig))) {
      return error(403, "Invalid upload signature.");
    }
    const sub = await sql("SELECT submission_id, r2_key, bytes, status FROM zip_submissions WHERE submission_id = ?", subId).first();
    if (!sub || sub.status !== "uploading" || Number(sub.bytes) !== expectedLen) {
      return error(404, "Upload session not found or already closed.");
    }
    const clHeader = request.headers.get("content-length");
    if (clHeader !== null && (!/^\d+$/.test(clHeader.trim()) || Number(clHeader) !== expectedLen)) {
      return error(400, "Content-Length mismatch.");
    }
    let contentSha = null;
    if (expectedLen > 10 * 1024 * 1024 && request.body) {
      if (clHeader === null) {
        return error(400, "Content-Length header required.");
      }
      const putRes = await env.R2_QUARANTINE.put(sub.r2_key, request.body, { httpMetadata: { contentType: "application/zip" } });
      if (putRes?.checksums?.sha256) {
        contentSha = hex(putRes.checksums.sha256);
      }
    } else {
      const bodyBuf = await request.arrayBuffer();
      if (bodyBuf.byteLength !== expectedLen) {
        return error(400, "Uploaded byte length mismatch.");
      }
      contentSha = await sha256Hex(bodyBuf);
      await env.R2_QUARANTINE.put(sub.r2_key, bodyBuf, { httpMetadata: { contentType: "application/zip" } });
    }
    if (contentSha) {
      await sql("UPDATE zip_submissions SET content_sha256=? WHERE submission_id=?", contentSha, subId).run();
    }
    return new Response(null, { status: 200, headers });
  }

  // 1c. Scanner daemon callback for private ZIP quarantine scan results (authenticated via SCANNER_SECRET)
  const mScan = /^POST internal\/uploads\/([A-Za-z0-9_-]{1,128})\/scan$/.exec(route);
  if (mScan) {
    const provided = request.headers.get("x-scanner-token") || "";
    if (!env.SCANNER_SECRET || provided.length < 16 || !(await verifyHmacHex(env.SCANNER_SECRET, "scanner", await hmacHex(env.SCANNER_SECRET, provided === env.SCANNER_SECRET ? "scanner" : "mismatch")))) {
      return error(403, "Scanner auth required.");
    }
    const subId = mScan[1];
    const body = (await request.json().catch(() => null)) ?? {};
    const scanStatus = String(body.scan_status || "");
    if (!["clean", "infected", "rejected", "error"].includes(scanStatus)) {
      return error(400, "Invalid scan_status.");
    }
    const sub = await sql("SELECT submission_id, r2_key FROM zip_submissions WHERE submission_id = ?", subId).first();
    if (!sub) return error(404, "Submission not found.");
    const summaryObj =
      body.summary && typeof body.summary === "object" && !Array.isArray(body.summary)
        ? { ...body.summary }
        : {};
    if (Array.isArray(body.summary?.file_hashes)) {
      const duplicateFiles = [];
      for (const entry of body.summary.file_hashes.slice(0, 500)) {
        const sha = typeof entry?.sha256 === "string" ? entry.sha256.trim().toLowerCase() : "";
        if (!/^[a-f0-9]{64}$/.test(sha)) continue;
        const dup = await findDuplicateHash(sql, sha);
        if (dup) {
          duplicateFiles.push({
            name: String(entry?.name || "").slice(0, 200),
            sha256: sha,
            source_type: dup.source_type,
            source_ref: dup.source_ref,
          });
        }
      }
      summaryObj.duplicate_files = duplicateFiles;
      summaryObj.duplicate_count = duplicateFiles.length;
    }
    const summary = JSON.stringify(summaryObj).slice(0, 8192);
    const nextStatus = scanStatus === "infected" || scanStatus === "rejected" ? "rejected" : undefined;
    if (nextStatus) {
      await sql(
        "UPDATE zip_submissions SET scan_status=?, scan_summary_json=?, status='rejected', admin_note='auto_quarantine_scanner', updated_at=? WHERE submission_id=?",
        scanStatus,
        summary,
        now,
        subId
      ).run();
      if (sub.r2_key && env.R2_QUARANTINE && typeof env.R2_QUARANTINE.delete === "function") {
        await env.R2_QUARANTINE.delete(sub.r2_key).catch(() => {});
      }
    } else {
      await sql(
        "UPDATE zip_submissions SET scan_status=?, scan_summary_json=?, updated_at=? WHERE submission_id=?",
        scanStatus,
        summary,
        now,
        subId
      ).run();
    }
    enqueueAdminWebhook(ctx, env, sql, "upload.scanned", {
      submission_id: subId,
      scan_status: scanStatus,
      summary: summaryObj,
      review_path: `/api/v1/admin/uploads/${subId}`,
    }, now);
    return Response.json({ status: "ok", submission_id: subId, scan_status: scanStatus }, { headers });
  }

  // 2. DiscourseConnect Native & Web Sign-In (NEVER log URLs or callback queries!)
  if (route === "GET auth/jtech/start" || route === "GET auth/jtech/callback") {
    if (!env.JTECH_SSO_SECRET) return error(503, "JTech sign-in is not configured yet.");
    const key = await crypto.subtle.importKey(
      "raw",
      encoder.encode(env.JTECH_SSO_SECRET),
      { name: "HMAC", hash: "SHA-256" },
      false,
      ["sign", "verify"]
    );
    if (route === "GET auth/jtech/start") {
      if (ipHash !== null) {
        const rl = await checkRateLimit(sql, "rl:astart:" + ipHash, SECURITY_LIMITS.AUTH_START_PER_IP_MIN, 60, now);
        if (!rl.ok) return error(429, "Too many sign-in attempts. Wait a minute and try again.");
      }
      const platform = param("platform"), target = param("return_to");
      const state = param("state"), challenge = param("challenge");
      if (!allowed(platform, target) || !isHex(state, 32) || !isHex(challenge)) return invalid();
      const nonce = hex(random());
      const ssoOrigin = String(env.SSO_CALLBACK_ORIGIN || LEGACY_ORIGIN).replace(/\/+$/, "");
      const payload = new URLSearchParams({ nonce, return_sso_url: ssoOrigin + base + "auth/jtech/callback" });
      const sso = btoa(payload.toString());
      const sig = hex(await crypto.subtle.sign("HMAC", key, encoder.encode(sso)));
      const provider = new URL("https://jtechforums.org/session/sso_provider");
      provider.search = new URLSearchParams({ sso, sig });
      await env.DB.batch([
        sql("DELETE FROM auth_nonces WHERE expires <= ?", now),
        sql("DELETE FROM auth_codes WHERE expires <= ?", now),
        sql("DELETE FROM auth_sessions WHERE expires <= ? OR (rotated_grace_until IS NOT NULL AND rotated_grace_until <= ?)", now, now),
        sql("INSERT INTO auth_nonces VALUES (?,?,?,?,?,?)", nonce, state, challenge, platform, target, now + 300),
      ]);
      return redirect(provider);
    }

    const sso = param("sso"), sig = param("sig");
    if (
      !sso ||
      !isHex(sig) ||
      !(await crypto.subtle.verify("HMAC", key, Uint8Array.from(sig.match(/../g), x => parseInt(x, 16)), encoder.encode(sso)))
    ) {
      return invalid();
    }
    let decodedSso;
    try {
      decodedSso = atob(sso);
    } catch {
      return invalid();
    }
    const claims = new URLSearchParams(decodedSso);
    const nonce = single(claims, "nonce"), id = single(claims, "external_id"), user = single(claims, "username");
    const tlRaw = single(claims, "trust_level");
    const trustLevel = /^[0-4]$/.test(tlRaw) ? +tlRaw : 0;
    if (!isHex(nonce)) return invalid();
    const entry = await sql("DELETE FROM auth_nonces WHERE nonce=? AND expires>? RETURNING *", nonce, now).first();
    if (
      !entry ||
      !allowed(entry.platform, entry.return_to) ||
      !/^[1-9]\d*$/.test(id) ||
      !Number.isSafeInteger(+id) ||
      !user ||
      /[\x00-\x1f\x7f]/.test(user) ||
      ["failed", "suspended", "silenced"].some(k => claims.getAll(k).some(v => v !== "false" && v !== "0"))
    ) {
      return invalid();
    }
    // Private preview gate: block non-owner accounts BEFORE inserting any user row or auth code!
    if (allowedOwners && !allowedOwners.has(+id)) {
      return error(403, "Private preview only.");
    }
    const account = await sql(
      `INSERT INTO users(jtech_user_id, jtech_username, trust_level, signup_ip_hash, created_at, last_login_at)
       VALUES(?,?,?,?,?,?)
       ON CONFLICT(jtech_user_id) DO UPDATE SET
         jtech_username = excluded.jtech_username,
         trust_level = CASE WHEN excluded.trust_level > users.trust_level THEN excluded.trust_level ELSE users.trust_level END,
         last_login_at = excluded.last_login_at
       WHERE banned_at IS NULL
       RETURNING jtech_user_id, trust_level, starter_granted`,
      +id,
      user,
      trustLevel,
      ipHash,
      now,
      now
    ).first();
    if (!account) return error(403, "Account unavailable.");

    // Launch Starter Credits: When STARTER_CREDITS="1", TL0=30, TL1=150, TL>=2=300 (idempotent one-time grant).
    // Default ("0"/unset) keeps 0 balance for strict backward compatibility with login-only tests!
    if (env.STARTER_CREDITS === "1" && !account.starter_granted) {
      let ipCapped = false;
      if (ipHash !== null) {
        const ipRow = await sql(
          "SELECT COUNT(*) AS n FROM users WHERE signup_ip_hash = ? AND starter_granted = 1 AND created_at >= ?",
          ipHash,
          now - 30 * 86400
        ).first();
        if (Number(ipRow?.n || 0) >= SECURITY_LIMITS.STARTER_GRANTS_PER_IP_30D) {
          ipCapped = true;
        }
      }
      const marked = await sql("UPDATE users SET starter_granted=1 WHERE jtech_user_id=? AND starter_granted=0 RETURNING jtech_user_id", +id).first();
      if (marked && !ipCapped) {
        const grant =
          account.trust_level >= 2
            ? CREDIT_RATES.STARTER_TL2
            : account.trust_level >= 1
              ? CREDIT_RATES.STARTER_TL1
              : CREDIT_RATES.STARTER_TL0;
        await recordLedgerMutation(env, sql, makeId, {
          userId: +id,
          delta: grant,
          reason: "starter_grant",
          refId: `tl${account.trust_level}`,
          nowSec: now,
        });
      }
    }

    const code = "3y_code_" + opaque();
    await sql("INSERT INTO auth_codes VALUES (?,?,?,?,?,?)", await hash(code), +id, entry.state, entry.challenge, entry.platform, now + 60).run();
    const target = new URL(entry.return_to);
    target.search = new URLSearchParams({ code, state: entry.state });
    return redirect(target);
  }

  // 3. Single-Use Code Exchange (backward compatible: returns {token, session_id, expires_at})
  if (route === "POST auth/exchange") {
    if (ipHash !== null) {
      const rl = await checkRateLimit(sql, "rl:aex:" + ipHash, SECURITY_LIMITS.AUTH_EXCHANGE_PER_IP_MIN, 60, now);
      if (!rl.ok) return error(429, "Too many code exchange attempts. Wait a minute and try again.");
    }
    if (!request.headers.get("content-type")?.startsWith("application/json") || Number(request.headers.get("content-length")) > 4096) {
      return invalid();
    }
    const { code, verifier, platform, state, device_label } = (await request.json().catch(() => null)) ?? {};
    if (
      typeof code !== "string" ||
      !/^3y_code_[A-Za-z0-9_-]{43}$/.test(code) ||
      !isHex(verifier) ||
      !isHex(state, 32) ||
      !["cli", "desktop", "android", "web"].includes(platform)
    ) {
      return invalid();
    }
    const row = await sql(
      `DELETE FROM auth_codes WHERE digest=? AND challenge=? AND platform=? AND state=? AND expires>? RETURNING user_id`,
      await hash(code),
      await hash(verifier),
      platform,
      state,
      now
    ).first();
    if (!row) return invalid();
    if (allowedOwners && !allowedOwners.has(row.user_id)) return error(403, "Private preview only.");
    const token = "3y_tok_" + opaque();
    const sessionId = makeId("ses");
    const expiresAt = now + SESSION_TTL_SEC;
    const label = typeof device_label === "string" ? device_label.slice(0, 64) : platform;
    const country = request.headers.get("cf-ipcountry") || null;
    await sql(
      "INSERT INTO auth_sessions(digest, user_id, platform, expires, session_id, device_label, created_at, last_used_at, ip_country) VALUES(?,?,?,?,?,?,?,?,?)",
      await hash(token),
      row.user_id,
      platform,
      expiresAt,
      sessionId,
      label,
      now,
      now,
      country
    ).run();
    return Response.json({ token, session_id: sessionId, expires_at: expiresAt }, { headers });
  }

  // 6b-fast. Hosted Live Mode Single-Roundtrip D1 Fast Path (auth + ops + quota + preview count in 1 DB.batch!)
  if (route === "POST live/chunk") {
    const auth = request.headers.get("authorization") || "";
    if (!/^Bearer 3y_tok_[A-Za-z0-9_-]{43}$/.test(auth)) return error(401, "Sign in required.");
    const digest = await hash(auth.slice(7));
    const dayKey = `daily_spend_cents_${utcDayKey(now)}`;
    const dayStart = now - (now % 86400);
    const preRes = await env.DB.batch([
      sql(
        `SELECT u.jtech_user_id, u.jtech_username, u.balance_credits, u.trust_level, u.role,
                u.leaderboard_opt_in, u.display_name, u.consent_diagnostics, u.consent_model_sharing,
                u.accepted_corrections, u.canary_seen, u.canary_passed, u.earning_frozen,
                s.digest AS session_digest, s.session_id, s.platform, s.device_label,
                s.expires AS session_expires, s.rotated_grace_until, s.last_used_at
           FROM users u JOIN auth_sessions s ON u.jtech_user_id = s.user_id
          WHERE s.digest = ? AND s.expires > ? AND u.banned_at IS NULL
            AND (s.rotated_grace_until IS NULL OR s.rotated_grace_until > ?)`,
        digest,
        now,
        now
      ),
      sql("SELECT key, value FROM system_kv WHERE key IN ('hosted_paused', 'daily_spend_cap_cents', ?)", dayKey),
      sql(
        `SELECT COALESCE(SUM(duration_ms), 0) AS ms FROM jobs
          WHERE user_id = (SELECT user_id FROM auth_sessions WHERE digest = ?)
            AND mode != 'translate' AND status != 'failed' AND created_at >= ?`,
        digest,
        dayStart
      ),
      sql(
        `SELECT COUNT(*) AS n FROM jobs
          WHERE user_id = (SELECT user_id FROM auth_sessions WHERE digest = ?)
            AND mode IN ('live_stt','live_speech_en','live_speech_yi')
            AND credits_final = 0
            AND rowid > COALESCE(
              (SELECT MAX(rowid) FROM jobs
                WHERE user_id = (SELECT user_id FROM auth_sessions WHERE digest = ?)
                  AND mode IN ('live_stt','live_speech_en','live_speech_yi')
                  AND credits_final > 0),
              0
            )`,
        digest,
        digest
      ),
    ]);
    const user = preRes[0]?.results?.[0] || null;
    if (!user || (allowedOwners && !allowedOwners.has(user.jtech_user_id))) {
      return error(401, "Sign in required.");
    }
    if (ipHash !== null || env.ENFORCE_LIVE_RL === "1") {
      const rl = await checkRateLimit(sql, `rl:live:${user.jtech_user_id}`, SECURITY_LIMITS.LIVE_CHUNK_PER_USER_MIN, 60, now);
      if (!rl.ok) return error(429, "Live chunk rate limit exceeded. Slow down slightly.");
    }
    if (!user.rotated_grace_until) {
      const sid = user.session_id || makeId("ses");
      const needsTouch = !user.session_id || now - Number(user.last_used_at || 0) >= 300;
      if (needsTouch) {
        const touch = sql(
          "UPDATE auth_sessions SET expires = ?, last_used_at = ?, session_id = COALESCE(session_id, ?) WHERE digest = ?",
          now + SESSION_TTL_SEC,
          now,
          sid,
          digest
        ).run();
        if (ctx && typeof ctx.waitUntil === "function" && user.session_id) {
          ctx.waitUntil(touch.catch(() => {}));
        } else {
          await touch;
        }
      }
      user.session_id = sid;
    }

    const kvMap = Object.fromEntries((preRes[1]?.results || []).map(r => [r.key, r.value]));
    if (kvMap.hosted_paused === "1") {
      return error(503, "Hosted inference is temporarily paused.");
    }
    const capCents = Number(kvMap.daily_spend_cap_cents ?? CREDIT_RATES.DEFAULT_DAILY_SPEND_CAP_CENTS);
    const spentCents = Number(kvMap[dayKey] ?? 0);
    if (Number.isFinite(capCents) && capCents > 0 && spentCents >= capCents) {
      return error(503, "Daily hosted capacity reached. Try again tomorrow or run locally.");
    }

    const hasPod = typeof env.POD_DISPATCH === "function" || (env.POD_INFERENCE_URL && env.POD_API_KEY);
    if (!hasPod) {
      return error(503, "Live hosted engine is not ready yet. No credits charged.");
    }

    const ct = request.headers.get("content-type") || "";
    if (!ct.startsWith("multipart/form-data")) {
      return error(415, "Live chunk must be multipart/form-data.");
    }
    const form = await request.formData().catch(() => null);
    if (!form) return error(400, "Invalid multipart upload.");
    const mode = String(form.get("mode") || "stt");
    if (!["stt", "speech_en", "speech_yi"].includes(mode)) return error(400, "mode must be stt, speech_en, or speech_yi.");
    const isFinal = ["1", "true"].includes(String(form.get("final") || "").toLowerCase());
    const declDurationMs = Math.max(0, Math.min(30000, Number(form.get("duration_ms") || 0) || 0));
    const file = form.get("file");
    if (!file || typeof file.arrayBuffer !== "function") return error(400, "Missing file field.");
    const audioBytes = new Uint8Array(await file.arrayBuffer());
    if (audioBytes.byteLength === 0 || audioBytes.byteLength > LIVE_CHUNK_MAX_BYTES) {
      return error(413, "Live audio chunk must be between 1 byte and 2 MiB.");
    }
    const filename = String(file.name || "live.wav").slice(0, 128);

    // Require positive credit balance and enforce daily audio limit before touching GPU
    if (user.balance_credits < 1) {
      return error(402, "Insufficient credits. Earn credits in Contribute.");
    }
    const usedMs = Number(preRes[2]?.results?.[0]?.ms || 0);
    const limitMin = effectiveDailyAudioLimitMin(user);
    if ((usedMs + (isFinal ? declDurationMs : 0)) / 60000 > limitMin) {
      return error(429, `Daily audio limit (${limitMin} min/day) reached.`);
    }
    const freePreviewCount = isFinal ? 0 : Number(preRes[3]?.results?.[0]?.n || 0);
    const maxCharge = isFinal
      ? Math.max(1, estimateJobCredits(mode, { durationMs: declDurationMs }))
      : freePreviewCount >= LIVE_FREE_PREVIEWS_BETWEEN_FINALS
        ? 1
        : 0;
    if (maxCharge > 0 && user.balance_credits < maxCharge) {
      return error(402, "Insufficient credits. Earn credits in Contribute.");
    }

    const jobId = makeId("liv");
    const podMode = mode === "speech_yi" ? "stt" : mode;
    const podRes = await dispatchToPod(env, {
      mode: podMode,
      audioBytes,
      filename,
      job_id: jobId,
      live: true,
      isFinal,
      timeoutMs: isFinal ? 22000 : 12000,
    });
    if (podRes?.status === "STALE_PREVIEW" && !isFinal) {
      return Response.json(
        {
          status: "completed",
          job_id: jobId,
          mode,
          final: false,
          skipped: true,
          text: "",
          audio_ms: declDurationMs,
          words: [],
          credits_charged: 0,
          balance_credits: user.balance_credits,
        },
        { status: 200, headers }
      );
    }
    if (!podRes || podRes.status !== "COMPLETED" || !podRes.output) {
      return error(503, "Live hosted engine is busy or paused. No credits charged.");
    }

    const out = { ...podRes.output };
    if (mode === "speech_yi" && typeof out.text === "string" && /[A-Za-z]/.test(out.text)) {
      const trRes = await dispatchToPod(env, {
        mode: "translate",
        direction: "en-yi",
        text: out.text.trim(),
        job_id: jobId,
        timeoutMs: 12000,
      });
      if (trRes && trRes.status === "COMPLETED" && typeof trRes.output?.text === "string" && trRes.output.text.trim()) {
        out.text = trRes.output.text.trim();
        out.words = [];
      }
    }
    const actualMs = Math.max(0, Number(out.audio_ms || declDurationMs || 0));
    let chargeCredits = 0;
    if (isFinal) {
      const ratePerMin = mode === "stt" ? CREDIT_RATES.STT_PER_MIN : CREDIT_RATES.SPEECH_EN_PER_MIN;
      chargeCredits = Math.max(1, Math.ceil((Math.max(1000, actualMs) / 60000) * ratePerMin));
    } else if (freePreviewCount >= LIVE_FREE_PREVIEWS_BETWEEN_FINALS) {
      chargeCredits = 1;
    }

    const wmBits = await deriveWatermarkBits(env.WATERMARK_SECRET, user.jtech_user_id, jobId, now);
    let yiddishText;
    if (mode === "speech_en") {
      const split = splitSpeechEnOutput(out.text);
      if (split.hasSplit) {
        out.text = split.english;
        yiddishText = split.yiddish && wmBits ? applyZeroHarmWatermark(split.yiddish, wmBits).text : split.yiddish;
        out.words = [];
      }
    } else if (typeof out.text === "string" && wmBits) {
      out.text = applyZeroHarmWatermark(out.text, wmBits).text;
    }

    let balanceAfter = user.balance_credits - chargeCredits;
    const persistLiveWork = async () => {
      if (chargeCredits > 0) {
        const debit = await recordLedgerMutation(env, sql, makeId, {
          userId: user.jtech_user_id,
          delta: -chargeCredits,
          reason: mode === "stt" ? "live_stt_spend" : "live_speech_en_spend",
          refId: jobId,
          nowSec: now,
          requireNonNegative: false,
        });
        if (debit.ok && typeof debit.balance === "number") balanceAfter = debit.balance;
      }
      if (isFinal && actualMs > 0) {
        const prev = Number(await getSystemSetting(sql, dayKey, "0"));
        const addCents = Math.max(1, Math.ceil((actualMs / 60000) * CREDIT_RATES.EST_CENTS_PER_AUDIO_MIN));
        const nextSpent = prev + addCents;
        await setSystemSetting(sql, dayKey, String(nextSpent), now);
        const curCap = Number(await getSystemSetting(sql, "daily_spend_cap_cents", String(CREDIT_RATES.DEFAULT_DAILY_SPEND_CAP_CENTS)));
        if (prev < curCap && nextSpent >= curCap) {
          await enqueueAdminWebhook(null, env, sql, "ops.spend_cap_hit", {
            utc_day: utcDayKey(now),
            spent_cents: nextSpent,
            cap_cents: curCap,
          }, now);
        }
      }
      // Zero-retention: never store live audio in R2 or live transcript text in D1
      await sql(
        `INSERT INTO jobs(job_id, user_id, mode, direction, status, credits_held, credits_final, duration_ms, private_note, watermark_bits, r2_audio_key, result_json, created_at, updated_at)
         VALUES(?,?,?,NULL,'completed', ?, ?, ?, 1, ?, NULL, NULL, ?, ?)`,
        jobId,
        user.jtech_user_id,
        `live_${mode}`,
        chargeCredits,
        chargeCredits,
        isFinal ? actualMs : 0,
        wmBits,
        now,
        now
      ).run();
    };
    if (ctx && typeof ctx.waitUntil === "function") {
      ctx.waitUntil(persistLiveWork().catch(err => console.error("[live] persist failed", String(err?.message || err))));
    } else {
      await persistLiveWork();
    }

    return Response.json(
      {
        status: "completed",
        job_id: jobId,
        mode,
        final: isFinal,
        text: String(out.text || ""),
        ...(yiddishText !== undefined ? { yiddish_text: yiddishText } : {}),
        audio_ms: actualMs,
        words: Array.isArray(out.words) ? out.words : [],
        credits_charged: chargeCredits,
        balance_credits: balanceAfter,
      },
      { status: 200, headers }
    );
  }

  // Headless ops-agent auth for /api/v1/admin/* using 256-bit ADMIN_API_SECRET (when no JTech user token is attached)
  const rawAuthHeader = request.headers.get("authorization") || "";
  if (route.includes(" admin/") && !rawAuthHeader.startsWith("Bearer 3y_tok_")) {
    if (await verifyAdminApiKey(request, env)) {
      return await handleAdminRoutes({
        request,
        route,
        url,
        env,
        sql,
        user: null,
        adminKeyValid: true,
        now,
        headers,
        error,
        makeId,
        hash,
        ctx,
      });
    }
    const xAdminKey = request.headers.get("x-admin-key") || "";
    if (xAdminKey && ipHash !== null) {
      const rl = await checkRateLimit(sql, `rl:afail:${ipHash}`, SECURITY_LIMITS.ADMIN_FAIL_PER_IP_15M, 900, now);
      if (!rl.ok) return error(429, "Too many failed admin authentication attempts.");
    }
  }

  // Everything below requires an active Bearer session
  const user = await authenticateBearer(request, sql, now, allowedOwners, ctx);
  if (!user) return error(401, "Sign in required.");

  // 3b. JTech-Gated Local Model Download (GET /api/v1/models/latest)
  if (route === "GET models/latest") {
    const paused = await getSystemSetting(sql, "model_downloads_paused", "0");
    if (paused === "1") return error(503, "Local model downloads are temporarily paused.");
    const minTl = Number(await getSystemSetting(sql, "model_download_min_tl", "0"));
    if (Number.isFinite(minTl) && (user.trust_level || 0) < minTl) {
      return error(403, `JTech Forums trust level ${minTl}+ is required to download local weights.`);
    }
    if (!env.R2_MODELS || typeof env.R2_MODELS.head !== "function") {
      return error(503, "Local model storage is not ready yet.");
    }
    const head = await env.R2_MODELS.head(FRONTIER_V4_MODEL.r2_key);
    if (!head) return error(503, "Frontier v4 weights are not staged yet.");

    const recentRetry = await sql(
      "SELECT id FROM telemetry_events WHERE user_id = ? AND kind = 'model_download' AND created_at >= ? LIMIT 1",
      user.jtech_user_id,
      now - 15 * 60
    ).first();
    const isRetry = Boolean(recentRetry);

    let grants30d = 0;
    if (!isRetry) {
      const recent = await sql(
        "SELECT COUNT(*) AS n FROM telemetry_events WHERE user_id = ? AND kind = 'model_download' AND created_at >= ?",
        user.jtech_user_id,
        now - 30 * 86400
      ).first();
      grants30d = Number(recent?.n || 0);
      if (grants30d >= MODEL_DOWNLOADS_PER_30D) {
        return error(429, "Monthly local model download limit reached. Contact support on JTech Forums if you need another copy.");
      }
    }

    const expiresAt = now + MODEL_DOWNLOAD_TTL_SEC;
    let downloadUrl = await createPresignedR2GetUrl(env, {
      bucket: env.R2_MODELS_BUCKET || "3yiddish-models",
      objectKey: FRONTIER_V4_MODEL.r2_key,
      expiresInSec: MODEL_DOWNLOAD_TTL_SEC,
      nowSec: now,
    });
    if (!downloadUrl) {
      const signSecret = env.MODEL_SIGN_SECRET || env.EPHEMERAL_FETCH_SECRET;
      if (!signSecret) return error(503, "Model signing secret not configured.");
      const ipTag = ipHash ? ipHash.slice(0, 12) : "any";
      const sig = await hmacHex(signSecret, `model:v4:${user.jtech_user_id}:${expiresAt}:${ipTag}`);
      downloadUrl = `${reqOrigin}${base}models/v4/file?uid=${user.jtech_user_id}&exp=${expiresAt}&sig=${sig}&ip=${ipTag}`;
    }

    if (!isRetry) {
      await sql(
        "INSERT INTO telemetry_events(id, user_id, kind, payload_json, created_at) VALUES(?,?, 'model_download', ?, ?)",
        makeId("mdl"),
        user.jtech_user_id,
        JSON.stringify({ model_id: FRONTIER_V4_MODEL.model_id, version: FRONTIER_V4_MODEL.version }),
        now
      ).run();

      enqueueAdminWebhook(ctx, env, sql, "model.downloaded", {
        user_id: user.jtech_user_id,
        jtech_username: user.jtech_username,
        trust_level: user.trust_level || 0,
        version: FRONTIER_V4_MODEL.version,
        grants_30d: grants30d + 1,
      }, now);
    }

    return Response.json(
      {
        version: FRONTIER_V4_MODEL.version,
        model_id: FRONTIER_V4_MODEL.model_id,
        filename: FRONTIER_V4_MODEL.filename,
        bytes: Number(head.size || FRONTIER_V4_MODEL.bytes),
        sha256: FRONTIER_V4_MODEL.sha256,
        download_url: downloadUrl,
        expires_at: expiresAt,
      },
      { headers }
    );
  }

  // 4. Auth Session Management (Existing Revoke + Phase 4 Rotation/Sessions/Revoke-All)
  if (route === "POST auth/revoke") {
    await sql("DELETE FROM auth_sessions WHERE digest = ?", user.session_digest).run();
    return new Response(null, { status: 204, headers });
  }
  if (route === "POST auth/revoke-all") {
    await sql("DELETE FROM auth_sessions WHERE user_id = ?", user.jtech_user_id).run();
    return new Response(null, { status: 204, headers });
  }
  if (route === "POST auth/refresh") {
    if (user.rotated_grace_until) return error(401, "Token already rotated.");
    const claimed = await sql(
      "UPDATE auth_sessions SET rotated_grace_until = ? WHERE digest = ? AND rotated_grace_until IS NULL RETURNING digest",
      now + ROTATION_GRACE_SEC,
      user.session_digest
    ).first();
    if (!claimed) return error(401, "Token already rotated.");
    const newToken = "3y_tok_" + opaque();
    const newExpires = now + SESSION_TTL_SEC;
    const newSid = makeId("ses");
    const country = request.headers.get("cf-ipcountry") || null;
    await sql(
      "INSERT INTO auth_sessions(digest, user_id, platform, expires, session_id, device_label, created_at, last_used_at, ip_country) VALUES(?,?,?,?,?,?,?,?,?)",
      await hash(newToken),
      user.jtech_user_id,
      user.platform,
      newExpires,
      newSid,
      user.device_label || user.platform,
      now,
      now,
      country
    ).run();
    return Response.json({ token: newToken, session_id: newSid, expires_at: newExpires }, { headers });
  }
  if (route === "GET auth/sessions") {
    const rows = (
      await sql(
        `SELECT COALESCE(session_id, substr(digest,1,16)) AS session_id, platform,
                COALESCE(device_label, platform) AS device_label,
                COALESCE(created_at, expires - 2592000) AS created_at,
                COALESCE(last_used_at, expires - 2592000) AS last_used_at,
                ip_country, digest
           FROM auth_sessions
          WHERE user_id = ? AND expires > ? AND rotated_grace_until IS NULL
          ORDER BY last_used_at DESC`,
        user.jtech_user_id,
        now
      ).all()
    ).results || [];
    const sessions = rows.map(r => ({
      session_id: r.session_id,
      platform: r.platform,
      device_label: r.device_label,
      created_at: r.created_at,
      last_used_at: r.last_used_at,
      ip_country: r.ip_country,
      is_current: r.digest === user.session_digest,
    }));
    return Response.json({ sessions }, { headers });
  }
  const mDelSes = /^DELETE auth\/sessions\/([A-Za-z0-9_-]{1,128})$/.exec(route);
  if (mDelSes) {
    await sql(
      "DELETE FROM auth_sessions WHERE user_id = ? AND (session_id = ? OR (session_id IS NULL AND substr(digest, 1, 16) = ?))",
      user.jtech_user_id,
      mDelSes[1],
      mDelSes[1]
    ).run();
    return new Response(null, { status: 204, headers });
  }

  // 5. Credits Balance (EXACT contract preserved!), Ledger & Consent Preferences
  if (route === "GET credits") {
    return Response.json({ jtech_username: user.jtech_username, balance_credits: user.balance_credits }, { headers });
  }
  if (route === "GET credits/ledger") {
    const entries = (
      await sql(
        "SELECT id, delta, balance_after, reason, ref_id, created_at FROM credit_ledger WHERE user_id = ? ORDER BY created_at DESC LIMIT 100",
        user.jtech_user_id
      ).all()
    ).results || [];
    return Response.json(
      {
        jtech_username: user.jtech_username,
        balance_credits: user.balance_credits,
        trust_level: user.trust_level,
        daily_audio_limit_min: effectiveDailyAudioLimitMin(user),
        preferences: {
          leaderboard_opt_in: user.leaderboard_opt_in === 1,
          display_name: user.display_name,
          consent_diagnostics: user.consent_diagnostics === 1,
          consent_model_sharing: user.consent_model_sharing === 1,
        },
        entries,
      },
      { headers }
    );
  }
  if (route === "PATCH account/preferences") {
    const body = (await request.json().catch(() => null)) ?? {};
    const lb = typeof body.leaderboard_opt_in === "boolean" ? (body.leaderboard_opt_in ? 1 : 0) : user.leaderboard_opt_in;
    const diag = typeof body.consent_diagnostics === "boolean" ? (body.consent_diagnostics ? 1 : 0) : user.consent_diagnostics;
    const share = typeof body.consent_model_sharing === "boolean" ? (body.consent_model_sharing ? 1 : 0) : user.consent_model_sharing;
    const dname =
      body.display_name === null
        ? null
        : typeof body.display_name === "string"
        ? body.display_name.trim().slice(0, 32) || null
        : user.display_name;
    await sql(
      "UPDATE users SET leaderboard_opt_in=?, display_name=?, consent_diagnostics=?, consent_model_sharing=? WHERE jtech_user_id=?",
      lb,
      dname,
      diag,
      share,
      user.jtech_user_id
    ).run();
    return Response.json(
      {
        leaderboard_opt_in: lb === 1,
        display_name: dname,
        consent_diagnostics: diag === 1,
        consent_model_sharing: share === 1,
      },
      { headers }
    );
  }
  if (route === "DELETE account/telemetry") {
    const openClips = (
      await sql("SELECT r2_audio_key FROM contribute_clips WHERE source_user_id=? AND status='open'", user.jtech_user_id).all()
    ).results || [];
    if (env.R2_CONTRIBUTE && typeof env.R2_CONTRIBUTE.delete === "function") {
      for (const c of openClips) {
        if (c.r2_audio_key) await env.R2_CONTRIBUTE.delete(c.r2_audio_key).catch(() => {});
      }
    }
    await env.DB.batch([
      sql("UPDATE users SET consent_diagnostics=0, consent_model_sharing=0 WHERE jtech_user_id=?", user.jtech_user_id),
      sql("DELETE FROM telemetry_events WHERE user_id=?", user.jtech_user_id),
      sql(
        "DELETE FROM contribute_corrections WHERE clip_id IN (SELECT clip_id FROM contribute_clips WHERE source_user_id=? AND status='open')",
        user.jtech_user_id
      ),
      sql("DELETE FROM contribute_clips WHERE source_user_id=? AND status='open'", user.jtech_user_id),
    ]);
    return new Response(null, { status: 204, headers });
  }

  // 6. Hosted Inference (POST /api/v1/transcribe + GET /api/v1/jobs/:id)
  if (route === "POST transcribe") {
    const ops = await checkGlobalOpsGate(sql, now);
    if (!ops.ok) return error(503, ops.reason);

    const ct = request.headers.get("content-type") || "";
    let mode = "stt";
    let direction = null;
    let textInput = "";
    let privateNote = false;
    let durationMs = 0;
    let audioBytes = null;
    let filename = "audio.wav";

    if (ct.startsWith("application/json")) {
      const body = (await request.json().catch(() => null)) ?? {};
      mode = String(body.mode || "");
      if (mode !== "translate") return error(400, "JSON transcribe requests must use mode=translate.");
      direction = String(body.direction || "");
      if (!["yi-en", "en-yi"].includes(direction)) return error(400, "direction must be yi-en or en-yi.");
      textInput = sanitizePromptText(body.text);
      if (!textInput || textInput.length > SECURITY_LIMITS.MAX_TRANSLATE_CHARS) return error(400, "Invalid text length.");
      privateNote = body.private_note === true || body.private_note === 1;
    } else if (ct.startsWith("multipart/form-data")) {
      const form = await request.formData().catch(() => null);
      if (!form) return error(400, "Invalid multipart upload.");
      mode = String(form.get("mode") || "stt");
      if (!["stt", "speech_en"].includes(mode)) return error(400, "mode must be stt or speech_en.");
      privateNote = ["1", "true"].includes(String(form.get("private_note") || "").toLowerCase());
      durationMs = Math.max(0, Math.min(3600000, Number(form.get("duration_ms") || 0) || 0));
      const file = form.get("file");
      if (!file || typeof file.arrayBuffer !== "function") return error(400, "Missing file field.");
      audioBytes = new Uint8Array(await file.arrayBuffer());
      if (audioBytes.byteLength === 0 || audioBytes.byteLength > AUDIO_LIMIT_BYTES) {
        return error(413, "Audio file must be between 1 byte and 25 MiB.");
      }
      filename = String(file.name || "audio.wav").slice(0, 128);
      // Conservative duration estimate if client didn't pass duration_ms (~16 kB/s compressed/WAV fallback)
      if (!durationMs) durationMs = Math.max(30000, Math.ceil((audioBytes.byteLength / 32000) * 1000));
      durationMs = Math.max(durationMs, Math.min(300000, Math.round(audioBytes.byteLength / 32)));
    } else {
      return error(415, "Unsupported content type.");
    }

    // Per-user daily audio cap (TL0: 15 min/day, TL>=1 or >=3 corrections: 60 min/day)
    if (mode !== "translate") {
      const dayStart = now - (now % 86400);
      const usedRow = await sql(
        "SELECT COALESCE(SUM(duration_ms), 0) AS ms FROM jobs WHERE user_id = ? AND mode != 'translate' AND status != 'failed' AND created_at >= ?",
        user.jtech_user_id,
        dayStart
      ).first();
      const limitMin = effectiveDailyAudioLimitMin(user);
      if ((Number(usedRow?.ms || 0) + durationMs) / 60000 > limitMin) {
        return error(429, `Daily audio limit (${limitMin} min/day) reached.`);
      }
    }

    // Fail closed with ZERO credit charge and ZERO ledger/job mutation when inference backend is not configured
    const hasPod = typeof env.POD_DISPATCH === "function" || (env.POD_INFERENCE_URL && env.POD_API_KEY);
    const hasServerless = typeof env.RUNPOD_DISPATCH === "function" || (env.RUNPOD_ENDPOINT_ID && env.RUNPOD_API_KEY);
    if (!hasPod && !hasServerless) {
      return error(503, "Hosted inference is not ready yet. No credits charged.");
    }

    const holdCredits = estimateJobCredits(mode, { durationMs, textLen: textInput.length });
    const jobId = makeId("job");
    const hold = await recordLedgerMutation(env, sql, makeId, {
      userId: user.jtech_user_id,
      delta: -holdCredits,
      reason: mode === "translate" ? "translate_spend" : mode === "speech_en" ? "speech_en_hold" : "stt_hold",
      refId: jobId,
      nowSec: now,
      requireNonNegative: true,
    });
    if (!hold.ok) return error(402, "Insufficient credits. Earn credits in Contribute.");

    await sql(
      `INSERT INTO jobs(job_id, user_id, mode, direction, status, credits_held, duration_ms, private_note, r2_audio_key, created_at, updated_at)
       VALUES(?,?,?,?, 'queued', ?, ?, ?, NULL, ?, ?)`,
      jobId,
      user.jtech_user_id,
      mode,
      direction,
      holdCredits,
      durationMs,
      privateNote ? 1 : 0,
      now,
      now
    ).run();

    // Primary zero-cold-start fast path: hot always-on GPU Pod (returns 200 completed in ~1-2.5s!)
    const eligibleForPod =
      hasPod &&
      (mode === "translate" ||
        (audioBytes && audioBytes.byteLength <= POD_SYNC_AUDIO_MAX_BYTES && durationMs <= POD_SYNC_AUDIO_MAX_MS));
    if (eligibleForPod) {
      const podRes = await dispatchToPod(env, {
        mode,
        direction,
        text: textInput,
        audioBytes,
        filename,
        job_id: jobId,
      });
      if (podRes && podRes.status === "COMPLETED" && podRes.output) {
        const jobRow = await sql("SELECT * FROM jobs WHERE job_id = ?", jobId).first();
        const done = await finalizeCompletedJob(env, sql, jobRow, user, podRes.output, now, { rawAudioBytes: audioBytes, ctx });
        return Response.json(done, { status: 200, headers });
      }
    }

    // Fallback / large-file path: Runpod Serverless + R2 ephemeral upload
    let r2Key = null;
    if (audioBytes && env.R2_EPHEMERAL && typeof env.R2_EPHEMERAL.put === "function") {
      r2Key = `ephemeral/${jobId}/${filename.replace(/[^A-Za-z0-9._-]/g, "_")}`;
      await env.R2_EPHEMERAL.put(r2Key, audioBytes);
      await sql("UPDATE jobs SET r2_audio_key=?, updated_at=? WHERE job_id=?", r2Key, now, jobId).run();
    }

    let audioUrl;
    if (mode !== "translate" && r2Key && env.EPHEMERAL_FETCH_SECRET) {
      const expStr = String(now + 900);
      const sig = await hmacHex(env.EPHEMERAL_FETCH_SECRET, `${jobId}:${expStr}`);
      audioUrl = `${reqOrigin}${base}internal/ephemeral/${jobId}?exp=${expStr}&sig=${sig}`;
    }

    const dispatchInput =
      mode === "translate"
        ? { mode: "translate", direction, text: textInput }
        : {
            mode,
            r2_key: r2Key,
            ...(audioUrl ? { audio_url: audioUrl } : {}),
            filename,
            audio_bytes_len: audioBytes.byteLength,
          };
    const rp = await dispatchToRunpod(env, { sync: mode === "translate", input: dispatchInput, job_id: jobId });
    const rpFailed =
      !rp ||
      rp.unavailable ||
      rp.status === "FAILED" ||
      rp.status === "CANCELLED" ||
      rp.status === "TIMED_OUT" ||
      (rp.status === "COMPLETED" && rp.output && typeof rp.output.error === "string");
    if (rpFailed) {
      // Immediate full refund on backend unavailability or synchronous worker failure!
      await recordLedgerMutation(env, sql, makeId, {
        userId: user.jtech_user_id,
        delta: holdCredits,
        reason: mode === "speech_en" ? "speech_en_refund" : mode === "translate" ? "translate_refund" : "stt_refund",
        refId: jobId,
        nowSec: now,
      });
      const errMsg = String(rp?.output?.error || rp?.error || "Inference backend unavailable").slice(0, 200);
      await sql("UPDATE jobs SET status='failed', error_msg=?, r2_audio_key=NULL, updated_at=? WHERE job_id=?", errMsg, now, jobId).run();
      if (r2Key && env.R2_EPHEMERAL && typeof env.R2_EPHEMERAL.delete === "function") {
        await env.R2_EPHEMERAL.delete(r2Key).catch(() => {});
      }
      return error(503, "Hosted inference is unavailable right now. Full credits refunded.");
    }

    if (rp.status === "COMPLETED" && rp.output) {
      const jobRow = await sql("SELECT * FROM jobs WHERE job_id = ?", jobId).first();
      const done = await finalizeCompletedJob(env, sql, jobRow, user, rp.output, now, { ctx });
      return Response.json(done, { status: 200, headers });
    }

    const rpId = String(rp.id || jobId);
    await sql("UPDATE jobs SET runpod_job_id=?, status='queued', updated_at=? WHERE job_id=?", rpId, now, jobId).run();
    return Response.json({ status: "queued", job_id: jobId }, { status: 202, headers });
  }

  const mJob = /^GET jobs\/([A-Za-z0-9_-]{1,128})$/.exec(route);
  if (mJob) {
    const jobId = mJob[1];
    const job = await sql("SELECT * FROM jobs WHERE job_id = ? AND user_id = ?", jobId, user.jtech_user_id).first();
    if (!job) return error(404, "Job not found.");
    if (job.status === "completed") {
      const parsed = job.result_json ? JSON.parse(job.result_json) : { text: "" };
      return Response.json({ status: "completed", job_id: job.job_id, ...parsed }, { headers });
    }
    if (job.status === "failed" || job.status === "cancelled") {
      return Response.json({ status: job.status, job_id: job.job_id, error: job.error_msg || "Job failed" }, { headers });
    }
    if (job.status === "settling") {
      return Response.json({ status: "running", job_id: job.job_id }, { headers });
    }
    const rp = await pollRunpodStatus(env, job.runpod_job_id || job.job_id);
    if (!rp) return Response.json({ status: "running", job_id: job.job_id }, { headers });
    const isTerminalCompleted = rp.status === "COMPLETED" && rp.output && typeof rp.output.error !== "string";
    const isTerminalFailed =
      rp.status === "FAILED" ||
      rp.status === "CANCELLED" ||
      rp.status === "TIMED_OUT" ||
      (rp.status === "COMPLETED" && rp.output && typeof rp.output.error === "string");
    if (isTerminalCompleted || isTerminalFailed) {
      const claimed = await sql(
        "UPDATE jobs SET status='settling', updated_at=? WHERE job_id=? AND status IN ('queued','running') RETURNING job_id",
        now,
        job.job_id
      ).first();
      if (!claimed) {
        const latest = await sql("SELECT * FROM jobs WHERE job_id = ? AND user_id = ?", jobId, user.jtech_user_id).first();
        if (latest?.status === "completed") {
          const parsed = latest.result_json ? JSON.parse(latest.result_json) : { text: "" };
          return Response.json({ status: "completed", job_id: latest.job_id, ...parsed }, { headers });
        }
        if (latest?.status === "failed" || latest?.status === "cancelled") {
          return Response.json({ status: latest.status, job_id: latest.job_id, error: latest.error_msg || "Job failed" }, { headers });
        }
        return Response.json({ status: "running", job_id: job.job_id }, { headers });
      }
    }
    if (isTerminalCompleted) {
      const done = await finalizeCompletedJob(env, sql, job, user, rp.output, now, { ctx });
      return Response.json(done, { headers });
    }
    if (isTerminalFailed) {
      const st = rp.status === "CANCELLED" ? "cancelled" : "failed";
      await recordLedgerMutation(env, sql, makeId, {
        userId: job.user_id,
        delta: job.credits_held,
        reason: job.mode === "speech_en" ? "speech_en_refund" : job.mode === "translate" ? "translate_refund" : "stt_refund",
        refId: job.job_id,
        nowSec: now,
      });
      const errMsg = String(rp.output?.error || rp.error || st).slice(0, 200);
      await sql("UPDATE jobs SET status=?, error_msg=?, r2_audio_key=NULL, updated_at=? WHERE job_id=?", st, errMsg, now, job.job_id).run();
      if (job.r2_audio_key && env.R2_EPHEMERAL && typeof env.R2_EPHEMERAL.delete === "function") {
        await env.R2_EPHEMERAL.delete(job.r2_audio_key).catch(() => {});
      }
      return Response.json({ status: st, job_id: job.job_id, error: errMsg }, { headers });
    }
    const mapped = rp.status === "IN_QUEUE" ? "queued" : "running";
    if (mapped !== job.status) await sql("UPDATE jobs SET status=?, updated_at=? WHERE job_id=? AND status IN ('queued','running')", mapped, now, job.job_id).run();
    return Response.json({ status: mapped, job_id: job.job_id }, { headers });
  }

  // 7. Contribute Flow (30s Corrections + 250 MiB ZIP Uploads)
  if (route === "GET contribute/next") {
    if (user.earning_frozen === 1) return error(403, "Credit earning is temporarily paused for review.");
    const clip = await sql(
      `SELECT clip_id, draft_text AS text, duration_ms
         FROM contribute_clips c
        WHERE c.status = 'open'
          AND (c.source_user_id IS NULL OR c.source_user_id != ?)
          AND NOT EXISTS (SELECT 1 FROM contribute_corrections k WHERE k.clip_id = c.clip_id AND k.user_id = ?)
        ORDER BY c.is_canary DESC, c.created_at ASC LIMIT 1`,
      user.jtech_user_id,
      user.jtech_user_id
    ).first();
    if (!clip) return error(404, "No clips awaiting review right now.");
    return Response.json({ clip_id: clip.clip_id, text: clip.text, duration_ms: clip.duration_ms }, { headers });
  }

  const mClipAudio = /^GET contribute\/clips\/([A-Za-z0-9_-]{1,128})\/audio$/.exec(route);
  if (mClipAudio) {
    const clip = await sql(
      "SELECT r2_audio_key FROM contribute_clips WHERE clip_id = ? AND status = 'open' AND (source_user_id IS NULL OR source_user_id != ?)",
      mClipAudio[1],
      user.jtech_user_id
    ).first();
    if (!clip) return error(404, "Clip not found.");
    if (env.R2_CONTRIBUTE && typeof env.R2_CONTRIBUTE.get === "function") {
      const obj = await env.R2_CONTRIBUTE.get(clip.r2_audio_key);
      if (!obj) return error(404, "Clip audio unavailable.");
      return new Response(obj.body, { status: 200, headers: { ...headers, "Content-Type": "audio/wav" } });
    }
    return error(503, "Clip audio storage not configured.");
  }

  if (route === "POST contribute/correct") {
    if (user.earning_frozen === 1) return error(403, "Credit earning is paused.");
    const dayCorr = await sql(
      "SELECT COUNT(*) AS n FROM contribute_corrections WHERE user_id = ? AND created_at >= ?",
      user.jtech_user_id,
      now - 86400
    ).first();
    if (Number(dayCorr?.n || 0) >= SECURITY_LIMITS.CORRECTIONS_PER_USER_DAY) {
      return error(429, "Daily correction review limit reached. Come back tomorrow.");
    }
    if (ipHash !== null) {
      const lastCorr = await sql(
        "SELECT created_at FROM contribute_corrections WHERE user_id = ? ORDER BY created_at DESC LIMIT 1",
        user.jtech_user_id
      ).first();
      if (lastCorr && now - Number(lastCorr.created_at || 0) < SECURITY_LIMITS.CORRECTION_COOLDOWN_SEC) {
        return error(429, "Please slow down between reviews.");
      }
    }
    const body = (await request.json().catch(() => null)) ?? {};
    const clipId = String(body.clip_id || "");
    const text = String(body.text || "").trim();
    const rawDwell = Number(body.dwell_ms);
    const dwellMs = Number.isFinite(rawDwell) && rawDwell > 0 ? Math.floor(rawDwell) : 0;
    if (body.dwell_ms !== undefined && Number(body.dwell_ms) > 0 && dwellMs < SECURITY_LIMITS.CORRECTION_MIN_DWELL_MS) {
      return error(400, "Please listen before submitting.");
    }
    if (!SAFE_ID_RE.test(clipId) || !text || text.length > 4000) return error(400, "Invalid correction.");
    const clip = await sql("SELECT * FROM contribute_clips WHERE clip_id = ? AND status = 'open'", clipId).first();
    if (!clip) return error(404, "Clip not found or already closed.");
    if (clip.source_user_id === user.jtech_user_id) return error(403, "Cannot review your own clip.");
    const dup = await sql("SELECT id FROM contribute_corrections WHERE clip_id=? AND user_id=?", clipId, user.jtech_user_id).first();
    if (dup) return error(409, "Already submitted for this clip.");

    const corrId = makeId("cor");
    let corrStatus = "pending";
    if (clip.is_canary === 1 && clip.canary_gold_text) {
      const pass = normalizeConsensus(text) === normalizeConsensus(clip.canary_gold_text);
      const passInt = pass ? 1 : 0;
      const updatedUser = await sql(
        `UPDATE users
            SET canary_seen = canary_seen + 1,
                canary_passed = canary_passed + ?,
                earning_frozen = CASE
                  WHEN (canary_seen + 1) >= 4 AND ((canary_passed + ?) * 1.0 / (canary_seen + 1)) < 0.7 THEN 1
                  ELSE earning_frozen
                END
          WHERE jtech_user_id = ?
          RETURNING canary_seen, canary_passed, earning_frozen`,
        passInt,
        passInt,
        user.jtech_user_id
      ).first();
      const seen = Number(updatedUser?.canary_seen ?? (user.canary_seen || 0) + 1);
      const passed = Number(updatedUser?.canary_passed ?? (user.canary_passed || 0) + passInt);
      const freeze = Number(updatedUser?.earning_frozen ?? user.earning_frozen);
      if (freeze === 1 && user.earning_frozen !== 1) {
        enqueueAdminWebhook(ctx, env, sql, "user.canary_frozen", {
          user_id: user.jtech_user_id,
          jtech_username: user.jtech_username,
          canary_seen: seen,
          canary_passed: passed,
        }, now);
      }
      if (pass) {
        corrStatus = "accepted";
        await sql(
          "INSERT INTO contribute_corrections(id, clip_id, user_id, corrected_text, dwell_ms, ip_hash, status, credits_awarded, created_at) VALUES(?,?,?,?,?,?,?,?,?)",
          corrId,
          clipId,
          user.jtech_user_id,
          text,
          dwellMs,
          ipHash,
          corrStatus,
          CREDIT_RATES.CORRECTION_REWARD,
          now
        ).run();
        await sql("UPDATE users SET accepted_corrections = accepted_corrections + 1 WHERE jtech_user_id=?", user.jtech_user_id).run();
        await recordLedgerMutation(env, sql, makeId, {
          userId: user.jtech_user_id,
          delta: CREDIT_RATES.CORRECTION_REWARD,
          reason: "correction_reward",
          refId: corrId,
          nowSec: now,
        });
        return Response.json({ status: "pending" }, { headers }); // uniform response prevents canary side-channel
      }
      corrStatus = "rejected";
      await sql(
        "INSERT INTO contribute_corrections(id, clip_id, user_id, corrected_text, dwell_ms, ip_hash, status, credits_awarded, created_at) VALUES(?,?,?,?,?,?,?,0,?)",
        corrId,
        clipId,
        user.jtech_user_id,
        text,
        dwellMs,
        ipHash,
        corrStatus,
        now
      ).run();
      return Response.json({ status: "pending" }, { headers }); // never tip off farmers about canary checks!
    }

    await sql(
      "INSERT INTO contribute_corrections(id, clip_id, user_id, corrected_text, dwell_ms, ip_hash, status, credits_awarded, created_at) VALUES(?,?,?,?,?,?,'pending',0,?)",
      corrId,
      clipId,
      user.jtech_user_id,
      text,
      dwellMs,
      ipHash,
      now
    ).run();

    // Check 2-of-3 consensus agreement for normal / bench_pool clips
    const allSubs = (
      await sql("SELECT id, user_id, ip_hash, corrected_text FROM contribute_corrections WHERE clip_id=? AND status='pending'", clipId).all()
    ).results || [];
    const counts = new Map();
    for (const s of allSubs) {
      const k = normalizeConsensus(s.corrected_text);
      counts.set(k, [...(counts.get(k) || []), s]);
    }
    const minAgree = clip.pool === "bench_pool" ? 3 : 2;
    for (const [, group] of counts.entries()) {
      const distinctReviewers = new Set(group.map(s => s.ip_hash || "u:" + s.user_id)).size;
      if (distinctReviewers >= minAgree) {
        const winningText = group[0].corrected_text;
        const claimed = await sql(
          "UPDATE contribute_clips SET status='consensus', consensus_text=? WHERE clip_id=? AND status='open' RETURNING clip_id",
          winningText,
          clipId
        ).first();
        if (!claimed) break;
        for (const winner of group) {
          await sql(
            "UPDATE contribute_corrections SET status='accepted', credits_awarded=? WHERE id=?",
            CREDIT_RATES.CORRECTION_REWARD,
            winner.id
          ).run();
          await sql("UPDATE users SET accepted_corrections = accepted_corrections + 1 WHERE jtech_user_id=?", winner.user_id).run();
          await recordLedgerMutation(env, sql, makeId, {
            userId: winner.user_id,
            delta: CREDIT_RATES.CORRECTION_REWARD,
            reason: "correction_reward",
            refId: winner.id,
            nowSec: now,
          });
        }
        enqueueAdminWebhook(ctx, env, sql, "clip.consensus", {
          clip_id: clipId,
          agreed_count: group.length,
          pool: clip.pool,
          review_path: `/api/v1/admin/clips/${clipId}`,
        }, now);
        break;
      }
    }

    // Per client contract: return string `status: "pending"` (pending is not an immediate reward claim)
    return Response.json({ status: "pending" }, { headers });
  }

  if (route === "POST contribute/upload-url") {
    if (user.earning_frozen === 1) return error(403, "Credit earning is paused.");
    const uploadMinTl = Number(await getSystemSetting(sql, "upload_min_tl", "0"));
    if (Number.isFinite(uploadMinTl) && (user.trust_level || 0) < uploadMinTl) {
      return error(403, `JTech Forums trust level ${uploadMinTl}+ is required to upload archives.`);
    }
    const body = (await request.json().catch(() => null)) ?? {};
    const filename = String(body.filename || "").trim();
    const bytes = Number(body.bytes);
    const userNote = sanitizeUserNote(body.user_note, 1000);
    if (!filename || !filename.toLowerCase().endsWith(".zip") || filename.length > 180) {
      return error(400, "Filename must be a .zip archive.");
    }
    if (!Number.isInteger(bytes) || bytes < 4 || bytes > ZIP_LIMIT_BYTES) {
      return error(413, "ZIP archive must be between 4 bytes and 250 MiB.");
    }
    const pendingRow = await sql(
      "SELECT COUNT(*) AS n FROM zip_submissions WHERE user_id = ? AND kind = 'zip' AND status IN ('uploading','review')",
      user.jtech_user_id
    ).first();
    if (Number(pendingRow?.n || 0) >= SECURITY_LIMITS.UPLOADS_MAX_PENDING) {
      return error(429, "Too many pending uploads awaiting review.");
    }
    const monthUploads = await sql(
      "SELECT COUNT(*) AS n, COALESCE(SUM(bytes), 0) AS total_bytes FROM zip_submissions WHERE user_id = ? AND kind = 'zip' AND created_at >= ?",
      user.jtech_user_id,
      now - 30 * 86400
    ).first();
    if (Number(monthUploads?.n || 0) >= SECURITY_LIMITS.UPLOADS_PER_USER_30D) {
      return error(429, "Monthly ZIP upload limit reached.");
    }
    if (Number(monthUploads?.total_bytes || 0) + bytes > SECURITY_LIMITS.UPLOADS_MAX_BYTES_30D) {
      return error(429, "Monthly ZIP upload bandwidth limit (500 MiB) reached.");
    }
    const submissionId = makeId("sub");
    const safeName = filename.replace(/[^A-Za-z0-9._-]/g, "_");
    const r2Key = `quarantine/${user.jtech_user_id}/${submissionId}/${safeName}`;
    let uploadUrl = await createPresignedR2PutUrl(env, {
      objectKey: r2Key,
      contentType: "application/zip",
      contentLength: bytes,
      expiresInSec: 1200,
      nowSec: now,
    });
    if (!uploadUrl && env.R2_QUARANTINE && typeof env.R2_QUARANTINE.put === "function" && env.EPHEMERAL_FETCH_SECRET) {
      const expStr = String(now + 1200);
      const lenStr = String(bytes);
      const sig = await hmacHex(env.EPHEMERAL_FETCH_SECRET, `zip:${submissionId}:${expStr}:${lenStr}`);
      uploadUrl = `${reqOrigin}${base}contribute/upload/${submissionId}?exp=${expStr}&len=${lenStr}&sig=${sig}`;
    }
    if (!uploadUrl) return error(503, "ZIP upload storage not configured yet.");
    await sql(
      `INSERT INTO zip_submissions(submission_id, user_id, kind, filename, bytes, user_note, r2_key, status, created_at, updated_at)
       VALUES(?,?, 'zip', ?,?,?,?,?, ?, ?)`,
      submissionId,
      user.jtech_user_id,
      safeName,
      bytes,
      userNote,
      r2Key,
      "uploading",
      now,
      now
    ).run();
    return Response.json({ submission_id: submissionId, upload_url: uploadUrl }, { headers });
  }

  if (route === "POST contribute/finalize") {
    const body = (await request.json().catch(() => null)) ?? {};
    const submissionId = String(body.submission_id || "");
    if (!SAFE_ID_RE.test(submissionId)) return error(400, "Invalid submission_id.");
    const sub = await sql(
      "SELECT submission_id, filename, bytes, user_note, r2_key, content_sha256, duplicate_of, status FROM zip_submissions WHERE submission_id = ? AND user_id = ?",
      submissionId,
      user.jtech_user_id
    ).first();
    if (!sub) return error(404, "Submission not found.");
    let duplicateOf = sub.duplicate_of || null;
    if (sub.status === "uploading") {
      const usingPresignedS3 = Boolean(env.R2_ACCOUNT_ID && env.R2_ACCESS_KEY_ID && env.R2_SECRET_ACCESS_KEY && env.R2_QUARANTINE_BUCKET);
      if (
        env.R2_QUARANTINE &&
        typeof env.R2_QUARANTINE.head === "function" &&
        env.ALLOW_TEST_UPLOAD_STUB !== "1" &&
        !usingPresignedS3
      ) {
        const objHead = sub.r2_key ? await env.R2_QUARANTINE.head(sub.r2_key).catch(() => null) : null;
        if (!objHead) {
          return error(400, "Uploaded archive not found in quarantine storage.");
        }
      }
      if (sub.content_sha256) {
        const dup = await findDuplicateHash(sql, sub.content_sha256);
        if (dup && dup.source_ref !== sub.submission_id) {
          duplicateOf = dup.source_ref;
        }
      }
      await sql(
        "UPDATE zip_submissions SET status='review', duplicate_of=?, updated_at=? WHERE submission_id=?",
        duplicateOf,
        now,
        submissionId
      ).run();
      enqueueAdminWebhook(ctx, env, sql, "upload.finalized", {
        submission_id: submissionId,
        user_id: user.jtech_user_id,
        jtech_username: user.jtech_username,
        trust_level: user.trust_level || 0,
        filename: sub.filename,
        bytes: sub.bytes,
        user_note: sub.user_note || "",
        ...(duplicateOf ? { duplicate_of: duplicateOf } : {}),
        review_path: `/api/v1/admin/uploads/${submissionId}`,
        download_path: `/api/v1/admin/uploads/${submissionId}/download`,
      }, now);
    }
    return Response.json(
      {
        status: "review",
        submission_id: submissionId,
        ...(duplicateOf ? { duplicate_of: duplicateOf } : {}),
      },
      { headers }
    );
  }

  if (route === "POST contribute/link") {
    if (user.earning_frozen === 1) return error(403, "Credit earning is paused.");
    const uploadMinTl = Number(await getSystemSetting(sql, "upload_min_tl", "0"));
    if (Number.isFinite(uploadMinTl) && (user.trust_level || 0) < uploadMinTl) {
      return error(403, `JTech Forums trust level ${uploadMinTl}+ is required to submit media links.`);
    }
    const dayLinks = await sql(
      "SELECT COUNT(*) AS n FROM zip_submissions WHERE user_id = ? AND kind = 'link' AND created_at >= ?",
      user.jtech_user_id,
      now - 86400
    ).first();
    if (Number(dayLinks?.n || 0) >= SECURITY_LIMITS.LINKS_PER_USER_DAY) {
      return error(429, "Daily link submission limit reached.");
    }
    const pendingLinks = await sql(
      "SELECT COUNT(*) AS n FROM zip_submissions WHERE user_id = ? AND kind = 'link' AND status = 'review'",
      user.jtech_user_id
    ).first();
    if (Number(pendingLinks?.n || 0) >= 5) {
      return error(429, "Too many pending links awaiting review.");
    }
    const body = (await request.json().catch(() => null)) ?? {};
    const normUrl = normalizeMediaUrl(body.url);
    if (!normUrl) {
      return error(400, "Invalid or unsupported media URL. Provide a public https:// link.");
    }
    const urlSha = await sha256Hex("url:" + normUrl);
    if (await findDuplicateHash(sql, urlSha)) {
      return error(409, "This link has already been submitted.");
    }
    const parsedUrl = new URL(normUrl);
    const pathParts = parsedUrl.pathname.split("/").filter(Boolean);
    const basePart = pathParts.length ? pathParts[pathParts.length - 1] : "";
    const defaultTitle = basePart ? `${parsedUrl.hostname}/${basePart}` : parsedUrl.hostname;
    const rawTitle = typeof body.title === "string" && body.title.trim() ? body.title : defaultTitle;
    const title = sanitizeUserNote(rawTitle, 120) || parsedUrl.hostname.slice(0, 120);
    const userNote = sanitizeUserNote(body.user_note, 1000);
    const submissionId = makeId("lnk");
    await sql(
      `INSERT INTO zip_submissions(submission_id, user_id, kind, filename, source_url, bytes, user_note, r2_key, content_sha256, status, scan_status, created_at, updated_at)
       VALUES(?,?, 'link', ?,?, 0, ?, '', ?, 'review', 'not_applicable', ?, ?)`,
      submissionId,
      user.jtech_user_id,
      title,
      normUrl,
      userNote,
      urlSha,
      now,
      now
    ).run();
    enqueueAdminWebhook(ctx, env, sql, "upload.link_submitted", {
      submission_id: submissionId,
      user_id: user.jtech_user_id,
      jtech_username: user.jtech_username,
      trust_level: user.trust_level || 0,
      title,
      source_url: normUrl,
      user_note: userNote,
      review_path: `/api/v1/admin/uploads/${submissionId}`,
    }, now);
    return Response.json(
      {
        status: "review",
        kind: "link",
        submission_id: submissionId,
        normalized_url: normUrl,
      },
      { headers }
    );
  }

  if (route === "GET contribute/submissions") {
    const rows = (
      await sql(
        `SELECT submission_id, kind, filename, source_url, bytes, status, scan_status,
                credits_awarded, admin_note, duplicate_of, created_at, updated_at
           FROM zip_submissions
          WHERE user_id = ?
          ORDER BY created_at DESC
          LIMIT 50`,
        user.jtech_user_id
      ).all()
    ).results || [];
    return Response.json({ submissions: rows }, { headers });
  }

  // 8. Opt-In Telemetry (Strictly Separate Default-OFF Toggles + Zero-Leak Diagnostics Guard!)
  if (route === "POST telemetry/diagnostics") {
    if (user.consent_diagnostics !== 1) return error(403, "Diagnostics consent is off.");
    const body = (await request.json().catch(() => null)) ?? {};
    if (typeof body !== "object" || Array.isArray(body) || hasForbiddenDiagField(body)) {
      return error(400, "Diagnostics payload must not contain paths, audio, transcripts, or secrets.");
    }
    await sql(
      "INSERT INTO telemetry_events(id, user_id, kind, payload_json, created_at) VALUES(?,?, 'diagnostics', ?, ?)",
      makeId("tel"),
      user.jtech_user_id,
      JSON.stringify(body).slice(0, 4096),
      now
    ).run();
    return new Response(null, { status: 204, headers });
  }

  if (route === "POST telemetry/sample") {
    const body = (await request.json().catch(() => null)) ?? {};
    if (body.private_note === true || body.private_note === 1) {
      return error(403, "Private Note blocks telemetry and model sharing.");
    }
    if (user.consent_model_sharing !== 1) return error(403, "Model improvement sharing consent is off.");
    const jobId = String(body.job_id || "");
    if (jobId && !SAFE_ID_RE.test(jobId)) return error(400, "Invalid job_id.");
    if (jobId) {
      const j = await sql("SELECT private_note FROM jobs WHERE job_id=? AND user_id=?", jobId, user.jtech_user_id).first();
      if (j && j.private_note === 1) return error(403, "Derived samples from Private Note jobs are blocked.");
    }
    await sql(
      "INSERT INTO telemetry_events(id, user_id, kind, payload_json, created_at) VALUES(?,?, 'sample', ?, ?)",
      makeId("tel"),
      user.jtech_user_id,
      JSON.stringify({ job_id: jobId || null, note: String(body.note || "").slice(0, 200) }),
      now
    ).run();
    return new Response(null, { status: 204, headers });
  }

  // 9. Admin Routes (Double-Gated: CF Access + ADMIN_JTECH_USER_IDS)
  if (route.includes(" admin/")) {
    return await handleAdminRoutes({ request, route, url, env, sql, user, now, headers, error, makeId, hash, ctx });
  }

  return error(404, "Not found");
}

export default {
  async fetch(request, env, ctx) {
    try {
      return await broker(request, env, ctx);
    } catch {
      return error(503, "Service unavailable. Try again later.");
    }
  },
};
