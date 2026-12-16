// Typed, validated runtime configuration, AES-256-GCM encrypted admin secrets,
// and dynamic app release / installer rendering for 3Yiddish.
//
// Everything routine can be changed live via the owner-only Admin API with zero
// Worker redeploy. Root cryptographic boundaries (ADMIN_API_SECRET, JTECH_SSO_SECRET,
// EPHEMERAL_FETCH_SECRET, WATERMARK_SECRET) stay strictly in Cloudflare Worker Secrets
// and are NEVER readable or writable through the Admin API or D1.

import { hashIpRaw, isPublicHttpsUrl, maskUrlHost } from "./security.mjs";

const encoder = new TextEncoder();
const decoder = new TextDecoder();

const toHex = bytes => Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2, "0")).join("");
const fromHex = hexStr => {
  if (typeof hexStr !== "string" || hexStr.length % 2 !== 0 || !/^[a-f0-9]+$/i.test(hexStr)) return null;
  const out = new Uint8Array(hexStr.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hexStr.slice(i * 2, i * 2 + 2), 16);
  return out;
};

export const VALID_AGENT_SCOPES = ["read", "triage", "clips", "notify", "ops", "maintenance"];

export const CONFIG_SCHEMA = {
  // Launch & access
  private_mode: {
    type: "bool",
    kvKey: "cfg:private_mode",
    envDefault: env => Boolean(String(env.PRIVATE_ALLOWED_JTECH_USER_IDS || "").trim()),
    defaultVal: false,
    desc: "Restrict sign-in, sessions, and rankings strictly to private_allowed_user_ids (fail-closed).",
  },
  private_allowed_user_ids: {
    type: "id_list",
    kvKey: "cfg:private_allowed_user_ids",
    envKey: "PRIVATE_ALLOWED_JTECH_USER_IDS",
    defaultVal: "",
    desc: "Comma-separated numeric JTech user IDs allowed while private_mode is true.",
  },
  rankings_public: {
    type: "bool",
    kvKey: "cfg:rankings_public",
    defaultVal: true,
    desc: "Expose /api/v1/rankings/* when private_mode is false.",
  },
  admin_allowed_ips: {
    type: "ip_hash_list",
    kvKey: "cfg:admin_allowed_ips",
    defaultVal: "",
    desc: "Optional comma-separated IP allowlist for Admin API (stored hashed as salted SHA-256 prefixes; empty = any IP).",
  },
  sso_callback_origin: {
    type: "enum",
    kvKey: "cfg:sso_callback_origin",
    envKey: "SSO_CALLBACK_ORIGIN",
    values: ["https://yiddish.tripleu.org", "https://3yiddish.tripleu.org"],
    defaultVal: "https://yiddish.tripleu.org",
    desc: "Origin sent in DiscourseConnect return_sso_url.",
  },

  // Starter credits
  starter_credits_enabled: {
    type: "bool",
    kvKey: "cfg:starter_credits_enabled",
    envKey: "STARTER_CREDITS",
    envBool: true,
    defaultVal: false,
    desc: "Grant one-time starter credits to new accounts based on JTech trust level.",
  },
  starter_tl0: { type: "int", kvKey: "cfg:starter_tl0", min: 0, max: 10000, defaultVal: 30, desc: "Starter credits for TL0." },
  starter_tl1: { type: "int", kvKey: "cfg:starter_tl1", min: 0, max: 10000, defaultVal: 150, desc: "Starter credits for TL1." },
  starter_tl2: { type: "int", kvKey: "cfg:starter_tl2", min: 0, max: 10000, defaultVal: 300, desc: "Starter credits for TL2+." },
  starter_grants_per_ip_30d: {
    type: "int",
    kvKey: "cfg:starter_grants_per_ip_30d",
    min: 0,
    max: 100,
    defaultVal: 3,
    desc: "Max starter credit grants per hashed IP per 30 days.",
  },

  // Kill switches
  hosted_paused: { type: "bool", kvKey: "hosted_paused", defaultVal: false, desc: "Pause all hosted inference (STT, Speech-EN, Translate, Live)." },
  live_paused: { type: "bool", kvKey: "cfg:live_paused", defaultVal: false, desc: "Pause /api/v1/live/chunk only." },
  translate_paused: { type: "bool", kvKey: "cfg:translate_paused", defaultVal: false, desc: "Pause hosted text translation only." },
  model_downloads_paused: { type: "bool", kvKey: "model_downloads_paused", defaultVal: false, desc: "Pause gated local model downloads." },
  uploads_paused: { type: "bool", kvKey: "cfg:uploads_paused", defaultVal: false, desc: "Pause new ZIP bounty uploads." },
  links_paused: { type: "bool", kvKey: "cfg:links_paused", defaultVal: false, desc: "Pause new external link submissions." },
  corrections_paused: { type: "bool", kvKey: "cfg:corrections_paused", defaultVal: false, desc: "Pause clip transcript correction queue." },

  // Pricing & rewards
  stt_per_min: { type: "int", kvKey: "cfg:stt_per_min", min: 0, max: 1000, defaultVal: 10, desc: "Credits per minute for Yiddish STT." },
  stt_min_credits: { type: "int", kvKey: "cfg:stt_min_credits", min: 0, max: 1000, defaultVal: 5, desc: "Minimum credits per STT job." },
  speech_en_per_min: { type: "int", kvKey: "cfg:speech_en_per_min", min: 0, max: 1000, defaultVal: 15, desc: "Credits per minute for Speech->English." },
  speech_en_min_credits: { type: "int", kvKey: "cfg:speech_en_min_credits", min: 0, max: 1000, defaultVal: 8, desc: "Minimum credits per Speech->English job." },
  translate_per_500_chars: { type: "int", kvKey: "cfg:translate_per_500_chars", min: 0, max: 100, defaultVal: 1, desc: "Credits per 500 chars for text translation." },
  sharing_cashback_per_min: { type: "int", kvKey: "cfg:sharing_cashback_per_min", min: 0, max: 100, defaultVal: 2, desc: "Cashback credits/min for unique opt-in shared audio." },
  correction_reward: { type: "int", kvKey: "cfg:correction_reward", min: 0, max: 1000, defaultVal: 15, desc: "Credits awarded per accepted clip correction." },
  upload_bounty_min: { type: "int", kvKey: "cfg:upload_bounty_min", min: 0, max: 100000, defaultVal: 100, desc: "Minimum credits bounty on approve." },
  upload_bounty_max: { type: "int", kvKey: "cfg:upload_bounty_max", min: 0, max: 100000, defaultVal: 10000, desc: "Maximum credits bounty on approve." },
  tl0_upgrade_corrections: { type: "int", kvKey: "cfg:tl0_upgrade_corrections", min: 0, max: 100, defaultVal: 3, desc: "Accepted corrections needed to upgrade TL0 daily audio cap." },

  // Caps & rate limits
  daily_spend_cap_cents: { type: "int", kvKey: "daily_spend_cap_cents", min: 0, max: 500000, defaultVal: 500, desc: "Global daily Runpod burn circuit breaker in cents (0 = disabled)." },
  est_cents_per_audio_min: { type: "int", kvKey: "cfg:est_cents_per_audio_min", min: 1, max: 100, defaultVal: 1, desc: "Conservative estimated cents burned per audio minute." },
  daily_min_cap_tl0: { type: "int", kvKey: "cfg:daily_min_cap_tl0", min: 0, max: 1440, defaultVal: 15, desc: "Daily audio minutes cap for TL0." },
  daily_min_cap_tl1: { type: "int", kvKey: "cfg:daily_min_cap_tl1", min: 0, max: 1440, defaultVal: 60, desc: "Daily audio minutes cap for TL1+ / upgraded TL0." },
  live_chunk_per_user_min: { type: "int", kvKey: "cfg:live_chunk_per_user_min", min: 1, max: 600, defaultVal: 30, desc: "Max /live/chunk requests per user per minute." },
  transcribe_per_user_min: { type: "int", kvKey: "cfg:transcribe_per_user_min", min: 1, max: 300, defaultVal: 30, desc: "Max /transcribe requests per user per minute." },
  telemetry_per_user_min: { type: "int", kvKey: "cfg:telemetry_per_user_min", min: 1, max: 300, defaultVal: 30, desc: "Max telemetry posts per user per minute." },
  auth_start_per_ip_min: { type: "int", kvKey: "cfg:auth_start_per_ip_min", min: 1, max: 600, defaultVal: 30, desc: "Max /auth/jtech/start requests per IP per minute." },
  auth_exchange_per_ip_min: { type: "int", kvKey: "cfg:auth_exchange_per_ip_min", min: 1, max: 600, defaultVal: 20, desc: "Max /auth/exchange requests per IP per minute." },
  rankings_per_ip_min: { type: "int", kvKey: "cfg:rankings_per_ip_min", min: 1, max: 600, defaultVal: 60, desc: "Max /rankings/* requests per IP per minute." },
  admin_fail_per_ip_15m: { type: "int", kvKey: "cfg:admin_fail_per_ip_15m", min: 1, max: 100, defaultVal: 10, desc: "Max failed admin auth attempts per IP per 15 minutes." },
  max_translate_chars: { type: "int", kvKey: "cfg:max_translate_chars", min: 100, max: 32000, defaultVal: 4096, desc: "Max characters accepted for hosted translation." },

  // Trust levels & contributions
  model_download_min_tl: { type: "int", kvKey: "model_download_min_tl", min: 0, max: 4, defaultVal: 0, desc: "Minimum JTech trust level for local model download." },
  model_downloads_per_30d: { type: "int", kvKey: "cfg:model_downloads_per_30d", min: 1, max: 100, defaultVal: 5, desc: "Max fresh model download grants per user per 30 days." },
  model_download_ttl_sec: { type: "int", kvKey: "cfg:model_download_ttl_sec", min: 60, max: 7200, defaultVal: 1800, desc: "Signed model download URL expiry in seconds." },
  upload_min_tl: { type: "int", kvKey: "upload_min_tl", min: 0, max: 4, defaultVal: 0, desc: "Minimum JTech trust level for ZIP uploads." },
  link_min_tl: { type: "int", kvKey: "cfg:link_min_tl", min: 0, max: 4, defaultVal: 0, desc: "Minimum JTech trust level for media link submissions." },
  correction_min_tl: { type: "int", kvKey: "cfg:correction_min_tl", min: 0, max: 4, defaultVal: 0, desc: "Minimum JTech trust level for clip corrections." },
  uploads_max_pending: { type: "int", kvKey: "cfg:uploads_max_pending", min: 0, max: 50, defaultVal: 2, desc: "Max concurrent pending ZIP uploads per user." },
  uploads_per_user_30d: { type: "int", kvKey: "cfg:uploads_per_user_30d", min: 0, max: 500, defaultVal: 5, desc: "Max finalized/active ZIP uploads per user per 30 days." },
  uploads_max_bytes_30d: { type: "int", kvKey: "cfg:uploads_max_bytes_30d", min: 0, max: 10737418240, defaultVal: 524288000, desc: "Max ZIP bytes per user per 30 days." },
  uploads_stale_sec: { type: "int", kvKey: "cfg:uploads_stale_sec", min: 300, max: 86400, defaultVal: 7200, desc: "Seconds before an un-finalized uploading ZIP expires." },
  links_per_user_day: { type: "int", kvKey: "cfg:links_per_user_day", min: 0, max: 100, defaultVal: 10, desc: "Max link submissions per user per 24h." },
  links_max_pending: { type: "int", kvKey: "cfg:links_max_pending", min: 0, max: 100, defaultVal: 5, desc: "Max pending link submissions per user." },
  corrections_per_user_day: { type: "int", kvKey: "cfg:corrections_per_user_day", min: 0, max: 1000, defaultVal: 100, desc: "Max clip corrections per user per 24h." },
  correction_cooldown_sec: { type: "int", kvKey: "cfg:correction_cooldown_sec", min: 0, max: 120, defaultVal: 2, desc: "Minimum seconds between consecutive clip corrections." },
  correction_min_dwell_ms: { type: "int", kvKey: "cfg:correction_min_dwell_ms", min: 0, max: 60000, defaultVal: 800, desc: "Minimum reported listen dwell_ms on clip corrections." },
  canary_freeze_min_seen: { type: "int", kvKey: "cfg:canary_freeze_min_seen", min: 2, max: 50, defaultVal: 4, desc: "Canary reviews seen before low accuracy freezes earning." },

  // Inference & model metadata
  inference_backend: {
    type: "enum",
    kvKey: "cfg:inference_backend",
    values: ["auto", "pod", "serverless"],
    defaultVal: "auto",
    desc: "Inference routing preference: auto (Pod fast-path then Serverless), pod, or serverless.",
  },
  pod_sync_max_bytes: { type: "int", kvKey: "cfg:pod_sync_max_bytes", min: 65536, max: 26214400, defaultVal: 6291456, desc: "Max audio bytes sent synchronously to the hot Pod." },
  pod_sync_max_ms: { type: "int", kvKey: "cfg:pod_sync_max_ms", min: 1000, max: 600000, defaultVal: 120000, desc: "Max audio duration ms sent synchronously to the hot Pod." },
  model_version: { type: "str", kvKey: "cfg:model_version", maxLen: 80, defaultVal: "2026.12.14-frontier-v4", desc: "Served local model version label." },
  model_id: { type: "str", kvKey: "cfg:model_id", maxLen: 64, defaultVal: "frontier-v4", desc: "Served local model ID." },
  model_filename: { type: "str", kvKey: "cfg:model_filename", maxLen: 128, defaultVal: "yiddish-frontier-v4-q4_k_m.gguf", desc: "Downloaded local model filename." },
  model_r2_key: { type: "str", kvKey: "cfg:model_r2_key", maxLen: 256, defaultVal: "v4/yiddish-frontier-v4-q4_k_m.gguf", desc: "Object key inside R2_MODELS." },
  model_bytes: { type: "int", kvKey: "cfg:model_bytes", min: 1, max: 68719476736, defaultVal: 8639907264, desc: "Expected byte length of the served local model." },
  model_sha256: {
    type: "sha256",
    kvKey: "cfg:model_sha256",
    defaultVal: "09fc60a3bf1ccac94e0469e6bcdb396614b1f5522e585ebf9ae63567766c971e",
    desc: "Expected lowercase SHA-256 hex of the served local model.",
  },

  // Webhooks, optional external notifications & website
  admin_webhook_url: {
    type: "url",
    kvKey: "admin_webhook_url",
    envKey: "ADMIN_WEBHOOK_URL",
    defaultVal: "",
    mask: true,
    desc: "Optional public https:// webhook URL for admin events (Discord, Slack, or agent receiver).",
  },
  admin_webhook_events: {
    type: "str",
    kvKey: "cfg:admin_webhook_events",
    maxLen: 1000,
    defaultVal: "*",
    desc: "'*' for all events or comma-separated event names.",
  },
  jtech_pm_enabled: {
    type: "bool",
    kvKey: "cfg:jtech_pm_enabled",
    defaultVal: true,
    desc: "Mirror in-app user notifications to JTech Forums PM when jtech_api_key is configured (never required).",
  },
  jtech_pm_username: {
    type: "str",
    kvKey: "cfg:jtech_pm_username",
    envKey: "JTECH_API_USERNAME",
    maxLen: 64,
    defaultVal: "",
    desc: "Optional Discourse Api-Username used when mirroring PMs to JTech Forums.",
  },
  site_status_banner: {
    type: "str",
    kvKey: "cfg:site_status_banner",
    maxLen: 280,
    defaultVal: "",
    desc: "Optional public status banner shown on the website and returned by /api/v1/status.",
  },
  maintenance_message: {
    type: "str",
    kvKey: "cfg:maintenance_message",
    maxLen: 280,
    defaultVal: "Hosted inference is temporarily paused.",
    desc: "Message returned when hosted_paused is true.",
  },
  app_releases_json: {
    type: "releases",
    kvKey: "cfg:app_releases_json",
    defaultVal: "[]",
    desc: "JSON array of verified app releases [{name,tag,os,arch,size,hash}] used by the website and /install-app.{sh,ps1}.",
  },
};

