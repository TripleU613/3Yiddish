// Anti-abuse rate limiting, hashed-IP helpers, prompt-injection sanitization,
// URL/SHA-256 media deduplication, and optional JTech Forums PM notifications.
// Zero external dependencies; never stores raw user IP addresses in D1.

const encoder = new TextEncoder();

export const SECURITY_LIMITS = {
  AUTH_START_PER_IP_MIN: 30,
  AUTH_EXCHANGE_PER_IP_MIN: 20,
  ADMIN_FAIL_PER_IP_15M: 10,
  RANKINGS_PER_IP_MIN: 60,
  LIVE_CHUNK_PER_USER_MIN: 30,
  STARTER_GRANTS_PER_IP_30D: 3,
  CORRECTIONS_PER_USER_DAY: 100,
  CORRECTION_COOLDOWN_SEC: 2,
  CORRECTION_MIN_DWELL_MS: 800,
  UPLOADS_MAX_PENDING: 2,
  UPLOADS_PER_USER_30D: 5,
  UPLOADS_MAX_BYTES_30D: 500 * 1024 * 1024, // 500 MiB / 30d per user
  LINKS_PER_USER_DAY: 10,
  MAX_TRANSLATE_CHARS: 4096,
};

const hex = buf => Array.from(new Uint8Array(buf), b => b.toString(16).padStart(2, "0")).join("");

export async function sha256Hex(data) {
  const bytes =
    data instanceof Uint8Array
      ? data
      : data instanceof ArrayBuffer
        ? new Uint8Array(data)
        : encoder.encode(String(data ?? ""));
  return hex(await crypto.subtle.digest("SHA-256", bytes));
}

// Returns truncated salted SHA-256 of Cloudflare's unspoofable cf-connecting-ip,
// or null when absent (e.g., loopback/unit tests that omit the header).
export async function getClientIpHash(request, env) {
  const raw = (request.headers.get("cf-connecting-ip") || "").trim();
  if (!raw || raw.length > 64) return null;
  const salt = env.WATERMARK_SECRET || env.EPHEMERAL_FETCH_SECRET || "3y-ip-v1";
  const digest = await sha256Hex(`ip:${salt}:${raw}`);
  return digest.slice(0, 32);
}

// Atomic D1 fixed-window rate limiter. Returns { ok, count, remaining, reset_at }.
export async function checkRateLimit(sql, key, limit, windowSec, nowSec) {
  if (!key || limit <= 0) return { ok: true, count: 0, remaining: limit, reset_at: nowSec + windowSec };
  const resetAt = nowSec + windowSec;
  const row = await sql(
    `INSERT INTO rate_limits(key, count, reset_at) VALUES(?, 1, ?)
       ON CONFLICT(key) DO UPDATE SET
         count = CASE WHEN rate_limits.reset_at <= ? THEN 1 ELSE rate_limits.count + 1 END,
         reset_at = CASE WHEN rate_limits.reset_at <= ? THEN ? ELSE rate_limits.reset_at END
       RETURNING count, reset_at`,
    key,
    resetAt,
    nowSec,
    nowSec,
    resetAt
  ).first();
  const count = Number(row?.count || 1);
  const actualReset = Number(row?.reset_at || resetAt);
  return {
    ok: count <= limit,
    count,
    remaining: Math.max(0, limit - count),
    reset_at: actualReset,
  };
}

// Strips Llama-3 / chat-template special tokens (<|...|>) and ASCII control chars
// (preserving \n and \t) so translate payloads cannot inject prompt control tokens.
export function sanitizePromptText(raw) {
  return String(raw ?? "")
    .replace(/<\|[^|<>]{0,64}\|>/g, " ")
    .replace(/[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F]/g, "")
    .trim();
}

