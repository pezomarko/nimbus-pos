-- Fiskalizacija 2.0: eRačun (eInvoice) via the ePoslovanje.hr intermediary.
-- Tracks the intermediary's document id and delivery status per invoice.

ALTER TABLE invoices ADD COLUMN einvoice_id bigint;
ALTER TABLE invoices ADD COLUMN einvoice_status text;
ALTER TABLE invoices ADD COLUMN einvoice_sent_at timestamptz;
ALTER TABLE invoices ADD COLUMN einvoice_error text;

-- ePoslovanje accounts are per legal entity (OIB). The .env key
-- EPOSLOVANJE_API_KEY is the default; a company can override it here
-- when multiple legal entities each have their own account.
ALTER TABLE companies ADD COLUMN eposlovanje_api_key text;