export const CONFIG_KEYS = Object.keys(CONFIG_SCHEMA);
export const KV_KEYS = CONFIG_KEYS.map(k => CONFIG_SCHEMA[k].kvKey);

export const ALLOWED_SECRETS = {
  jtech_api_key: { envKey: "JTECH_API_KEY", desc: "Optional Discourse API key for mirroring user notifications to JTech PMs." },
  admin_webhook_secret: { envKey: "ADMIN_WEBHOOK_SECRET", desc: "Dedicated HMAC-SHA256 signing secret for outgoing admin webhooks." },
  scanner_secret: { envKey: "SCANNER_SECRET", minLen: 16, desc: "Shared token for POST /api/v1/internal/uploads/:id/scan." },
  pod_api_key: { envKey: "POD_API_KEY", desc: "Bearer token for the hot GPU Pod /v1/infer endpoint." },
  pod_inference_url: { envKey: "POD_INFERENCE_URL", isUrl: true, desc: "Public https:// base URL of the hot GPU Pod." },
  runpod_api_key: { envKey: "RUNPOD_API_KEY", desc: "Runpod Serverless API key." },
  runpod_endpoint_id: { envKey: "RUNPOD_ENDPOINT_ID", pattern: /^[A-Za-z0-9_-]{4,64}$/, desc: "Runpod Serverless endpoint ID." },
  model_sign_secret: { envKey: "MODEL_SIGN_SECRET", minLen: 16, desc: "Optional HMAC secret for signed /models/v4/file URLs." },
};

