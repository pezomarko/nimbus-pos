-- Indefinite sessions (13.9.2026): the cookie no longer expires, so revocation
-- is per request. Bumping session_epoch signs every device of that account out
-- (done automatically on password change).
ALTER TABLE users ADD COLUMN IF NOT EXISTS session_epoch integer NOT NULL DEFAULT 0;
