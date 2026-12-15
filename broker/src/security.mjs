// Anti-abuse rate limiting, salted IP hashing, constant-time secret comparison,
// bounded JSON body reading, strict public HTTPS URL validation (SSRF guard),
// prompt-injection sanitization, URL/SHA-256 media deduplication, self-hosted
// user notifications, and optional JTech Forums PM mirroring.
// Zero external dependencies; never stores raw user IP addresses in D1.

const encoder = new TextEncoder();

export const SECURITY_LIMITS = {
  AUTH_START_PER_IP_MIN: 30,
  AUTH_EXCHANGE_PER_IP_MIN: 20,
  ADMIN_FAIL_PER_IP_15M: 10,
  RANKINGS_PER_IP_MIN: 60,
  LIVE_CHUNK_PER_USER_MIN: 30,
  TRANSCRIBE_PER_USER_MIN: 30,
  TELEMETRY_PER_USER_MIN: 30,
  STARTER_GRANTS_PER_IP_30D: 3,
  CORRECTIONS_PER_USER_DAY: 100,
  CORRECTION_COOLDOWN_SEC: 2,
  CORRECTION_MIN_DWELL_MS: 800,
  UPLOADS_MAX_PENDING: 2,
  UPLOADS_PER_USER_30D: 5,
  UPLOADS_MAX_BYTES_30D: 500 * 1024 * 1024,
  LINKS_PER_USER_DAY: 10,
  LINKS_MAX_PENDING: 5,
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

export async function constantTimeEqual(provided, expected, minExpectedLen = 1) {
  if (typeof provided !== "string" || typeof expected !== "string") return false;
  if (!provided || expected.length < minExpectedLen) return false;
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

export async function hashIpRaw(rawIp, env) {
  const salt = env?.WATERMARK_SECRET || env?.JTECH_SSO_SECRET || env?.EPHEMERAL_FETCH_SECRET || "3y-ip-v1";
  const digest = await sha256Hex(`ip:${salt}:${String(rawIp).trim()}`);
  return digest.slice(0, 32);
}

// Returns truncated salted SHA-256 of Cloudflare's unspoofable cf-connecting-ip,
// or null when absent (e.g., loopback/unit tests that omit the header).
export async function getClientIpHash(request, env) {
  const raw = (request.headers.get("cf-connecting-ip") || "").trim();
  if (!raw || raw.length > 64) return null;
  return await hashIpRaw(raw, env);
}

// Reads and parses a JSON request body with a hard byte cap (handles chunked bodies
// without Content-Length). Returns { ok, value, status, error }.
export async function readJsonLimited(request, maxBytes = 65536, { requireObject = true } = {}) {
  const clHdr = request.headers.get("content-length");
  if (clHdr !== null && clHdr !== "") {
    const cl = Number(clHdr);
    if (!Number.isFinite(cl) || cl < 0 || cl > maxBytes) {
      return { ok: false, status: 413, error: "Request body too large." };
    }
  }
  let text = "";
  if (request.body && typeof request.body.getReader === "function") {
    const reader = request.body.getReader();
    const chunks = [];
    let total = 0;
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        total += value.byteLength;
        if (total > maxBytes) {
          await reader.cancel().catch(() => {});
          return { ok: false, status: 413, error: "Request body too large." };
        }
        chunks.push(value);
      }
    } catch {
      return { ok: false, status: 400, error: "Invalid request body." };
    }
    const merged = new Uint8Array(total);
    let off = 0;
    for (const c of chunks) {
      merged.set(c, off);
      off += c.byteLength;
    }
    text = new TextDecoder().decode(merged);
  } else {
    try {
      text = await request.text();
    } catch {
      return { ok: false, status: 400, error: "Invalid request body." };
    }
    if (encoder.encode(text).byteLength > maxBytes) {
      return { ok: false, status: 413, error: "Request body too large." };
    }
  }
  if (!text.trim()) {
    return { ok: true, value: {} };
  }
  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch {
    return { ok: false, status: 400, error: "Invalid JSON body." };
  }
  if (requireObject && (!parsed || typeof parsed !== "object" || Array.isArray(parsed))) {
    return { ok: false, status: 400, error: "JSON object expected." };
  }
  return { ok: true, value: parsed };
}

// Read-only check used before verifying sensitive credentials (e.g. Admin API keys).
export async function isRateLimited(sql, key, limit, nowSec) {
  if (!key || limit <= 0) return { limited: false, count: 0, reset_at: nowSec };
  const row = await sql("SELECT count, reset_at FROM rate_limits WHERE key = ?", key).first();
  if (!row || Number(row.reset_at) <= nowSec) return { limited: false, count: 0, reset_at: nowSec };
  const count = Number(row.count || 0);
  return { limited: count >= limit, count, reset_at: Number(row.reset_at) };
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

export function sanitizeSingleLine(raw, maxLen = 64) {
  return String(raw ?? "")
    .replace(/[\u0000-\u001F\u007F]/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, maxLen);
}

export function maskUrlHost(rawUrl) {
  if (!rawUrl) return null;
  try {
    const u = new URL(String(rawUrl).trim());
    return `${u.protocol}//${u.host}/...`;
  } catch {
    return null;
  }
}

export function isBlockedHostname(hostname) {
  const host = String(hostname || "").toLowerCase().replace(/^\[|\]$/g, "");
  if (!host || host === "localhost" || host.endsWith(".localhost") || host.endsWith(".local") || host.endsWith(".internal") || host.endsWith(".arpa")) {
    return true;
  }
  // IPv6 checks (including IPv4-mapped ::ffff:, loopback ::1, unspecified ::, ULA fc/fd, link-local fe80-febf, multicast ff)
  if (host.includes(":")) {
    if (
      host === "::" ||
      host === "::1" ||
      /^0*:0*:0*:0*:0*:0*:0*:0*1?$/.test(host) ||
      host.includes("::ffff:") ||
      /^(fc|fd|fe[89ab]|ff)/i.test(host)
    ) {
      return true;
    }
    return false;
  }
  if (!host.includes(".")) return true;
  // IPv4 literal checks (URL parser already normalizes hex/octal/integer IPv4 to dotted quad)
  const v4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host);
  if (v4) {
    const [a, b] = [Number(v4[1]), Number(v4[2])];
    if (a === 0 || a === 10 || a === 127 || a >= 224) return true;
    if (a === 169 && b === 254) return true;
    if (a === 172 && b >= 16 && b <= 31) return true;
    if (a === 192 && b === 168) return true;
    if (a === 100 && b >= 64 && b <= 127) return true; // CGNAT
    if (a === 198 && (b === 18 || b === 19)) return true; // benchmark
  }
  return false;
}