const ASSET_RE = /^3yiddish-app-(linux|windows|macos)-(x86_64|aarch64)\.(AppImage|msi|pkg)$/;
const ANDROID_ASSET_RE = /^3yiddish-app-android(?:-(arm64-v8a|x86_64))?\.apk$/;
const EXT_FOR_OS = { linux: "AppImage", windows: "msi", macos: "pkg" };

export function parseValidatedReleases(raw) {
  let list;
  if (typeof raw === "string") {
    try {
      list = JSON.parse(raw);
    } catch {
      return null;
    }
  } else if (Array.isArray(raw)) {
    list = raw;
  } else {
    return null;
  }
  if (!Array.isArray(list) || list.length > 32) return null;
  const out = [];
  const seen = new Set();
  for (const item of list) {
    if (!item || typeof item !== "object" || Array.isArray(item)) return null;
    const name = String(item.name || "");
    const tag = String(item.tag || "");
    const os = String(item.os || "");
    const arch = String(item.arch || "");
    const size = Number(item.size);
    const hash = String(item.hash || "").toLowerCase();
    if (!/^v\d+\.\d+\.\d+$/.test(tag)) return null;
    const am = ANDROID_ASSET_RE.exec(name);
    if (am) {
      if (os !== "android" || arch !== (am[1] || "universal")) return null;
    } else {
      const m = ASSET_RE.exec(name);
      if (!m || m[1] !== os || m[2] !== arch || EXT_FOR_OS[os] !== m[3]) return null;
    }
    if (!Number.isSafeInteger(size) || size <= 0 || size > 512 * 1024 * 1024) return null;
    if (!/^[a-f0-9]{64}$/.test(hash)) return null;
    if (seen.has(name)) return null;
    seen.add(name);
    out.push({ name, tag, os, arch, size, hash });
  }
  return out;
}

