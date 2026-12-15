# 3Yiddish Hosted Broker (`yiddish.tripleu.org`)

The Cloudflare Worker at `yiddish.tripleu.org` (`three-yiddish-login`) handles
JTech Forums DiscourseConnect auth, device session rotation, double-entry
credits, hosted inference dispatch, 64-bit zero-harm watermarking, community
contributions, opt-in telemetry, public rankings, and the double-gated
admin API. Its D1 database is `three-yiddish-login` (`DB` binding).
The separate contribution relay at `3yiddish.tripleu.org` is untouched.

## Local checks

Use Node 26 (or 22.13+) and the project's pinned Cloudflare CLI (`cf 1.0.0`,
`--profile default`).

```sh
cd broker
npm ci
npm test
cargo test --locked --manifest-path ../apps/Cargo.toml -p three-yiddish-client --lib -- --include-ignored
npm run build
```

- `npm run build` performs `cf deploy --dry-run` only (zero live changes).
- `npm test` runs 17 synthetic in-memory SQLite + mock-R2 + mock-Runpod suites
  covering all native login flows, 60s token rotation overlap, TL0/TL1/TL2+ starter
  credits (`30`/`150`/`300`) & daily caps, STT hold/settle/refund, HMAC ephemeral
  audio fetch, zero-harm watermarking, Private Note zero-retention, 2-of-3 consensus
  & canary anti-farming, 250 MiB SigV4 R2 ZIP uploads, opt-in diagnostics/withdrawal,
  double-gated admin APIs, private owner-only gate, opt-in public rankings,
  low-latency live chunk fast path, and JTech-gated private R2 model downloads.
- `native-test.mjs` leaves `STARTER_CREDITS` unset (`0` starter balance) so the
  existing Rust `native_login_against_worker` test stays 100% green.

## Operations & Pre-Deploy Checklist

Confirm explicit Usher approval before running live D1 migrations, creating R2
buckets, or running `cf deploy`.

1. **D1 Migrations (non-destructive, ordered):**
   - `migrations/0002_ledger_audit.sql` *(applied live Dec 13, 2026)*: additive
     `credit_ledger` + `admin_audit_log` tables only.
   - `migrations/0003_phase1_hosted.sql` *(applied live Dec 13, 2026 alongside
     private owner-only Worker rollout)*: alters `users` and `auth_sessions` and
     adds `jobs`, `contribute_*`, `zip_submissions`, `telemetry_events`,
     `bench_*`, and `system_kv`.
2. **Private Preview Gate (`PRIVATE_ALLOWED_JTECH_USER_IDS`):**
   - When set (currently `"43"` in `cloudflare.config.ts`), public rankings
     return `404`, non-owner JTech logins are rejected `403` before creating any
     `users` or `auth_codes` row, and non-owner bearer tokens return `401`.
   - Unconfigured inference fails closed with `503` and **zero credit charge**.
   - Leave `ADMIN_JTECH_USER_IDS` unset until Cloudflare Access is configured on
     `/api/v1/admin/*`.
3. **R2 Buckets & Bindings:**
   - `R2_EPHEMERAL` (`3yiddish-ephemeral`, **live Dec 13, 2026**, `EEUR`, 24h
     expiry lifecycle rule): ephemeral STT uploads fetched by Runpod via
     single-job HMAC-signed `/api/v1/internal/ephemeral/{job_id}` URLs (zero R2
     keys on Runpod) and deleted immediately on completion or failure.
   - `R2_CONTRIBUTE` (`3yiddish-contribute`, deferred until public launch):
     anonymized opt-in clips & corrections audio.
   - `R2_QUARANTINE_BUCKET` (`3yiddish-quarantine`, deferred until public
     launch): presigned PUT target for user ZIPs (`<= 250 MiB`), scanned on
     a trusted private scanner host via `scanner/zip_scanner.py` before admin review.
4. **Worker Secrets & Vars (never commit, log, or print):**
   - `JTECH_SSO_SECRET` (live — DiscourseConnect provider secret)
   - `RUNPOD_ENDPOINT_ID` (live Worker Secret — scale-to-zero v4 `AMPERE_16` endpoint)
   - `RUNPOD_API_KEY` (live Worker Secret — Runpod Serverless API key)
   - `POD_INFERENCE_URL` (live Worker Secret — always-warm GPU Pod HTTPS URL)
   - `POD_API_KEY` (live Worker Secret — bearer token for `POST /v1/infer` on the hot Pod)
   - `EPHEMERAL_FETCH_SECRET` (live Worker Secret — 256-bit HMAC key for internal audio fetch & model download signing)
   - `WATERMARK_SECRET` (live Worker Secret — 256-bit HMAC key for 64-bit zero-harm watermark)
   - `MODEL_SIGN_SECRET` (optional Worker Secret — dedicated HMAC key for `/api/v1/models/v4/file`; defaults to `EPHEMERAL_FETCH_SECRET`)
   - `ADMIN_JTECH_USER_IDS` (unset until CF Access is enabled on `/api/v1/admin/*`)
   - `STARTER_CREDITS` (unset while private owner-only preview is active)
   - `SCANNER_SECRET`, `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID`,
     `R2_SECRET_ACCESS_KEY`, `R2_QUARANTINE_BUCKET` (for ZIP uploads/scanner)
