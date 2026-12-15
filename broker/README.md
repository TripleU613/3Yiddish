# 3Yiddish Hosted Broker (`3yiddish.tripleu.org`)

The Cloudflare Worker at `3yiddish.tripleu.org` (`three-yiddish-login`) handles
JTech Forums DiscourseConnect auth, device session rotation, double-entry
credits, hosted inference dispatch, 64-bit zero-harm watermarking, community
contributions, opt-in telemetry, public rankings, and the agent-ready
admin API & webhooks. Its D1 database is `three-yiddish-login` (`DB` binding).

- Legacy `yiddish.tripleu.org` stays attached for backward-compatible `/api/v1/*`
  calls and the JTech DiscourseConnect callback (`SSO_CALLBACK_ORIGIN`,
  defaulting to `https://yiddish.tripleu.org` until `3yiddish.tripleu.org` is
  added to JTech Forums `discourse_connect_provider_secrets`), while browser
  visits `301`-redirect to `https://3yiddish.tripleu.org`.
- Legacy local-sharing `POST /send` and `POST /log` forward internally to the
  untouched `3yiddish-contribute` Worker via the `RELAY` Service Binding.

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
- `npm test` runs 19 synthetic in-memory SQLite + mock-R2 + mock-Runpod suites
  covering all native login flows, 60s token rotation overlap, TL0/TL1/TL2+ starter
  credits (`30`/`150`/`300`) & daily caps, STT hold/settle/refund, HMAC ephemeral
  audio fetch, zero-harm watermarking, Private Note zero-retention, 2-of-3 consensus
  & canary anti-farming, 250 MiB SigV4 & native R2 ZIP uploads, opt-in diagnostics/withdrawal,
  agent-ready Admin API + media review + HMAC-signed webhooks, private owner-only gate,
  opt-in public rankings, low-latency live chunk fast path, and JTech-gated private R2
  model downloads.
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
   - `migrations/0004_launch_security.sql` *(additive launch security & dedupe)*:
     adds `rate_limits` and `known_media_hashes`, `signup_ip_hash` on `users`,
     `audio_sha256` on `contribute_clips`, `ip_hash` on `contribute_corrections`,
     and `kind`, `source_url`, `content_sha256`, `duplicate_of`,
     `user_notified_at` on `zip_submissions`.
   - `migrations/0005_admin_control_inbox.sql` *(additive control plane & inbox)*:
     adds `admin_tokens` (SHA-256 hashed scoped `3y_agt_*` agent keys),
     `user_notifications` (self-hosted user inbox), `webhook_deliveries` (last
     200 delivery outcomes), and `dispute_note` / `disputed_at` on `zip_submissions`.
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
   - `R2_CONTRIBUTE` (`3yiddish-contribute`, **live**, `ENAM`): anonymized
     opt-in shared audio clips & community review audio.
   - `R2_QUARANTINE` (`3yiddish-quarantine`, **live**, `ENAM`): user ZIP upload
     quarantine (supports both native HMAC-signed `PUT /api/v1/contribute/upload/{id}`
     and optional SigV4 presigned R2 PUT), scanned via `scanner/zip_scanner.py`
     or reviewed directly by agents via `/api/v1/admin/uploads/{id}/download`.
4. **Worker Secrets & Vars (never commit, log, or print):**
   - `JTECH_SSO_SECRET` (live — DiscourseConnect provider secret)
   - `RUNPOD_ENDPOINT_ID` (live Worker Secret — scale-to-zero v4 `AMPERE_16` endpoint)
   - `RUNPOD_API_KEY` (live Worker Secret — Runpod Serverless API key)
   - `POD_INFERENCE_URL` (live Worker Secret — always-warm GPU Pod HTTPS URL)
   - `POD_API_KEY` (live Worker Secret — bearer token for `POST /v1/infer` on the hot Pod)
   - `EPHEMERAL_FETCH_SECRET` (live Worker Secret — 256-bit HMAC key for internal audio fetch, model download & ZIP upload signing)
   - `WATERMARK_SECRET` (live Worker Secret — 256-bit HMAC key for 64-bit zero-harm watermark)
   - `MODEL_SIGN_SECRET` (optional Worker Secret — dedicated HMAC key for `/api/v1/models/v4/file`; defaults to `EPHEMERAL_FETCH_SECRET`)
   - `ADMIN_JTECH_USER_IDS` (live Worker Secret — numeric JTech admin IDs)
   - `CF_ACCESS_ENABLED` (Worker Var/Secret — set `"1"` when Cloudflare Access protects `/api/v1/admin/*`; otherwise spoofed `cf-access-authenticated-user-email` headers are ignored)
   - `ADMIN_API_SECRET` (live Worker Secret — 256-bit `X-Admin-Key` for headless ops agents & webhook signing)
   - `JTECH_API_KEY` & `JTECH_API_USERNAME` (optional Worker Secrets — enable JTech Forums Discourse PM notifications on submission review and `POST /api/v1/admin/users/{id}/notify`)
   - `ADMIN_WEBHOOK_URL` (optional Worker Secret or runtime `system_kv.admin_webhook_url` — HTTPS receiver, Discord, or Slack webhook)
   - `ADMIN_WEBHOOK_SECRET` (optional Worker Secret — dedicated HMAC key for `X-3Yiddish-Signature`; defaults to `ADMIN_API_SECRET`)
   - `STARTER_CREDITS` (unset while private owner-only preview is active; set `"1"` at launch)
   - `SCANNER_SECRET`, `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID`,
     `R2_SECRET_ACCESS_KEY`, `R2_QUARANTINE_BUCKET` (optional for direct SigV4 ZIP uploads / external scanner)