function coerceStored(spec, raw, env) {
  if (raw === undefined || raw === null) {
    if (spec.envDefault) return { value: spec.envDefault(env), source: "env" };
    if (spec.envKey && env[spec.envKey] !== undefined && String(env[spec.envKey]).trim() !== "") {
      const ev = String(env[spec.envKey]).trim();
      if (spec.envBool) return { value: ev === "1" || ev.toLowerCase() === "true", source: "env" };
      if (spec.type === "enum") {
        const clean = ev.replace(/\/+$/, "");
        if (spec.values.includes(clean)) return { value: clean, source: "env" };
      } else {
        return { value: ev, source: "env" };
      }
    }
    return { value: spec.defaultVal, source: "default" };
  }
  const s = String(raw);
  switch (spec.type) {
    case "bool":
      return { value: s === "1" || s === "true", source: "kv" };
    case "int": {
      const n = Number(s);
      if (Number.isInteger(n) && n >= spec.min && n <= spec.max) return { value: n, source: "kv" };
      return { value: spec.defaultVal, source: "default" };
    }
    case "enum":
      return spec.values.includes(s) ? { value: s, source: "kv" } : { value: spec.defaultVal, source: "default" };
    case "sha256":
      return /^[a-f0-9]{64}$/.test(s) ? { value: s, source: "kv" } : { value: spec.defaultVal, source: "default" };
    case "releases": {
      const parsed = parseValidatedReleases(s);
      return parsed ? { value: JSON.stringify(parsed), source: "kv" } : { value: "[]", source: "default" };
    }
    default:
      return { value: s, source: "kv" };
  }
}

