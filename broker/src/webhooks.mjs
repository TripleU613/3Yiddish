// Non-blocking, HMAC-SHA256 signed admin webhook dispatcher for 3Yiddish.
// Supports generic JSON HTTP receivers (coding agents, Hermes, n8n, custom servers)
// as well as native Discord and Slack incoming webhooks.
// Never sends user audio bytes, full transcripts, bearer tokens, or secrets.
// Never falls back to root ADMIN_API_SECRET for webhook HMAC signing.

import { resolveSecret } from "./config.mjs";
import { getSystemSetting } from "./credits.mjs";
import { isPublicHttpsUrl, maskUrlHost } from "./security.mjs";

const encoder = new TextEncoder();

async function hmacHex(secret, message) {
  const key = await crypto.subtle.importKey(
    "raw",
    encoder.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"]
  );
  const sig = await crypto.subtle.sign("HMAC", key, encoder.encode(message));
  return Array.from(new Uint8Array(sig), b => b.toString(16).padStart(2, "0")).join("");
}

export function isValidWebhookUrl(raw) {
  return isPublicHttpsUrl(raw, 2000);
}

function eventAllowed(event, cfg) {
  const filter = String(cfg?.admin_webhook_events ?? "*").trim();
  if (!filter || filter === "*") return true;
  if (event === "admin.test") return true;
  const set = new Set(filter.split(",").map(s => s.trim()).filter(Boolean));
  return set.has(event) || set.has(event.split(".")[0] + ".*");
}

function summarizeEvent(event, data) {
  switch (event) {
    case "upload.finalized": {
      const dupSuffix = data.duplicate_of ? ` (DUPLICATE of ${data.duplicate_of})` : "";
      return `[3Yiddish] New ZIP upload ready for review: ${data.filename} (${Math.round((data.bytes || 0) / 1024)} KiB) from @${data.jtech_username || data.user_id} — id=${data.submission_id}${dupSuffix}`;
    }
    case "upload.link_submitted":
      return `[3Yiddish] New link submission ready for review: ${data.title || data.filename || data.source_url} from @${data.jtech_username || data.user_id} — id=${data.submission_id}`;
    case "upload.disputed":
      return `[3Yiddish] Submission ${data.submission_id} disputed by @${data.jtech_username || data.user_id}`;
    case "upload.scanned":
      return `[3Yiddish] ZIP scan finished (${data.scan_status}) for submission ${data.submission_id}`;
    case "clip.shared":
      return `[3Yiddish] New opt-in audio clip queued (${Math.round((data.duration_ms || 0) / 1000)}s, pool=${data.pool}) — clip_id=${data.clip_id}`;
    case "clip.consensus":
      return `[3Yiddish] Clip ${data.clip_id} reached consensus (${data.agreed_count} reviewers)`;
    case "user.canary_frozen":
      return `[3Yiddish] User @${data.jtech_username || data.user_id} auto-frozen on canary accuracy (${data.canary_passed}/${data.canary_seen})`;
    case "model.downloaded":
      return `[3Yiddish] Model ${data.version} download granted to @${data.jtech_username || data.user_id} (TL${data.trust_level}, ${data.grants_30d}/${data.limit_30d || 5} in 30d)`;
    case "ops.spend_cap_hit":
      return `[3Yiddish] ALERT: Daily spend cap hit (${data.spent_cents}/${data.cap_cents} cents on ${data.utc_day})`;
    case "admin.test":
      return `[3Yiddish] Admin webhook test event OK (${data.actor || "admin"})`;
    default:
      return `[3Yiddish] ${event}`;
  }
}

async function logDelivery(sql, { event, targetHost, statusCode, ok, errorMsg = null, nowSec }) {
  if (!sql) return;
  try {
    const rand = Array.from(crypto.getRandomValues(new Uint8Array(9)), b => b.toString(16).padStart(2, "0")).join("");
    await sql(
      "INSERT INTO webhook_deliveries(id, event, target_host, status_code, ok, error_msg, created_at) VALUES(?,?,?,?,?,?,?)",
      `whd_${rand}`,
      String(event || "").slice(0, 64),
      String(targetHost || "").slice(0, 128),
      Number(statusCode || 0),
      ok ? 1 : 0,
      errorMsg ? String(errorMsg).slice(0, 200) : null,
      nowSec
    ).run();
    // Keep only the most recent 200 delivery records so D1 stays compact
    await sql(
      "DELETE FROM webhook_deliveries WHERE id NOT IN (SELECT id FROM webhook_deliveries ORDER BY created_at DESC, rowid DESC LIMIT 200)"
    ).run();
  } catch {
    // Never let logging abort webhook handling
  }
}

