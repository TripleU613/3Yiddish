CREATE TABLE IF NOT EXISTS users (
  jtech_user_id INTEGER PRIMARY KEY,
  jtech_username TEXT NOT NULL,
  balance_credits INTEGER NOT NULL DEFAULT 0,
  banned_at INTEGER,
  created_at INTEGER NOT NULL,
  last_login_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS auth_nonces (
  nonce TEXT PRIMARY KEY, state TEXT NOT NULL, challenge TEXT NOT NULL,
  platform TEXT NOT NULL, return_to TEXT NOT NULL, expires INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS auth_codes (
  digest TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(jtech_user_id),
  state TEXT NOT NULL, challenge TEXT NOT NULL, platform TEXT NOT NULL, expires INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS auth_sessions (
  digest TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(jtech_user_id),
  platform TEXT NOT NULL, expires INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS nonce_expiry ON auth_nonces(expires);
CREATE INDEX IF NOT EXISTS code_expiry ON auth_codes(expires);
CREATE INDEX IF NOT EXISTS session_expiry ON auth_sessions(expires);
