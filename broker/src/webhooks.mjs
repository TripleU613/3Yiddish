// Non-blocking, HMAC-SHA256 signed admin webhook dispatcher for 3Yiddish.
// Supports generic JSON HTTP receivers (coding agents, Hermes, n8n, custom servers)
// as well as native Discord and Slack incoming webhooks.
// Never sends user audio bytes, full transcripts, bearer tokens, or secrets.

import { getSystemSetting } from "./credits.mjs";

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
  if (!raw || typeof raw !== "string") return false;
  try {
    const u = new URL(raw.trim());
    if (u.protocol === "https:") return Boolean(u.hostname);
    if (u.protocol === "http:" && (u.hostname === "127.0.0.1" || u.hostname === "localhost")) return true;
    return false;
  } catch {
    return false;
  }
}

function summarizeEvent(event, data) {
  switch (event) {
    case "upload.finalized": {
      const dupSuffix = data.duplicate_of ? ` (DUPLICATE of ${data.duplicate_of})` : "";
      return `[3Yiddish] New ZIP upload ready for review: ${data.filename} (${Math.round((data.bytes || 0) / 1024)} KiB) from @${data.jtech_username || data.user_id} — id=${data.submission_id}${dupSuffix}`;
    }
    case "upload.link_submitted":
      return `[3Yiddish] New link submission ready for review: ${data.filename || data.source_url} from @${data.jtech_username || data.user_id} — id=${data.submission_id}`;
    case "upload.scanned":
      return `[3Yiddish] ZIP scan finished (${data.scan_status}) for submission ${data.submission_id}`;
    case "clip.shared":
      return `[3Yiddish] New opt-in audio clip queued (${Math.round((data.duration_ms || 0) / 1000)}s, pool=${data.pool}) — clip_id=${data.clip_id}`;
    case "clip.consensus":
      return `[3Yiddish] Clip ${data.clip_id} reached consensus (${data.agreed_count} reviewers)`;
    case "user.canary_frozen":
      return `[3Yiddish] User @${data.jtech_username || data.user_id} auto-frozen on canary accuracy (${data.canary_passed}/${data.canary_seen})`;
    case "model.downloaded":
      return `[3Yiddish] Model ${data.version} download granted to @${data.jtech_username || data.user_id} (TL${data.trust_level}, ${data.grants_30d}/5 in 30d)`;
    case "ops.spend_cap_hit":
      return `[3Yiddish] ALERT: Daily spend cap hit (${data.spent_cents}/${data.cap_cents} cents on ${data.utc_day})`;
    case "admin.test":
      return `[3Yiddish] Admin webhook test event OK (${data.actor || "admin"})`;
    default:
      return `[3Yiddish] ${event}`;
  }
}

export async function resolveWebhookUrl(env, sql) {
  if (sql) {
    const kvUrl = await getSystemSetting(sql, "admin_webhook_url", "");
    if (isValidWebhookUrl(kvUrl)) return kvUrl.trim();
  }
  if (isValidWebhookUrl(env.ADMIN_WEBHOOK_URL)) return env.ADMIN_WEBHOOK_URL.trim();
  return "";
}

export async function dispatchAdminWebhook(env, sql, event, data, nowSec) {
  const url = await resolveWebhookUrl(env, sql);
  if (!url) return { sent: false, reason: "not_configured" };

  const ts = String(nowSec || Math.floor(Date.now() / 1000));
  const summary = summarizeEvent(event, data || {});
  const isDiscord = /^https:\/\/(discord\.com|discordapp\.com|canary\.discord\.com|ptb\.discord\.com)\/api\/webhooks\//i.test(url);
  const isSlack = /^https:\/\/hooks\.slack\.com\/services\//i.test(url);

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
          timestamp: new Date(Number(ts) * 1000).toISOString(),
        },
      ],
    };
  } else if (isSlack) {
    const safeJson = JSON.stringify(data || {}).replaceAll("```", "'''").slice(0, 1800);
    payload = {
      text: `${safeSummary}\n\`\`\`${safeJson}\`\`\``,
    };
  } else {
    payload = {
      event,
      timestamp: Number(ts),
      summary,
      data: data || {},
    };
  }

  const body = JSON.stringify(payload);
  const headers = {
    "Content-Type": "application/json",
    "User-Agent": "3Yiddish-Broker/1.0",
    "X-3Yiddish-Event": event,
    "X-3Yiddish-Timestamp": ts,
  };
  const secret = env.ADMIN_WEBHOOK_SECRET || env.ADMIN_API_SECRET || "";
  if (secret) {
    const sig = await hmacHex(secret, `${ts}.${body}`);
    headers["X-3Yiddish-Signature"] = `sha256=${sig}`;
  }

  if (typeof env.WEBHOOK_DISPATCH === "function") {
    const res = await env.WEBHOOK_DISPATCH({ url, event, headers, body, payload });
    return { sent: true, status: Number(res?.status || 200) };
  }

  let lastStatus = 0;
  let lastErr = null;
  for (let attempt = 0; attempt < 2; attempt++) {
    if (attempt > 0) {
      await new Promise(r => setTimeout(r, 300));
    }
    lastErr = null;
    try {
      const resp = await fetch(url, {
        method: "POST",
        headers,
        body,
        signal: AbortSignal.timeout(5000),
      });
      lastStatus = resp.status;
      if (resp.ok) {
        return { sent: true, status: resp.status };
      }
      if (resp.status < 500) {
        console.error("[webhook] delivery failed", event, resp.status);
        return { sent: false, status: resp.status };
      }
    } catch (err) {
      lastStatus = 0;
      lastErr = String(err?.message || "fetch_failed").slice(0, 120);
    }
  }
  console.error("[webhook] delivery failed", event, lastStatus);
  return lastErr
    ? { sent: false, status: 0, error: lastErr }
    : { sent: false, status: lastStatus };
}

export function enqueueAdminWebhook(ctx, env, sql, event, data, nowSec) {
  const run = dispatchAdminWebhook(env, sql, event, data, nowSec).catch(() => {});
  if (ctx && typeof ctx.waitUntil === "function") {
    ctx.waitUntil(run);
  }
  return run;
}
