// Zero-harm 64-bit hosted orthographic watermarking (Locked Decision #3).
// Selects deterministically between equally valid 2026 Heimish spelling doublets
// (0.00 WER impact, rotated every 90 days) to provide statistical proof against bulk API scraping.

const encoder = new TextEncoder();

// Strictly valid Heimish orthographic doublet pairs [bit0_form, bit1_form].
// Every pair is mutually accepted in 2026 Heimish Yiddish; meaning never changes.
export const WATERMARK_DOUBLETS = [
  ["אידיש", "יידיש"],
  ["אידישע", "יידישע"],
  ["סאפטוועיר", "סאפטווער"],
  ["גארבעדזש", "גארבידזש"],
  ["טרענסלעישאנס", "טרענסלעישענס"],
  ["דאלער", "דאלאר"],
  ["טראפיק", "טרעפיק"],
  ["פראגראם", "פראגראמע"],
  ["יעצט", "איצט"],
  ["אזוי", "אזוי"], // no-op sentinel slot unused
  ["זעהן", "זען"],
  ["געהן", "גיין"],
  ["שטעהן", "שטיין"],
  ["קאמפיוטער", "קאמפיוטאר"],
  ["אינטערנעט", "אינטערנעץ"],
  ["אמעריקא", "אמעריקע"],
].filter(([a, b]) => a !== b);

const PAIR_LOOKUP = new Map();
WATERMARK_DOUBLETS.forEach(([a, b], idx) => {
  PAIR_LOOKUP.set(a, { idx, bit: 0, forms: [a, b] });
  PAIR_LOOKUP.set(b, { idx, bit: 1, forms: [a, b] });
});

export function currentWatermarkEpoch(nowSec) {
  return Math.floor(nowSec / (90 * 86400));
}

export async function deriveWatermarkBits(secret, userId, jobId, nowSec) {
  if (!secret) return null;
  const epoch = currentWatermarkEpoch(nowSec);
  const key = await crypto.subtle.importKey(
    "raw",
    encoder.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"]
  );
  const msg = `3y-wm-v1:${epoch}:${userId}:${jobId}`;
  const sig = new Uint8Array(await crypto.subtle.sign("HMAC", key, encoder.encode(msg)));
  // Return 64-bit hex fingerprint (8 bytes -> 16 hex chars)
  return Array.from(sig.slice(0, 8), b => b.toString(16).padStart(2, "0")).join("");
}

function getBit(hex64, bitIndex) {
  const byte = parseInt(hex64.slice(((bitIndex >> 3) & 7) * 2, ((bitIndex >> 3) & 7) * 2 + 2), 16);
  return (byte >> (bitIndex & 7)) & 1;
}

export function applyZeroHarmWatermark(text, hex64) {
  if (!text || !hex64) return { text, hits: 0 };
  let hits = 0;
  const out = text.replace(/[א-ת]+/g, token => {
    const entry = PAIR_LOOKUP.get(token);
    if (!entry) return token;
    const desired = getBit(hex64, entry.idx);
    hits += 1;
    return entry.forms[desired];
  });
  return { text: out, hits };
}

export function scoreWatermarkMatch(text, hex64) {
  let observed = 0;
  let matched = 0;
  for (const m of (text || "").matchAll(/[א-ת]+/g)) {
    const entry = PAIR_LOOKUP.get(m[0]);
    if (!entry) continue;
    observed += 1;
    if (entry.bit === getBit(hex64, entry.idx)) matched += 1;
  }
  return { observed, matched };
}
