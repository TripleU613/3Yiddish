-- Migration 0004: Launch anti-abuse, rate limiting, media deduplication,
-- link submissions, and user notification tracking.
-- Purely additive & safe to apply before/with the updated broker Worker.

CREATE TABLE IF NOT EXISTS rate_limits (
  key TEXT PRIMARY KEY,
  count INTEGER NOT NULL,
  reset_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_rate_limits_reset ON rate_limits(reset_at);

CREATE TABLE IF NOT EXISTS known_media_hashes (
  sha256 TEXT PRIMARY KEY,
  source_type TEXT NOT NULL, -- 'zip' | 'zip_entry' | 'clip' | 'link'
  source_ref TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_known_media_type ON known_media_hashes(source_type, created_at DESC);

ALTER TABLE users ADD COLUMN signup_ip_hash TEXT;
ALTER TABLE contribute_clips ADD COLUMN audio_sha256 TEXT;
ALTER TABLE contribute_corrections ADD COLUMN ip_hash TEXT;
ALTER TABLE zip_submissions ADD COLUMN kind TEXT NOT NULL DEFAULT 'zip';
ALTER TABLE zip_submissions ADD COLUMN source_url TEXT;
ALTER TABLE zip_submissions ADD COLUMN content_sha256 TEXT;
ALTER TABLE zip_submissions ADD COLUMN duplicate_of TEXT;
ALTER TABLE zip_submissions ADD COLUMN user_notified_at INTEGER;

CREATE INDEX IF NOT EXISTS idx_users_signup_ip ON users(signup_ip_hash);
CREATE INDEX IF NOT EXISTS idx_clips_sha ON contribute_clips(audio_sha256);
CREATE INDEX IF NOT EXISTS idx_zips_sha ON zip_submissions(content_sha256);
CREATE INDEX IF NOT EXISTS idx_zips_user_status ON zip_submissions(user_id, status, created_at DESC);