export async function loadRuntimeConfig(env, sql, { preloadedRows = null } = {}) {
  const kvMap = {};
  if (preloadedRows) {
    for (const r of preloadedRows) kvMap[r.key] = r.value;
  } else if (sql) {
    const rows = (
      await sql(
        "SELECT key, value FROM system_kv WHERE key LIKE 'cfg:%' OR key IN ('hosted_paused','model_downloads_paused','model_download_min_tl','upload_min_tl','daily_spend_cap_cents','admin_webhook_url')"
      ).all()
    ).results || [];
    for (const r of rows) kvMap[r.key] = r.value;
  }
  const values = {};
  const meta = {};
  for (const key of CONFIG_KEYS) {
    const spec = CONFIG_SCHEMA[key];
    const hasKv = Object.prototype.hasOwnProperty.call(kvMap, spec.kvKey);
    const resolved = coerceStored(spec, hasKv ? kvMap[spec.kvKey] : undefined, env);
    values[key] = resolved.value;
    meta[key] = resolved.source;
  }
  return { values, meta };
}

export function effectiveAllowedOwners(cfg) {
  if (!cfg.private_mode) return null;
  const raw = String(cfg.private_allowed_user_ids || "").trim();
  if (!raw) return new Set(); // Fail-closed: nobody enters when private_mode=true and allowlist empty
  return new Set(
    raw
      .split(",")
      .map(s => s.trim())
      .filter(s => /^[1-9]\d*$/.test(s))
      .map(Number)
  );
}

