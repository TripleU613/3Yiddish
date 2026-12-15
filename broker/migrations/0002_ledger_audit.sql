-- Migration 0002: Phase-0-compatible additive ledger & audit log tables.
-- Safe to apply while Phase 0 login Worker (5612463) is live: does NOT alter
-- auth_sessions or users columns (preserves positional INSERT INTO auth_sessions VALUES (?,?,?,?)).

CREATE TABLE IF NOT EXISTS credit_ledger (
  id TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(jtech_user_id),
  delta INTEGER NOT NULL,
  balance_after INTEGER NOT NULL,
  reason TEXT NOT NULL,
  ref_id TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ledger_user_time ON credit_ledger(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS admin_audit_log (
  id TEXT PRIMARY KEY,
  admin_jtech_user_id INTEGER NOT NULL,
  action TEXT NOT NULL,
  target_type TEXT NOT NULL,
  target_id TEXT NOT NULL,
  detail_json TEXT,
  ip_hash TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_time ON admin_audit_log(created_at DESC);
