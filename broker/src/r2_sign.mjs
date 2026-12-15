// Zero-dependency WebCrypto AWS SigV4 presigned PUT URL generator for Cloudflare R2.
// Supports fixed-length application/zip uploads (<= 250 MiB, 20-min window, no bearer/redirects).

const encoder = new TextEncoder();
const hex = buf => Array.from(new Uint8Array(buf), b => b.toString(16).padStart(2, "0")).join("");

async function sha256Hex(str) {
  return hex(await crypto.subtle.digest("SHA-256", encoder.encode(str)));
}

async function hmac(keyBytes, msg) {
  const k = await crypto.subtle.importKey("raw", keyBytes, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return new Uint8Array(await crypto.subtle.sign("HMAC", k, encoder.encode(msg)));
}

function encodeRfc3986(str) {
  return encodeURIComponent(str).replace(/[!'()*]/g, c => "%" + c.charCodeAt(0).toString(16).toUpperCase());
}

export async function createPresignedR2PutUrl(env, { objectKey, contentType = "application/zip", contentLength, expiresInSec = 1200, nowSec }) {
  const accountId = env.R2_ACCOUNT_ID;
  const accessKeyId = env.R2_ACCESS_KEY_ID;
  const secretKey = env.R2_SECRET_ACCESS_KEY;
  const bucket = env.R2_QUARANTINE_BUCKET;

  if (!accountId || !accessKeyId || !secretKey || !bucket) {
    if (env.ALLOW_TEST_UPLOAD_STUB === "1") {
      return `https://storage.invalid/${encodeURI(objectKey)}?expires=${nowSec + expiresInSec}`;
    }
    return null;
  }

  const host = `${accountId}.r2.cloudflarestorage.com`;
  const d = new Date(nowSec * 1000);
  const amzDate = d.toISOString().replace(/[:-]|\.\d{3}/g, "");
  const dateStamp = amzDate.slice(0, 8);
  const region = "auto";
  const service = "s3";
  const credentialScope = `${dateStamp}/${region}/${service}/aws4_request`;
  const canonicalUri = "/" + [bucket, ...objectKey.split("/")].map(encodeRfc3986).join("/");

  const signedHeadersList = ["content-length", "content-type", "host"];
  const signedHeaders = signedHeadersList.join(";");
  const queryParams = [
    ["X-Amz-Algorithm", "AWS4-HMAC-SHA256"],
    ["X-Amz-Credential", `${accessKeyId}/${credentialScope}`],
    ["X-Amz-Date", amzDate],
    ["X-Amz-Expires", String(expiresInSec)],
    ["X-Amz-SignedHeaders", signedHeaders],
  ];
  const canonicalQuery = queryParams.map(([k, v]) => `${encodeRfc3986(k)}=${encodeRfc3986(v)}`).join("&");
  const canonicalHeaders =
    `content-length:${contentLength}\n` +
    `content-type:${contentType}\n` +
    `host:${host}\n`;
  const canonicalRequest = [
    "PUT",
    canonicalUri,
    canonicalQuery,
    canonicalHeaders,
    signedHeaders,
    "UNSIGNED-PAYLOAD",
  ].join("\n");

  const stringToSign = [
    "AWS4-HMAC-SHA256",
    amzDate,
    credentialScope,
    await sha256Hex(canonicalRequest),
  ].join("\n");

  const kDate = await hmac(encoder.encode("AWS4" + secretKey), dateStamp);
  const kRegion = await hmac(kDate, region);
  const kService = await hmac(kRegion, service);
  const kSigning = await hmac(kService, "aws4_request");
  const signature = hex(await hmac(kSigning, stringToSign));

  return `https://${host}${canonicalUri}?${canonicalQuery}&X-Amz-Signature=${signature}`;
}

export async function createPresignedR2GetUrl(env, { bucket, objectKey, expiresInSec = 1800, nowSec }) {
  const accountId = env.R2_ACCOUNT_ID;
  const accessKeyId = env.R2_MODELS_ACCESS_KEY_ID || env.R2_ACCESS_KEY_ID;
  const secretKey = env.R2_MODELS_SECRET_ACCESS_KEY || env.R2_SECRET_ACCESS_KEY;
  if (!accountId || !accessKeyId || !secretKey || !bucket) return null;

  const host = `${accountId}.r2.cloudflarestorage.com`;
  const d = new Date(nowSec * 1000);
  const amzDate = d.toISOString().replace(/[:-]|\.\d{3}/g, "");
  const dateStamp = amzDate.slice(0, 8);
  const region = "auto";
  const service = "s3";
  const credentialScope = `${dateStamp}/${region}/${service}/aws4_request`;
  const canonicalUri = "/" + [bucket, ...objectKey.split("/")].map(encodeRfc3986).join("/");

  const signedHeaders = "host";
  const queryParams = [
    ["X-Amz-Algorithm", "AWS4-HMAC-SHA256"],
    ["X-Amz-Credential", `${accessKeyId}/${credentialScope}`],
    ["X-Amz-Date", amzDate],
    ["X-Amz-Expires", String(expiresInSec)],
    ["X-Amz-SignedHeaders", signedHeaders],
  ];
  const canonicalQuery = queryParams.map(([k, v]) => `${encodeRfc3986(k)}=${encodeRfc3986(v)}`).join("&");
  const canonicalHeaders = `host:${host}\n`;
  const canonicalRequest = [
    "GET",
    canonicalUri,
    canonicalQuery,
    canonicalHeaders,
    signedHeaders,
    "UNSIGNED-PAYLOAD",
  ].join("\n");

  const stringToSign = [
    "AWS4-HMAC-SHA256",
    amzDate,
    credentialScope,
    await sha256Hex(canonicalRequest),
  ].join("\n");

  const kDate = await hmac(encoder.encode("AWS4" + secretKey), dateStamp);
  const kRegion = await hmac(kDate, region);
  const kService = await hmac(kRegion, service);
  const kSigning = await hmac(kService, "aws4_request");
  const signature = hex(await hmac(kSigning, stringToSign));

  return `https://${host}${canonicalUri}?${canonicalQuery}&X-Amz-Signature=${signature}`;
}
