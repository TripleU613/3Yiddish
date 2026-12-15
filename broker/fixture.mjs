import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { readFileSync } from "node:fs";
import { createHash, createHmac, randomBytes } from "node:crypto";
import worker from "./worker.mjs";

export function fixture(extraEnv = {}) {
  const db = new DatabaseSync(":memory:");
  db.exec(readFileSync(new URL("./schema.sql", import.meta.url), "utf8"));
  db.exec(readFileSync(new URL("./migrations/0002_ledger_audit.sql", import.meta.url), "utf8"));
  db.exec(readFileSync(new URL("./migrations/0003_phase1_hosted.sql", import.meta.url), "utf8"));
  db.exec(readFileSync(new URL("./migrations/0004_launch_security.sql", import.meta.url), "utf8"));
  db.exec(readFileSync(new URL("./migrations/0005_admin_control_inbox.sql", import.meta.url), "utf8"));
  const secret = randomBytes(32).toString("hex");
  const r2Store = new Map();
  const toBytes = v =>
    v instanceof Uint8Array ? v : v instanceof ArrayBuffer ? new Uint8Array(v) : new TextEncoder().encode(String(v));
  const makeBucket = prefix => ({
    put: async (key, val) => { r2Store.set(`${prefix}:${key}`, val); },
    head: async key => {
      const v = r2Store.get(`${prefix}:${key}`);
      if (!v) return null;
      const bytes = toBytes(v);
      return { size: bytes.byteLength, httpEtag: `"etag-${bytes.byteLength}"` };
    },
    get: async (key, opts = {}) => {
      const v = r2Store.get(`${prefix}:${key}`);
      if (!v) return null;
      const bytes = toBytes(v);
      if (opts && opts.range && typeof opts.range.offset === "number") {
        const slice = bytes.subarray(opts.range.offset, opts.range.offset + opts.range.length);
        return { body: slice, size: slice.byteLength, httpEtag: `"etag-${bytes.byteLength}"` };
      }
      return { body: bytes, size: bytes.byteLength, httpEtag: `"etag-${bytes.byteLength}"` };
    },
    delete: async key => { r2Store.delete(`${prefix}:${key}`); },
  });
  const env = {
    JTECH_SSO_SECRET: secret,
    DB: {
      prepare(query) {
        const stmt = db.prepare(query);
        const isQuery = /^\s*(SELECT|WITH|PRAGMA)\b/i.test(query) || /\bRETURNING\b/i.test(query);
        return {
          bind: (...args) => ({
            _isQuery: isQuery,
            run: () => stmt.run(...args),
            first: () => stmt.get(...args),
            all: () => ({ results: stmt.all(...args) }),
          }),
        };
      },
      batch: statements =>
        statements.map(s => (s._isQuery ? { ...s.all(), success: true } : { results: [], success: true, meta: s.run() })),
    },
    R2_EPHEMERAL: makeBucket("eph"),
    R2_CONTRIBUTE: makeBucket("con"),
    R2_QUARANTINE: makeBucket("qua"),
    R2_MODELS: makeBucket("mod"),
    ...extraEnv,
  };
  const call = (route, data, token, opts = {}) => {
    const method = opts.method || (data !== undefined ? "POST" : "GET");
    const extraHeaders = opts.headers || {};
    const isForm = typeof FormData !== "undefined" && data instanceof FormData;
    const isRaw = data instanceof Uint8Array || data instanceof ArrayBuffer;
    const reqHeaders = {
      ...(isForm || isRaw ? {} : { "Content-Type": "application/json" }),
      ...(token ? { Authorization: "Bearer " + token } : {}),
      ...extraHeaders,
    };
    const body = data === undefined ? undefined : isForm || isRaw ? data : JSON.stringify(data);
    return worker.fetch(new Request("https://yiddish.tripleu.org/api/v1/" + route, { method, headers: reqHeaders, body }), env, opts.ctx);
  };
  const sign = text => createHmac("sha256", secret).update(text).digest("hex");
  const state = randomBytes(16).toString("hex"), verifier = randomBytes(32).toString("hex");
  const challenge = createHash("sha256").update(verifier).digest("hex");
  const start = (platform, return_to) =>
    call("auth/jtech/start?" + new URLSearchParams({ state, challenge, platform, return_to }));
  const forumReturn = (res, user = { external_id: "42", username: "Fixture" }) => {
    assert.equal(res.status, 302);
    assert.equal(res.headers.get("cache-control"), "no-store");
    const url = new URL(res.headers.get("location"));
    assert.equal(url.origin + url.pathname, "https://jtechforums.org/session/sso_provider");
    const initial = url.searchParams.get("sso");
    assert.equal(url.searchParams.get("sig"), sign(initial));
    const params = new URLSearchParams(atob(initial));
    assert.equal(params.get("return_sso_url"), "https://yiddish.tripleu.org/api/v1/auth/jtech/callback");
    const sso = btoa(new URLSearchParams({ nonce: params.get("nonce"), ...user }).toString());
    return "auth/jtech/callback?" + new URLSearchParams({ sso, sig: sign(sso) });
  };
  const callback = async (platform, target, user) => forumReturn(await start(platform, target), user);
  const signIn = async (platform = "desktop", user = { external_id: "42", username: "Fixture" }) => {
    const target = platform === "android" ? "threeyiddish://auth/callback" : "http://127.0.0.1:49152/callback";
    const reply = await call(await callback(platform, target, user));
    const code = new URL(reply.headers.get("location")).searchParams.get("code");
    const ex = await (await call("auth/exchange", { platform, state, verifier, code })).json();
    return ex;
  };
  return { db, call, start, callback, signIn, state, verifier, forumReturn, env, r2Store };
}
