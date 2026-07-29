-- Operator switching no longer asks for a secret: the register itself holds an
-- authenticated device session, and the switch only changes whose name/OIB the
-- receipts carry. Drop the per-user PIN entirely.
ALTER TABLE users DROP COLUMN pin_hash;
