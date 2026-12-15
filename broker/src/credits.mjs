// Credits pricing, atomic hold/settle/refund ledger, daily caps & Runpod burn circuit breaker.
// Every rate/cap can be overridden dynamically via the owner-only Admin API (`cfg`).

export const CREDIT_RATES = {
  STT_PER_MIN: 10,
  STT_MIN_CREDITS: 5,
  SPEECH_EN_PER_MIN: 15,
  SPEECH_EN_MIN_CREDITS: 8,
  TRANSLATE_PER_500_CHARS: 1,
  SHARING_CASHBACK_PER_MIN: 2,
  CORRECTION_REWARD: 15,
  STARTER_TL0: 30,
  STARTER_TL1: 150,
  STARTER_TL2: 300,
  DAILY_MIN_CAP_TL0: 15,
  DAILY_MIN_CAP_TL1: 60,
  TL0_UPGRADE_CORRECTIONS: 3,
  DEFAULT_DAILY_SPEND_CAP_CENTS: 500,
  EST_CENTS_PER_AUDIO_MIN: 1,
};

export function utcDayKey(nowSec) {
  const d = new Date(nowSec * 1000);
  const y = d.getUTCFullYear();
  const m = String(d.getUTCMonth() + 1).padStart(2, "0");
  const day = String(d.getUTCDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

export function effectiveDailyAudioLimitMin(user, cfg = null) {
  const upgrade = cfg ? cfg.tl0_upgrade_corrections : CREDIT_RATES.TL0_UPGRADE_CORRECTIONS;
  const tl1Cap = cfg ? cfg.daily_min_cap_tl1 : CREDIT_RATES.DAILY_MIN_CAP_TL1;
  const tl0Cap = cfg ? cfg.daily_min_cap_tl0 : CREDIT_RATES.DAILY_MIN_CAP_TL0;
  if ((user.trust_level || 0) >= 1 || (user.accepted_corrections || 0) >= upgrade) {
    return tl1Cap;
  }
  return tl0Cap;
}

export function estimateJobCredits(mode, { durationMs = 0, textLen = 0 }, cfg = null) {
  if (mode === "translate") {
    const rate = cfg ? cfg.translate_per_500_chars : CREDIT_RATES.TRANSLATE_PER_500_CHARS;
    if (rate <= 0) return 0;
    return Math.max(1, Math.ceil(Math.max(1, textLen) / 500) * rate);
  }
  const mins = Math.max(0.5, durationMs / 60000);
  if (mode === "speech_en") {
    const perMin = cfg ? cfg.speech_en_per_min : CREDIT_RATES.SPEECH_EN_PER_MIN;
    const minCr = cfg ? cfg.speech_en_min_credits : CREDIT_RATES.SPEECH_EN_MIN_CREDITS;
    return Math.max(minCr, Math.ceil(mins * perMin));
  }
  const perMin = cfg ? cfg.stt_per_min : CREDIT_RATES.STT_PER_MIN;
  const minCr = cfg ? cfg.stt_min_credits : CREDIT_RATES.STT_MIN_CREDITS;
  return Math.max(minCr, Math.ceil(mins * perMin));
}

export function estimateSharingCashback(mode, durationMs, consentSharing, privateNote, cfg = null) {
  if (!consentSharing || privateNote || mode === "translate" || durationMs < 15000) return 0;
  const rate = cfg ? cfg.sharing_cashback_per_min : CREDIT_RATES.SHARING_CASHBACK_PER_MIN;
  if (rate <= 0) return 0;
  return Math.max(1, Math.floor((durationMs / 60000) * rate));
}

export async function getSystemSetting(sql, key, fallback) {
  const row = await sql("SELECT value FROM system_kv WHERE key = ?", key).first();
  return row ? row.value : fallback;
}

export async function setSystemSetting(sql, key, value, nowSec) {
  await sql(
    "INSERT INTO system_kv(key, value, updated_at) VALUES(?,?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
    key,
    String(value),
    nowSec
  ).run();
}

export async function checkGlobalOpsGate(sql, nowSec, cfg = null) {
  const paused = cfg ? cfg.hosted_paused : (await getSystemSetting(sql, "hosted_paused", "0")) === "1";
  if (paused) {
    return {
      ok: false,
      reason: (cfg && cfg.maintenance_message) || "Hosted inference is temporarily paused.",
    };
  }
  const capCents = cfg
    ? cfg.daily_spend_cap_cents
    : Number(await getSystemSetting(sql, "daily_spend_cap_cents", String(CREDIT_RATES.DEFAULT_DAILY_SPEND_CAP_CENTS)));
  const dayKey = `daily_spend_cents_${utcDayKey(nowSec)}`;
  const spentCents = Number(await getSystemSetting(sql, dayKey, "0"));
  if (Number.isFinite(capCents) && capCents > 0 && spentCents >= capCents) {
    return { ok: false, reason: "Daily hosted capacity reached. Try again tomorrow or run locally." };
  }
  return { ok: true, capCents, spentCents, dayKey };
}

export async function recordLedgerMutation(env, sql, makeId, { userId, delta, reason, refId = null, nowSec, requireNonNegative = false }) {
  if (!Number.isInteger(delta) || delta === 0) {
    const row = await sql("SELECT balance_credits FROM users WHERE jtech_user_id = ?", userId).first();
    return { ok: true, balance: row ? row.balance_credits : 0 };
  }
  let updated;
  if (requireNonNegative && delta < 0) {
    updated = await sql(
      "UPDATE users SET balance_credits = balance_credits + ? WHERE jtech_user_id = ? AND banned_at IS NULL AND balance_credits + ? >= 0 RETURNING balance_credits",
      delta,
      userId,
      delta
    ).first();
    if (!updated) return { ok: false, balance: null };
  } else {
    updated = await sql(
      "UPDATE users SET balance_credits = balance_credits + ? WHERE jtech_user_id = ? RETURNING balance_credits",
      delta,
      userId
    ).first();
    if (!updated) return { ok: false, balance: null };
  }
  await sql(
    "INSERT INTO credit_ledger(id, user_id, delta, balance_after, reason, ref_id, created_at) VALUES(?,?,?,?,?,?,?)",
    makeId("led"),
    userId,
    delta,
    updated.balance_credits,
    reason,
    refId,
    nowSec
  ).run();
  return { ok: true, balance: updated.balance_credits };
}