// Strict SSRF-safe public https:// URL guard used for webhooks, Pod overrides, and media links.
export function isPublicHttpsUrl(raw, maxLen = 2000) {
  if (!raw || typeof raw !== "string") return false;
  const trimmed = raw.trim();
  if (trimmed.length < 10 || trimmed.length > maxLen) return false;
  let u;
  try {
    u = new URL(trimmed);
  } catch {
    return false;
  }
  if (u.protocol !== "https:") return false;
  if (u.username || u.password) return false;
  if (isBlockedHostname(u.hostname)) return false;
  return true;
}

const TRACKING_PARAMS = new Set([
  "fbclid", "gclid", "mc_cid", "mc_eid", "ref", "ref_src", "si", "feature", "pp", "usp", "dl",
]);

// Validates & canonicalizes a user-submitted public https:// media link for deduplication.
// Never fetches the URL (zero SSRF). Preserves Dropbox `rlkey` and Mega `#key` fragments.
export function normalizeMediaUrl(raw) {
  if (!isPublicHttpsUrl(raw, 2000)) return null;
  const u = new URL(raw.trim());
  const host = u.hostname.toLowerCase();
  u.hostname = host;
  if (host !== "mega.nz" && !host.endsWith(".mega.nz") && host !== "mega.co.nz") {
    u.hash = "";
  }
  if (u.port === "443") u.port = "";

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

// Primary self-hosted user notification inbox (works with ZERO external forum keys).
export async function createUserNotification(sql, makeId, { userId, kind, title, body, refId = null, nowSec }) {
  if (!sql || !userId) return null;
  const id = makeId("ntf");
  const cleanTitle = sanitizeSingleLine(title || "3Yiddish Update", 200);
  const cleanBody = String(body || "")
    .replace(/[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F]/g, "")
    .trim()
    .slice(0, 4000);
  const cleanKind = sanitizeSingleLine(kind || "info", 48) || "info";
  const cleanRef = refId ? String(refId).slice(0, 128) : null;
  await sql(
    "INSERT INTO user_notifications(id, user_id, kind, title, body, ref_id, read_at, created_at) VALUES(?,?,?,?,?,?,NULL,?)",
    id,
    userId,
    cleanKind,
    cleanTitle,
    cleanBody,
    cleanRef,
    nowSec
  ).run();
  return id;
}

// Optional Discourse Private Message mirror for JTech Forums.
// Strictly optional & secondary to `user_notifications`; no-ops unless configured & enabled.
export async function sendJtechPm(env, { username, title, raw, apiKey = "", apiUser = "", enabled = true }) {
  if (!enabled) return { sent: false, reason: "disabled" };
  if (!username) return { sent: false, reason: "missing_username" };
  if (typeof env.JTECH_PM_DISPATCH === "function") {
    const res = await env.JTECH_PM_DISPATCH({ username, title, raw });
    return { sent: true, status: Number(res?.status || 200), topic_id: res?.topic_id || null };
  }
  const key = String(apiKey || env.JTECH_API_KEY || "").trim();
  const user = String(apiUser || env.JTECH_API_USERNAME || "").trim();
  if (!key || !user) return { sent: false, reason: "not_configured" };
  try {
    const resp = await fetch("https://jtechforums.org/posts.json", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "Api-Key": key,
        "Api-Username": user,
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

// Serializes scan summary into valid JSON guaranteed <= maxBytes by trimming file_hashes cleanly.
export function serializeBoundedScanSummary(summaryObj, maxBytes = 49152) {
  const clone = summaryObj && typeof summaryObj === "object" ? { ...summaryObj } : {};
  let json = JSON.stringify(clone);
  if (encoder.encode(json).byteLength <= maxBytes) return json;
  if (Array.isArray(clone.file_hashes)) {
    const compact = clone.file_hashes.map(e =>
      typeof e === "string" ? e : { sha256: e?.sha256, bytes: e?.bytes }
    );
    clone.file_hashes = compact;
    clone.file_hashes_compacted = true;
    json = JSON.stringify(clone);
    while (encoder.encode(json).byteLength > maxBytes && clone.file_hashes.length > 0) {
      clone.file_hashes = clone.file_hashes.slice(0, Math.floor(clone.file_hashes.length * 0.7));
      clone.file_hashes_truncated = true;
      json = JSON.stringify(clone);
    }
  }
  if (encoder.encode(json).byteLength <= maxBytes) return json;
  return JSON.stringify({
    truncated: true,
    audio_files_ok: Number(clone.audio_files_ok || 0),
    audio_files_broken: Number(clone.audio_files_broken || 0),
    audio_minutes: Number(clone.audio_minutes || 0),
    entries_total: Number(clone.entries_total || 0),
    duplicate_count: Number(clone.duplicate_count || 0),
    clamav: String(clone.clamav || "unknown").slice(0, 64),
  });
}
