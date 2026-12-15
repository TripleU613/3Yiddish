-- Migration 0003: Phase 1 Hosted Product remainder (apply ONLY with Phase 1 Worker deploy!).
-- WARNING: Alters auth_sessions (adds session_id/device_label/timestamps/grace) which requires
-- the Phase 1 worker.mjs (explicit column lists); do NOT apply while Phase 0 (5612463) is live.

ALTER TABLE users ADD COLUMN trust_level INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN role TEXT NOT NULL DEFAULT 'user';
ALTER TABLE users ADD COLUMN leaderboard_opt_in INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN display_name TEXT;
ALTER TABLE users ADD COLUMN consent_diagnostics INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN consent_model_sharing INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN accepted_corrections INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN canary_seen INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN canary_passed INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN earning_frozen INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN starter_granted INTEGER NOT NULL DEFAULT 0;

ALTER TABLE auth_sessions ADD COLUMN session_id TEXT;
ALTER TABLE auth_sessions ADD COLUMN device_label TEXT;
ALTER TABLE auth_sessions ADD COLUMN created_at INTEGER;
ALTER TABLE auth_sessions ADD COLUMN last_used_at INTEGER;
ALTER TABLE auth_sessions ADD COLUMN ip_country TEXT;
ALTER TABLE auth_sessions ADD COLUMN rotated_grace_until INTEGER;

CREATE INDEX IF NOT EXISTS idx_sessions_user ON auth_sessions(user_id);
CREATE INDEX IF NOT EXISTS idx_sessions_sid ON auth_sessions(session_id);

CREATE TABLE IF NOT EXISTS jobs (
  job_id TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(jtech_user_id),
  mode TEXT NOT NULL,
  direction TEXT,
  status TEXT NOT NULL,
  credits_held INTEGER NOT NULL DEFAULT 0,
  credits_final INTEGER NOT NULL DEFAULT 0,
  duration_ms INTEGER NOT NULL DEFAULT 0,
  private_note INTEGER NOT NULL DEFAULT 0,
  watermark_bits TEXT,
  runpod_job_id TEXT,
  r2_audio_key TEXT,
  result_json TEXT,
  error_msg TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_jobs_user_time ON jobs(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS contribute_clips (
  clip_id TEXT PRIMARY KEY,
  source_user_id INTEGER,
  source_job_id TEXT,
  r2_audio_key TEXT NOT NULL,
  draft_text TEXT NOT NULL,
  duration_ms INTEGER NOT NULL DEFAULT 0,
  is_canary INTEGER NOT NULL DEFAULT 0,
  canary_gold_text TEXT,
  pool TEXT NOT NULL DEFAULT 'train_pool',
  status TEXT NOT NULL DEFAULT 'open',
  consensus_text TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_clips_status_pool ON contribute_clips(status, pool);

CREATE TABLE IF NOT EXISTS contribute_corrections (
  id TEXT PRIMARY KEY,
  clip_id TEXT NOT NULL REFERENCES contribute_clips(clip_id),
  user_id INTEGER NOT NULL REFERENCES users(jtech_user_id),
  corrected_text TEXT NOT NULL,
  dwell_ms INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'pending',
  credits_awarded INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  UNIQUE(clip_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_corr_clip ON contribute_corrections(clip_id);
CREATE INDEX IF NOT EXISTS idx_corr_user_time ON contribute_corrections(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS zip_submissions (
  submission_id TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(jtech_user_id),
  filename TEXT NOT NULL,
  bytes INTEGER NOT NULL,
  user_note TEXT NOT NULL DEFAULT '',
  r2_key TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'uploading',
  scan_status TEXT NOT NULL DEFAULT 'pending',
  scan_summary_json TEXT,
  credits_awarded INTEGER NOT NULL DEFAULT 0,
  approved_clean_minutes INTEGER NOT NULL DEFAULT 0,
  admin_note TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_zips_status ON zip_submissions(status, created_at DESC);

CREATE TABLE IF NOT EXISTS telemetry_events (
  id TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(jtech_user_id),
  kind TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  r2_key TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_telemetry_user ON telemetry_events(user_id, kind);

CREATE TABLE IF NOT EXISTS bench_sealed (
  clip_id TEXT PRIMARY KEY REFERENCES contribute_clips(clip_id),
  slice TEXT NOT NULL,
  gold_text TEXT NOT NULL,
  acceptable_variants_json TEXT NOT NULL DEFAULT '[]',
  sealed_by INTEGER NOT NULL,
  sealed_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS bench_runs (
  id TEXT PRIMARY KEY,
  model_name TEXT NOT NULL,
  ww100 REAL NOT NULL,
  ci95 REAL NOT NULL,
  conversational REAL,
  lk REAL,
  fast_yinglish REAL,
  silence_fp REAL,
  hosted_or_local TEXT NOT NULL,
  clips_count INTEGER NOT NULL,
  speakers_count INTEGER NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS system_kv (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);