5. **Cloudflare Access:** Protect `/api/v1/admin/*` and `/admin*` so Cloudflare
   injects `cf-access-authenticated-user-email`.
6. Keep request URL logging off; never log redirect URLs, callback queries, or
   bearer tokens.

## Frozen API Contract (`/api/v1/*`)

### Phase 0 / Existing Native Contract (100% preserved)

- `GET /api/v1/auth/jtech/start` & `GET /api/v1/auth/jtech/callback` —
  DiscourseConnect broker for `cli`, `desktop`, `android`, `web`. Nonces expire
  in 5 min, codes in 60 s, sessions in 30 d of inactivity.
- `POST /api/v1/auth/exchange` — `{platform, state, verifier, code, device_label?}`
  → `200 {token: "3y_tok_...", session_id, expires_at}` (backward compatible).
- `POST /api/v1/auth/revoke` — revokes current bearer session → `204`.
- `GET /api/v1/credits` → `200 {jtech_username, balance_credits}`.
- `POST /api/v1/transcribe`:
  - JSON `{mode: "translate", direction: "yi-en"|"en-yi", text, private_note?}`
    (`1 cr / 500 chars`, sync `200 {status: "completed", job_id, text}`).
  - Multipart `file` (`<= 25 MiB`), `mode="stt"|"speech_en"`, optional
    `duration_ms`, optional `private_note="1"|"true"`. Holds credits (`10 cr/min`
    STT min `5`, `15 cr/min` Speech→EN min `8`), returns `202 {status: "queued", job_id}`.
  - Status codes: `401` expired, `402` low credits, `413` >25 MiB, `429` daily
    audio cap (`TL0` `15 min/day`, auto-upgrades to `60 min/day` after `3`
    accepted corrections; `TL>=1` `60 min/day`), `503` ops pause / `$5/day`
    Runpod circuit breaker / Runpod unavailable (full refund).
- `POST /api/v1/live/chunk` (Bearer, multipart `file <= 2 MiB`, `mode="stt"|"speech_en"|"speech_yi"`,
  `final="true"|"false"`, optional `duration_ms`) — low-latency Hosted Live Captions /
  Live Reader fast path straight to the always-warm GPU Pod (1 single D1 batch roundtrip
  before GPU, non-blocking `ctx.waitUntil` post-GPU billing/audit, zero R2 writes, zero D1
  transcript retention). Supports Yiddish STT (`stt`), spoken Yiddish→English (`speech_en`,
  returning clean English in `text` plus `yiddish_text` separately for smooth live captions),
  and spoken English→Yiddish (`speech_yi`). Returns `200 {status: "completed", job_id, mode, final, text, yiddish_text?, skipped?, audio_ms, words, credits_charged, balance_credits}`.
  First 3 rolling previews between finals cost `0 cr` (anti-abuse `1 cr` on extra
  consecutive previews); stale previews dropped by the Pod return `200 {skipped: true, text: "", credits_charged: 0}`;
  committed finals bill proportionally (`10 cr/min` STT, `15 cr/min` Speech→EN, `1 cr` min per
  final chunk — no 5-credit floor). Fails closed `503` (zero charge) when the hot GPU Pod is paused.
- `GET /api/v1/models/latest` (Bearer) → `200 {version, model_id, filename, bytes, sha256, download_url, expires_at}` —
  JTech-gated local model download manifest backed by private R2 bucket `3yiddish-models`
  (`$0` egress). Enforces active JTech Forums session, optional `system_kv.model_downloads_paused`
  kill switch (`503`), optional `system_kv.model_download_min_tl` trust-level floor (`403`),
  and per-user 30-day download cap (`5` grants / 30d, `429`). Audits grants to `telemetry_events`
  (`kind='model_download'`) and issues a 30-minute signed `download_url` (either direct SigV4 R2
  GET URL if S3 keys are configured, or HMAC-signed `GET/HEAD /api/v1/models/v4/file?uid=...&exp=...&sig=...`
  with full HTTP `Range` / `206 Partial Content` resume support).
- `GET /api/v1/jobs/{job_id}` → `200 {status: "queued"|"running"|"completed"|"failed"|"cancelled", job_id, text?, words?, segments?, audio_ms?}`.
  On completion: settles actual duration (refunding excess hold), applies `+2 cr/min`
  sharing cashback if opted in and not Private Note, applies 64-bit zero-harm
  watermark on Yiddish text, and deletes ephemeral R2 audio immediately.
  On `failed`/`cancelled`: automatic full credit refund + ephemeral audio delete.
- `GET /api/v1/contribute/next` → `200 {clip_id, text, duration_ms}` (`404` if empty, `403` if frozen).
- `GET /api/v1/contribute/clips/{clip_id}/audio` → binary `audio/wav` (blocks own clips).
- `POST /api/v1/contribute/correct` — `{clip_id, text, dwell_ms?}` → `200 {status: "pending"}`
  (2-of-3 consensus awards `+15 cr`; canary accuracy `<70%` after `>=4` freezes earning;
  returns `"pending"` uniformly so canaries have no timing/response oracle).