// Sanitizes free-form user notes stored for admin/agent review (prevents control-char tricks).
export function sanitizeUserNote(raw, maxLen = 1000) {
  return String(raw ?? "")
    .replace(/[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F]/g, "")
    .replace(/```/g, "'''")
    .trim()
    .slice(0, maxLen);
}

const TRACKING_PARAMS = new Set([
  "fbclid", "gclid", "mc_cid", "mc_eid", "ref", "ref_src", "si", "feature", "pp", "usp", "dl",
]);

// Validates & canonicalizes a user-submitted public https:// media link for deduplication.
// Never fetches the URL (zero SSRF). Blocks private/loopback hostnames and embedded creds.
export function normalizeMediaUrl(raw) {
  if (!raw || typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (trimmed.length < 10 || trimmed.length > 2000) return null;
  let u;
  try {
    u = new URL(trimmed);
  } catch {
    return null;
  }
  if (u.protocol !== "https:") return null;
  if (u.username || u.password) return null;
  const host = u.hostname.toLowerCase();
  if (
    !host ||
    !host.includes(".") ||
    host === "localhost" ||
    host.endsWith(".local") ||
    host.endsWith(".internal") ||
    /^(127\.|10\.|192\.168\.|169\.254\.|0\.|172\.(1[6-9]|2\d|3[01])\.|\[?::1\]?|\[?fc|\[?fd|\[?fe80)/i.test(host)
  ) {
    return null;
  }
  u.hostname = host;
  // Preserve fragment on Mega links where # holds the decryption key.
  if (host !== "mega.nz" && !host.endsWith(".mega.nz") && host !== "mega.co.nz") {
    u.hash = "";
  }
  if (u.port === "443") u.port = "";

  // Canonicalize YouTube watch / youtu.be / shorts URLs to identical watch?v=<id>
  if ((host === "youtu.be" || host === "www.youtu.be") && u.pathname.length > 1) {
    const vid = u.pathname.slice(1).split("/")[0];
    if (/^[A-Za-z0-9_-]{6,20}$/.test(vid)) {
      return `https://www.youtube.com/watch?v=${vid}`;
    }
  }
  if (host.endsWith("youtube.com")) {
    const v = u.searchParams.get("v");
    if (v && /^[A-Za-z0-9_-]{6,20}$/.test(v)) {
      return `https://www.youtube.com/watch?v=${v}`;
    }
    const mShort = /^\/shorts\/([A-Za-z0-9_-]{6,20})/.exec(u.pathname);
    if (mShort) return `https://www.youtube.com/watch?v=${mShort[1]}`;
  }

  // Strip common tracking params and sort remaining query params deterministically
  const kept = [];
  for (const [k, v] of u.searchParams.entries()) {
    const lk = k.toLowerCase();
    if (lk.startsWith("utm_") || TRACKING_PARAMS.has(lk)) continue;
    kept.push([k, v]);
  }
  kept.sort((a, b) => a[0].localeCompare(b[0]) || a[1].localeCompare(b[1]));
  u.search = kept.length ? "?" + new URLSearchParams(kept).toString() : "";
  if (u.pathname.length > 1 && u.pathname.endsWith("/")) {
    u.pathname = u.pathname.replace(/\/+$/, "");
  }
  return u.toString();
}

export async function findDuplicateHash(sql, sha256) {
  if (!sha256 || !/^[a-f0-9]{64}$/i.test(sha256)) return null;
  const lower = sha256.toLowerCase();
  const known = await sql("SELECT source_type, source_ref, created_at FROM known_media_hashes WHERE sha256 = ?", lower).first();
  if (known) return { table: "known_media_hashes", ...known };
  const zip = await sql(
    "SELECT submission_id, status, user_id, created_at FROM zip_submissions WHERE content_sha256 = ? AND status IN ('review','approved') LIMIT 1",
    lower
  ).first();
  if (zip) return { table: "zip_submissions", source_type: "submission", source_ref: zip.submission_id, ...zip };
  const clip = await sql(
    "SELECT clip_id, status, created_at FROM contribute_clips WHERE audio_sha256 = ? LIMIT 1",
    lower
  ).first();
  if (clip) return { table: "contribute_clips", source_type: "clip", source_ref: clip.clip_id, ...clip };
  return null;
}

export async function registerMediaHash(sql, sha256, sourceType, sourceRef, nowSec) {
  if (!sha256 || !/^[a-f0-9]{64}$/i.test(sha256)) return;
  await sql(
    "INSERT OR IGNORE INTO known_media_hashes(sha256, source_type, source_ref, created_at) VALUES(?,?,?,?)",
    sha256.toLowerCase(),
    sourceType,
    String(sourceRef),
    nowSec
  ).run();
}

// Optional Discourse Private Message sender for JTech Forums.
// Strictly no-ops unless JTECH_API_KEY and JTECH_API_USERNAME Worker Secrets are configured.
export async function sendJtechPm(env, { username, title, raw }) {
  const apiKey = env.JTECH_API_KEY || "";
  const apiUser = env.JTECH_API_USERNAME || "";
  if (!username) return { sent: false, reason: "missing_username" };
  if (typeof env.JTECH_PM_DISPATCH === "function") {
    const res = await env.JTECH_PM_DISPATCH({ username, title, raw });
    return { sent: true, status: Number(res?.status || 200), topic_id: res?.topic_id || null };
  }
  if (!apiKey || !apiUser) return { sent: false, reason: "not_configured" };
  try {
    const resp = await fetch("https://jtechforums.org/posts.json", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "Api-Key": apiKey,
        "Api-Username": apiUser,
        "User-Agent": "3Yiddish-Broker/1.0",
      },
      body: JSON.stringify({
        archetype: "private_message",
        target_recipients: String(username).replace(/^@/, "").trim(),
        title: String(title || "3Yiddish Update").slice(0, 200),
        raw: String(raw || "").slice(0, 4000),
      }),
      signal: AbortSignal.timeout(8000),
    });
    if (!resp.ok) {
      console.error("[jtech-pm] failed", resp.status);
      return { sent: false, status: resp.status };
    }
    const data = await resp.json().catch(() => ({}));
    return { sent: true, status: resp.status, topic_id: data.topic_id || null };
  } catch (err) {
    console.error("[jtech-pm] error", String(err?.message || "fetch_failed").slice(0, 80));
    return { sent: false, status: 0, error: "network_error" };
  }
}