5. **Cloudflare Access:** Protect `/api/v1/admin/*` and `/admin*` so Cloudflare
   injects `cf-access-authenticated-user-email`, and set `CF_ACCESS_ENABLED=1`
   on the Worker so only Access-protected deployments trust that header.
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
- `POST /api/v1/contribute/link` — `{source_url, filename?, user_note?}` → `200 {status: "review", submission_id, duplicate_of?}` (public `https://` media link submission, normalized & deduplicated without server-side fetching).
- `GET /api/v1/contribute/submissions` — list the signed-in user's ZIP & link submissions and review statuses.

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

### Agent-Ready Admin API & Signed Webhooks (`/api/v1/admin/*`)

Accepts either:
1. Signed-in JTech admin Bearer session (`jtech_user_id` in `ADMIN_JTECH_USER_IDS`) + ((`CF_ACCESS_ENABLED=1` and `cf-access-authenticated-user-email`) OR `X-Admin-Key: <ADMIN_API_SECRET>`), or
2. Headless ops agent header `X-Admin-Key: <ADMIN_API_SECRET>` (constant-time SHA-256 check) + optional `X-Admin-Actor: <name>` for immutable `admin_audit_log` attribution.

Use `broker/scripts/3y-admin.py` (CLI wrapper using `X-Admin-Key`) for agent triage, upload/clip review, dedupe checks, and clip exports.

- **Observability, Triage & Users:**
  - `GET /api/v1/admin/overview` — 1-call live snapshot (users, 24h jobs/audio minutes, 24h credits, uploads, clips, model downloads, ops switches & webhook status).
  - `GET /api/v1/admin/inbox` — 1-call agent triage feed (`security_notice` untrusted-input warning, `pending_uploads`, `pending_clips`, `frozen_users`, 24h diagnostics & model download counts).
  - `GET /api/v1/admin/telemetry?kind=&limit=100` — inspect `telemetry_events` joined with `users.jtech_username` and parsed `payload`.
  - `GET /api/v1/admin/users?q=<query>&limit=50` & `GET /api/v1/admin/users/{id}` — search users & inspect full dossier (profile, ledger, jobs, uploads, sessions).
  - `POST /api/v1/admin/users/{id}/adjust` — `{delta?, reason?, dispute?, earning_frozen?, banned?}` → `200`.
  - `POST /api/v1/admin/users/{id}/notify` — `{title, message}` → sends an optional JTech Forums PM via `JTECH_API_KEY`/`JTECH_API_USERNAME` and audits `notify_user`.
  - `GET /api/v1/admin/jobs?status=&mode=&user_id=&limit=50` — recent hosted job metadata (respects Private Note zero-retention).
- **Uploaded Media, Dedupe & Clip Review:**
  - `GET /api/v1/admin/uploads?status=review|uploading|approved|rejected|all&kind=zip|link` & `GET /api/v1/admin/uploads/{id}` — list & inspect ZIP and link submissions (`kind`, `source_url`, `content_sha256`, `duplicate_of`, `user_notified_at`, `r2_present`, parsed `scan_summary`).
  - `GET /api/v1/admin/uploads/{id}/download` — stream quarantined ZIP archive directly from `R2_QUARANTINE` (returns `400` for link submissions).
  - `POST /api/v1/admin/uploads/{id}/approve` (`{credits: 100..10000, clean_minutes?, note?, delete_quarantine?, notify?}`) & `POST /api/v1/admin/uploads/{id}/reject` (`{reason?, delete_quarantine?: true, notify?}`) — registers approved content/entry hashes in `known_media_hashes` and sends an optional JTech PM unless `notify: false`.
  - `POST /api/v1/admin/dedupe/check` (`{hashes?, urls?}`) & `POST /api/v1/admin/dedupe/register` (`{items: [{sha256, source_type, source_ref}]}`) — batch media hash & canonicalized URL deduplication against `known_media_hashes`, `zip_submissions`, and `contribute_clips`.
  - `GET /api/v1/admin/clips?status=open|consensus|sealed|rejected|all`, `GET /api/v1/admin/clips/{id}`, `GET /api/v1/admin/clips/{id}/audio` — inspect & stream opt-in shared audio clips and community corrections directly from `R2_CONTRIBUTE`.
  - `GET /api/v1/admin/export/clips?status=consensus&since=0&limit=500` — incremental training manifest ordered ascending by `created_at` (`text = consensus_text || draft_text`).
  - `POST /api/v1/admin/clips/{id}/review` — `{action: "approve"|"reject"|"make_canary", gold_text?, seal_slice?, acceptable_variants?, reward_credits?, delete_audio?}`.
  - `POST /api/v1/admin/clips/seed` — multipart upload to seed new review clips or gold canaries into `R2_CONTRIBUTE`.
  - `POST /api/v1/admin/benchmark/seal` — `{clip_id, slice, gold_text, acceptable_variants?}` → `200`.