- `POST /api/v1/contribute/upload-url` — `{filename, bytes, user_note?}` (`<= 250 MiB`,
  `.zip`) → `200 {submission_id, upload_url}` (SigV4 presigned R2 PUT, 20 min TTL,
  fixed `Content-Length` + `Content-Type: application/zip`, no bearer/redirects).
- `POST /api/v1/contribute/finalize` — `{submission_id}` → `200 {status: "review", submission_id}`.

### Frozen Phase 4 Additions (Native Client + Vue 3 Frontend)

- **Token rotation & multi-device sessions:**
  - `POST /api/v1/auth/refresh` (Bearer) → `200 {token, session_id, expires_at}`.
    The previous token remains accepted for **60 seconds** (`rotated_grace_until`)
    for in-flight requests, and cannot be rotated again (`401`).
  - `GET /api/v1/auth/sessions` → `200 {sessions: [{session_id, platform, device_label, created_at, last_used_at, ip_country, is_current}]}`.
  - `DELETE /api/v1/auth/sessions/{session_id}` → `204`.
  - `POST /api/v1/auth/revoke-all` → `204` (invalidates all sessions including current).
- **Ledger & opt-in preferences (both telemetry consents strictly default OFF):**
  - `GET /api/v1/credits/ledger` → `200 {jtech_username, balance_credits, trust_level, daily_audio_limit_min, preferences: {leaderboard_opt_in, display_name, consent_diagnostics, consent_model_sharing}, entries: [{id, delta, balance_after, reason, ref_id, created_at}]}`.
  - `PATCH /api/v1/account/preferences` — partial `{leaderboard_opt_in?, display_name?, consent_diagnostics?, consent_model_sharing?}` → `200 {leaderboard_opt_in, display_name, consent_diagnostics, consent_model_sharing}`.
  - `DELETE /api/v1/account/telemetry` → `204` (sets both consents OFF, purges
    `telemetry_events`, and deletes the user's open `contribute_clips` from both
    D1 and `R2_CONTRIBUTE`).
- **Private Note & opt-in telemetry:**
  - Passing `private_note: true` (or `"1"`) on `POST /api/v1/transcribe`
    overrides `consent_model_sharing`, skips cashback and `R2_CONTRIBUTE`
    queuing, stores `result_json = NULL` in D1 (delivered once upon completion),
    and blocks derived `POST /api/v1/telemetry/sample` calls with `403`.
  - `POST /api/v1/telemetry/diagnostics` — requires `consent_diagnostics === true`
    (`403` otherwise); rejects any forbidden key (`path`, `filepath`, `file_path`,
    `audio`, `audio_bytes`, `transcript`, `text`, `token`, `secret`, `email`),
    local filesystem paths, or strings `>512` chars (`400`) → `204`.
  - `POST /api/v1/telemetry/sample` — requires `consent_model_sharing === true`
    and non-Private-Note `{job_id?, note?}` (`403` otherwise) → `204`.

### Public Vue 3 Rankings (Zero PII, No Auth Required)

- `GET /api/v1/rankings/contributors?window=all|month|week` →
  `200 {window, contributors: [{rank, display_name, points, tier_badge, accepted_clips_count, approved_zip_minutes}]}`
  (opt-in only; never exposes `jtech_user_id`, email, or credit balance).
- `GET /api/v1/rankings/benchmark` →
  `200 {metric: "WW/100 v2", sealed_clips, public_threshold_clips: 150, public_threshold_speakers: 20, runs: [...]}`.

### Double-Gated Admin API (`/api/v1/admin/*`)

Requires **both** `cf-access-authenticated-user-email` (Cloudflare Access) **and**
a bearer session whose numeric `jtech_user_id` is in `ADMIN_JTECH_USER_IDS`.
Every admin action appends an immutable row to `admin_audit_log`.

- `GET /api/v1/admin/uploads?status=review|approved|rejected` → `200 {uploads: [...]}`
- `POST /api/v1/admin/uploads/{submission_id}/approve` — `{credits: 100..10000, clean_minutes?, note?}` → `200 {status: "approved", submission_id, credits_awarded, balance_after}`
- `POST /api/v1/admin/uploads/{submission_id}/reject` — `{reason?}` → `200 {status: "rejected", submission_id}`
- `POST /api/v1/admin/benchmark/seal` — `{clip_id, slice, gold_text, acceptable_variants?}` → `200 {status: "sealed", clip_id}`
- `POST /api/v1/admin/users/{jtech_user_id}/adjust` — `{delta?, reason?, dispute?, earning_frozen?, banned?}` → `200 {status: "ok", user_id, balance_credits}`
- `GET /api/v1/admin/ops` & `POST /api/v1/admin/ops` — `{hosted_paused?, daily_spend_cap_cents?}`
- `GET /api/v1/admin/audit-log` → `200 {entries: [...]}`