export function parseAdminIpHashes(cfg) {
  const raw = String(cfg.admin_allowed_ips || "").trim();
  if (!raw) return null;
  const items = raw
    .split(",")
    .map(s => s.trim().toLowerCase())
    .filter(s => /^[a-f0-9]{32}$/.test(s));
  return items.length ? new Set(items) : null;
}

export function describeConfigForAdmin(values, meta) {
  const out = {};
  for (const key of CONFIG_KEYS) {
    const spec = CONFIG_SCHEMA[key];
    let display = values[key];
    if (spec.mask && typeof display === "string" && display) {
      display = maskUrlHost(display) || "configured";
    }
    if (spec.type === "releases") {
      display = parseValidatedReleases(display) || [];
    }
    out[key] = {
      value: display,
      configured: spec.mask ? Boolean(values[key]) : undefined,
      source: meta[key],
      type: spec.type,
      default: spec.type === "releases" ? [] : spec.defaultVal,
      ...(spec.min !== undefined ? { min: spec.min, max: spec.max } : {}),
      ...(spec.values ? { values: spec.values } : {}),
      desc: spec.desc,
    };
  }
  return out;
}

export async function validateAndSerializeConfigValue(key, rawVal, env) {
  const spec = CONFIG_SCHEMA[key];
  if (!spec) return { ok: false, error: `Unknown config key: ${key}` };
  switch (spec.type) {
    case "bool": {
      if (typeof rawVal === "boolean") return { ok: true, stored: rawVal ? "1" : "0", display: rawVal };
      if (rawVal === 1 || rawVal === "1" || rawVal === "true") return { ok: true, stored: "1", display: true };
      if (rawVal === 0 || rawVal === "0" || rawVal === "false") return { ok: true, stored: "0", display: false };
      return { ok: false, error: `${key} must be a boolean.` };
    }
    case "int": {
      const n = Number(rawVal);
      if (!Number.isInteger(n) || n < spec.min || n > spec.max) {
        return { ok: false, error: `${key} must be an integer between ${spec.min} and ${spec.max}.` };
      }
      return { ok: true, stored: String(n), display: n };
    }
    case "enum": {
      const s = String(rawVal ?? "").trim().replace(/\/+$/, "");
      if (!spec.values.includes(s)) {
        return { ok: false, error: `${key} must be one of: ${spec.values.join(", ")}.` };
      }
      return { ok: true, stored: s, display: s };
    }
    case "sha256": {
      const s = String(rawVal ?? "").trim().toLowerCase();
      if (!/^[a-f0-9]{64}$/.test(s)) return { ok: false, error: `${key} must be a 64-char lowercase SHA-256 hex digest.` };
      return { ok: true, stored: s, display: s };
    }
    case "id_list": {
      const items = Array.isArray(rawVal) ? rawVal.map(String) : String(rawVal ?? "").split(",");
      const cleaned = items.map(s => s.trim()).filter(Boolean);
      for (const it of cleaned) {
        if (!/^[1-9]\d{0,12}$/.test(it)) return { ok: false, error: `${key} must contain only positive numeric IDs.` };
      }
      if (cleaned.length > 500) return { ok: false, error: `${key} allows at most 500 IDs.` };
      const joined = [...new Set(cleaned)].join(",");
      return { ok: true, stored: joined, display: joined };
    }
    case "ip_hash_list": {
      const items = Array.isArray(rawVal) ? rawVal.map(String) : String(rawVal ?? "").split(",");
      const cleaned = items.map(s => s.trim()).filter(Boolean);
      if (cleaned.length > 50) return { ok: false, error: `${key} allows at most 50 entries.` };
      const hashes = [];
      for (const it of cleaned) {
        if (/^[a-f0-9]{32}$/i.test(it)) {
          hashes.push(it.toLowerCase());
        } else {
          if (it.length > 64 || /\s/.test(it)) return { ok: false, error: `Invalid IP in ${key}.` };
          hashes.push(await hashIpRaw(it, env));
        }
      }
      const joined = [...new Set(hashes)].join(",");
      return { ok: true, stored: joined, display: joined };
    }
    case "url": {
      const s = String(rawVal ?? "").trim();
      if (!s) return { ok: true, stored: "", display: "cleared" };
      if (!isPublicHttpsUrl(s)) return { ok: false, error: `${key} must be a public https:// URL (no loopback/private IPs or credentials).` };
      return { ok: true, stored: s, display: maskUrlHost(s) || "configured" };
    }
    case "releases": {
      const parsed = parseValidatedReleases(rawVal);
      if (!parsed) return { ok: false, error: `${key} must be a valid array of verified vX.Y.Z release assets.` };
      return { ok: true, stored: JSON.stringify(parsed), display: parsed };
    }
    case "str": {
      const s = String(rawVal ?? "")
        .replace(/[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F]/g, "")
        .trim();
      if (s.length > (spec.maxLen || 256)) return { ok: false, error: `${key} exceeds max length ${spec.maxLen || 256}.` };
      if ((key === "model_filename" || key === "model_r2_key") && (s.includes("..") || s.includes("\\") || s.startsWith("/"))) {
        return { ok: false, error: `${key} contains unsafe path characters.` };
      }
      return { ok: true, stored: s, display: s };
    }
    default:
      return { ok: false, error: `Unsupported config type for ${key}.` };
  }
}