- **Ops Switches, Webhooks & Audit:**
  - `GET /api/v1/admin/ops` & `POST /api/v1/admin/ops` — `{hosted_paused?, daily_spend_cap_cents?, model_downloads_paused?, model_download_min_tl?, upload_min_tl?, admin_webhook_url?}` (also reports `jtech_pm_configured`).
  - `POST /api/v1/admin/webhooks/test` — sends a signed `admin.test` webhook immediately.
  - `GET /api/v1/admin/audit-log?limit=200` — immutable audit trail of all admin/agent actions.
- **Signed Webhook Events (`X-3Yiddish-Event`, `X-3Yiddish-Timestamp`, `X-3Yiddish-Signature: sha256=...` when `admin_webhook_secret` is set):**
  Non-blocking `ctx.waitUntil` delivery (public `https://` only, redirects blocked, last 200 outcomes stored in `webhook_deliveries`, inspectable via `GET /api/v1/admin/webhooks/deliveries`; root `ADMIN_API_SECRET` is never reused for webhook signing) on `upload.finalized`, `upload.link_submitted`, `upload.disputed`, `upload.scanned`, `clip.shared`, `clip.consensus`, `user.canary_frozen`, `model.downloaded`, `ops.spend_cap_hit`, and `admin.test`.
- **Owner-Only Control Plane (requires root `ADMIN_API_SECRET` or verified admin session — never a `3y_agt_*` agent token):**
  - `GET/PATCH /api/v1/admin/config` & `POST /api/v1/admin/config/reset` — live runtime settings with fail-closed env defaults (`private_mode`, `private_allowed_user_ids`, `rankings_public`, `admin_allowed_ips` stored hashed with self-lockout guard, `sso_callback_origin`, `starter_credits_enabled`, `starter_tl0..2`, all kill switches, pricing/rewards, caps/rate limits, trust-level gates, `inference_backend`, `model_*`, `admin_webhook_url`, `admin_webhook_events`, `jtech_pm_enabled`, `jtech_pm_username`, `site_status_banner`, `maintenance_message`, `app_releases_json`).
  - `GET/PUT/DELETE /api/v1/admin/secrets` — AES-256-GCM encrypted-at-rest secrets (`jtech_api_key`, `admin_webhook_secret`, `scanner_secret`, `pod_api_key`, `pod_inference_url`, `runpod_api_key`, `runpod_endpoint_id`, `model_sign_secret`). Never returns plaintext; root secrets (`ADMIN_API_SECRET`, `JTECH_SSO_SECRET`, `EPHEMERAL_FETCH_SECRET`, `WATERMARK_SECRET`) stay strictly in Cloudflare Worker Secrets.
  - `GET/POST/DELETE /api/v1/admin/tokens` — mint, list, and revoke scoped `3y_agt_*` agent keys (`read`, `triage`, `clips`, `notify`, `ops`, `maintenance`).
  - `POST /api/v1/admin/broadcast`, `POST /api/v1/admin/users/{id}/revoke-sessions`, `GET /api/v1/admin/health?live=1`, `POST /api/v1/admin/uploads/{id}/scan`, and `POST /api/v1/admin/maintenance/cleanup`.
- **Self-Hosted User Inbox, Status & Disputes (no external forum key required):**
  - `GET /api/v1/status` — public non-sensitive runtime status (minimal when `private_mode=true`).
  - `GET /api/v1/notifications`, `POST /api/v1/notifications/{id}/read`, `POST /api/v1/notifications/read-all`, `DELETE /api/v1/notifications`.
  - `POST /api/v1/contribute/submissions/{id}/dispute` — single appeal note on a rejected submission (surfaces in `admin/inbox.disputed_uploads`).
  - `GET /api/v1/account/export` — user metadata export (zero raw audio/tokens/IPs).
- **Automated Scanner Worker (`broker/scripts/3y-scanner-daemon.py`):**
  Mint a scoped token once (`3y-admin.py token-create scanner --scopes read,triage,maintenance --ttl-days 90`) and run on cron or a systemd user timer:
  ```sh
  THREE_YIDDISH_ADMIN_KEY="3y_agt_..." python3 broker/scripts/3y-scanner-daemon.py --once --cleanup
  ```