export async function resolveWebhookUrl(env, sql, cfg = null) {
  if (cfg && typeof cfg.admin_webhook_url === "string") {
    return isValidWebhookUrl(cfg.admin_webhook_url) ? cfg.admin_webhook_url.trim() : "";
  }
  if (sql) {
    const kvUrl = await getSystemSetting(sql, "admin_webhook_url", null);
    if (kvUrl !== null) {
      return isValidWebhookUrl(kvUrl) ? kvUrl.trim() : "";
    }
  }
  if (isValidWebhookUrl(env.ADMIN_WEBHOOK_URL)) return env.ADMIN_WEBHOOK_URL.trim();
  return "";
}

export async function dispatchAdminWebhook(env, sql, event, data, nowSec, cfg = null) {
  const url = await resolveWebhookUrl(env, sql, cfg);
  if (!url) return { sent: false, reason: "not_configured" };
  if (!eventAllowed(event, cfg)) return { sent: false, reason: "filtered" };

  const tsNum = Number(nowSec || Math.floor(Date.now() / 1000));
  const ts = String(tsNum);
  const summary = summarizeEvent(event, data || {});
  const isDiscord = /^https:\/\/(discord\.com|discordapp\.com|canary\.discord\.com|ptb\.discord\.com)\/api\/webhooks\//i.test(url);
  const isSlack = /^https:\/\/hooks\.slack\.com\/services\//i.test(url);
  const targetHost = maskUrlHost(url) || "unknown";

  let payload;
  const safeSummary = String(summary).replaceAll("```", "'''");
  if (isDiscord) {
    const safeJson = JSON.stringify(data || {}, null, 2).replaceAll("```", "'''").slice(0, 1800);
    payload = {
      content: safeSummary,
      embeds: [
        {
          title: `3Yiddish · ${event}`,
          description: "```json\n" + safeJson + "\n```",
          timestamp: new Date(tsNum * 1000).toISOString(),
        },
      ],
    };
  } else if (isSlack) {
    const safeJson = JSON.stringify(data || {}).replaceAll("```", "'''").slice(0, 1800);
    payload = { text: `${safeSummary}\n\`\`\`${safeJson}\`\`\`` };
  } else {
    payload = { event, timestamp: tsNum, summary, data: data || {} };
  }

  const body = JSON.stringify(payload);
  const headers = {
    "Content-Type": "application/json",
    "User-Agent": "3Yiddish-Broker/1.0",
    "X-3Yiddish-Event": event,
    "X-3Yiddish-Timestamp": ts,
  };
  // Dedicated signing secret only (encrypted KV `admin_webhook_secret` or env `ADMIN_WEBHOOK_SECRET`).
  // Never reuse root ADMIN_API_SECRET so external webhook receivers cannot gain admin authority.
  const secret = await resolveSecret(env, sql, "admin_webhook_secret");
  if (secret) {
    const sig = await hmacHex(secret, `${ts}.${body}`);
    headers["X-3Yiddish-Signature"] = `sha256=${sig}`;
  }

  if (typeof env.WEBHOOK_DISPATCH === "function") {
    const res = await env.WEBHOOK_DISPATCH({ url, event, headers, body, payload });
    const status = Number(res?.status || 200);
    const ok = status >= 200 && status < 300;
    await logDelivery(sql, { event, targetHost, statusCode: status, ok, nowSec: tsNum });
    return { sent: ok, status };
  }

  let lastStatus = 0;
  let lastErr = null;
  for (let attempt = 0; attempt < 2; attempt++) {
    if (attempt > 0) await new Promise(r => setTimeout(r, 300));
    lastErr = null;
    try {
      const resp = await fetch(url, {
        method: "POST",
        headers,
        body,
        redirect: "manual",
        signal: AbortSignal.timeout(5000),
      });
      lastStatus = resp.status;
      if (resp.ok) {
        await logDelivery(sql, { event, targetHost, statusCode: resp.status, ok: true, nowSec: tsNum });
        return { sent: true, status: resp.status };
      }
      if (resp.status >= 300 && resp.status < 400) {
        lastErr = "redirect_blocked";
        break;
      }
      if (resp.status < 500) break;
    } catch (err) {
      lastStatus = 0;
      lastErr = String(err?.message || "fetch_failed").slice(0, 120);
    }
  }
  console.error("[webhook] delivery failed", event, lastStatus);
  await logDelivery(sql, { event, targetHost, statusCode: lastStatus, ok: false, errorMsg: lastErr, nowSec: tsNum });
  return lastErr ? { sent: false, status: lastStatus, error: lastErr } : { sent: false, status: lastStatus };
}

export function enqueueAdminWebhook(ctx, env, sql, event, data, nowSec, cfg = null) {
  const run = dispatchAdminWebhook(env, sql, event, data, nowSec, cfg).catch(() => {});
  if (ctx && typeof ctx.waitUntil === "function") {
    ctx.waitUntil(run);
  }
  return run;
}