export function buildPublicStatus(cfg) {
  const releases = parseValidatedReleases(cfg.app_releases_json) || [];
  if (cfg.private_mode) {
    return {
      private_mode: true,
      hosted_paused: cfg.hosted_paused,
      site_status_banner: cfg.site_status_banner,
      maintenance_message: cfg.hosted_paused ? cfg.maintenance_message : "",
      rankings_enabled: false,
      app_releases: releases,
    };
  }
  return {
    private_mode: false,
    hosted_paused: cfg.hosted_paused,
    live_paused: cfg.live_paused,
    translate_paused: cfg.translate_paused,
    model_downloads_paused: cfg.model_downloads_paused,
    uploads_paused: cfg.uploads_paused,
    links_paused: cfg.links_paused,
    corrections_paused: cfg.corrections_paused,
    rankings_enabled: cfg.rankings_public,
    upload_min_tl: cfg.upload_min_tl,
    link_min_tl: cfg.link_min_tl,
    correction_min_tl: cfg.correction_min_tl,
    model_download_min_tl: cfg.model_download_min_tl,
    site_status_banner: cfg.site_status_banner,
    maintenance_message: cfg.hosted_paused ? cfg.maintenance_message : "",
    starter_credits_enabled: cfg.starter_credits_enabled,
    starter_credits: { tl0: cfg.starter_tl0, tl1: cfg.starter_tl1, tl2: cfg.starter_tl2 },
    pricing: {
      stt_per_min: cfg.stt_per_min,
      stt_min_credits: cfg.stt_min_credits,
      speech_en_per_min: cfg.speech_en_per_min,
      speech_en_min_credits: cfg.speech_en_min_credits,
      translate_per_500_chars: cfg.translate_per_500_chars,
      sharing_cashback_per_min: cfg.sharing_cashback_per_min,
      correction_reward: cfg.correction_reward,
    },
    app_releases: releases,
  };
}

// --- AES-256-GCM Encrypted-at-Rest Admin Secrets ---

