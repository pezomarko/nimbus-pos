-- Napojnica is reported to CIS with its own message (NapojnicaZahtjev) after
-- the receipt's JIR, within 2 days of the receipt date (spec v2.5+ §2.3).
-- Track that confirmation separately from the receipt's fiscalization, and
-- remember when a tip was added after the sale.
ALTER TABLE invoices
    ADD COLUMN IF NOT EXISTS tip_fiscalized_at timestamptz,
    ADD COLUMN IF NOT EXISTS tip_error         text,
    ADD COLUMN IF NOT EXISTS tip_attempts      int NOT NULL DEFAULT 0,
    ADD COLUMN IF NOT EXISTS tip_added_at      timestamptz;
CREATE INDEX IF NOT EXISTS idx_invoices_tip_pending
    ON invoices (id) WHERE tip_amount <> 0 AND tip_fiscalized_at IS NULL;
