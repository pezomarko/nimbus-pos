-- Day close: the cashier counts the drawer; the difference against the
-- expected amount is recorded (never silently "fixed").
CREATE TABLE register_closings (
    id          bigserial PRIMARY KEY,
    register_id bigint NOT NULL REFERENCES registers(id),
    day         date NOT NULL,
    expected    numeric(12,2) NOT NULL,
    counted     numeric(12,2) NOT NULL,
    note        text NOT NULL DEFAULT '',
    user_id     bigint NOT NULL REFERENCES users(id),
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (register_id, day)
);
-- Free-text customer notes (colour formulas, preferences, allergies).
ALTER TABLE customers ADD COLUMN note text NOT NULL DEFAULT '';