async function deriveSecretKek(env) {
  const material = env.WATERMARK_SECRET || env.JTECH_SSO_SECRET || env.EPHEMERAL_FETCH_SECRET || "";
  if (material.length < 16) return null;
  const raw = await crypto.subtle.digest("SHA-256", encoder.encode("3y-secret-kek-v1:" + material));
  return await crypto.subtle.importKey("raw", raw, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
}

export async function setEncryptedSecret(env, sql, name, plaintext, nowSec) {
  const spec = ALLOWED_SECRETS[name];
  if (!spec) return { ok: false, error: `Unknown or protected secret: ${name}` };
  const val = String(plaintext ?? "").trim();
  if (!val || val.length > 4096) return { ok: false, error: "Secret value must be 1..4096 characters." };
  if (spec.minLen && val.length < spec.minLen) return { ok: false, error: `${name} must be at least ${spec.minLen} characters.` };
  if (spec.isUrl && !isPublicHttpsUrl(val)) return { ok: false, error: `${name} must be a public https:// URL.` };
  if (spec.pattern && !spec.pattern.test(val)) return { ok: false, error: `${name} has invalid format.` };
  const kek = await deriveSecretKek(env);
  if (!kek) return { ok: false, error: "Worker encryption key is not configured." };
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const ct = await crypto.subtle.encrypt(
    { name: "AES-GCM", iv, additionalData: encoder.encode(name) },
    kek,
    encoder.encode(val)
  );
  const envelope = JSON.stringify({ v: 1, iv: toHex(iv), ct: toHex(ct) });
  await sql(
    "INSERT INTO system_kv(key, value, updated_at) VALUES(?,?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
    `sec:${name}`,
    envelope,
    nowSec
  ).run();
  return { ok: true };
}

export async function deleteEncryptedSecret(sql, name) {
  if (!ALLOWED_SECRETS[name]) return { ok: false, error: `Unknown or protected secret: ${name}` };
  await sql("DELETE FROM system_kv WHERE key = ?", `sec:${name}`).run();
  return { ok: true };
}

export async function resolveSecret(env, sql, name, preloadedKv = null) {
  const spec = ALLOWED_SECRETS[name];
  if (!spec) return "";
  let rawEnvelope = null;
  if (preloadedKv && Object.prototype.hasOwnProperty.call(preloadedKv, `sec:${name}`)) {
    rawEnvelope = preloadedKv[`sec:${name}`];
  } else if (!preloadedKv && sql) {
    const row = await sql("SELECT value FROM system_kv WHERE key = ?", `sec:${name}`).first();
    if (row && row.value) rawEnvelope = row.value;
  }
  if (rawEnvelope) {
    try {
      const parsed = JSON.parse(rawEnvelope);
      const iv = fromHex(parsed?.iv);
      const ct = fromHex(parsed?.ct);
      const kek = await deriveSecretKek(env);
      if (iv && iv.byteLength === 12 && ct && kek) {
        const plain = await crypto.subtle.decrypt(
          { name: "AES-GCM", iv, additionalData: encoder.encode(name) },
          kek,
          ct
        );
        const decoded = decoder.decode(plain).trim();
        if (decoded) return decoded;
      }
    } catch {
      // Ignore unreadable envelope and fall back to Worker secret
    }
  }
  return String(env[spec.envKey] || "").trim();
}

export async function listSecretStatus(env, sql) {
  const rows = (await sql("SELECT key, updated_at FROM system_kv WHERE key LIKE 'sec:%'").all()).results || [];
  const kvTimes = Object.fromEntries(rows.map(r => [r.key.slice(4), Number(r.updated_at || 0)]));
  return Object.entries(ALLOWED_SECRETS).map(([name, spec]) => {
    const inKv = Object.prototype.hasOwnProperty.call(kvTimes, name);
    const inEnv = Boolean(String(env[spec.envKey] || "").trim());
    return {
      name,
      configured: inKv || inEnv,
      source: inKv ? "kv_encrypted" : inEnv ? "worker_secret" : "none",
      updated_at: inKv ? kvTimes[name] : null,
      desc: spec.desc,
    };
  });
}

// --- Dynamic Installer Rendering (mirrors web/releases.mjs & install/app.{sh,ps1}) ---

export function renderDynamicInstaller(template, releases, ext) {
  if (!template || !Array.isArray(releases) || !releases.length) return null;
  const windows = ext === "ps1";
  const rows = releases.filter(f => (windows ? f.os === "windows" : f.os === "linux" || f.os === "macos"));
  if (!rows.length) return null;
  const block = rows
    .map(({ name, tag, size, hash }) =>
      windows
        ? `'${name}' = @{ tag='${tag}'; size=${size}; hash='${hash}' }`
        : `${name}) tag=${tag}; size=${size}; hash=${hash} ;;`
    )
    .join("\n    ");
  return template.replace("# RELEASE_ASSETS", block);
}
