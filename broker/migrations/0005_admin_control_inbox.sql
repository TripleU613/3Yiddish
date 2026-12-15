-- Migration 0005: Owner/agent scoped admin tokens, self-hosted user notification inbox,
-- submission disputes, and webhook delivery log.
-- Purely additive & safe to apply before/with the updated broker Worker.

CREATE TABLE IF NOT EXISTS admin_tokens (
  token_id TEXT PRIMARY KEY,
  token_hash TEXT UNIQUE NOT NULL,
  label TEXT NOT NULL,
  scopes TEXT NOT NULL,
  created_by INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER,
  last_used_at INTEGER,
  revoked_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_admin_tokens_hash ON admin_tokens(token_hash);
CREATE INDEX IF NOT EXISTS idx_admin_tokens_active ON admin_tokens(revoked_at, created_at DESC);

CREATE TABLE IF NOT EXISTS user_notifications (
  id TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(jtech_user_id),
  kind TEXT NOT NULL,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  ref_id TEXT,
  read_at INTEGER,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_notif_user_time ON user_notifications(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_notif_user_unread ON user_notifications(user_id, read_at);

CREATE TABLE IF NOT EXISTS webhook_deliveries (
  id TEXT PRIMARY KEY,
  event TEXT NOT NULL,
  target_host TEXT NOT NULL,
  status_code INTEGER NOT NULL,
  ok INTEGER NOT NULL,
  error_msg TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_webhook_deliv_time ON webhook_deliveries(created_at DESC);

ALTER TABLE zip_submissions ADD COLUMN dispute_note TEXT;
ALTER TABLE zip_submissions ADD COLUMN disputed_at INTEGER;
