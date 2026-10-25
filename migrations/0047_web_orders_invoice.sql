-- Web shop sales get their fiscal receipt automatically at payment: a card
-- payment is cash-like under the fiscalization law, so the receipt is issued
-- the moment Stripe confirms the charge, not at hand-over. It is issued by
-- the brand's online seller (brands.voucher_online_issuer_company_id — the
-- Stripe account owner) on a dedicated register that is its own business
-- premises (internet sales, e.g. WSHP/1), by a system operator with no OIB
-- of its own — fiscalization then reports the company OIB as OibOper, the
-- rule for sales without a human operator (self-service, internet).
ALTER TABLE web_orders ADD COLUMN invoice_id bigint REFERENCES invoices(id);
ALTER TABLE web_orders ADD COLUMN invoice_error text;           -- last failure to issue it
-- Buyer asked for an R1 invoice: the business goes on the receipt as the customer.
ALTER TABLE web_orders ADD COLUMN company_name    text NOT NULL DEFAULT '';
ALTER TABLE web_orders ADD COLUMN company_oib     text NOT NULL DEFAULT '';
ALTER TABLE web_orders ADD COLUMN company_address text NOT NULL DEFAULT '';
CREATE INDEX idx_web_orders_invoice ON web_orders (invoice_id) WHERE invoice_id IS NOT NULL;

ALTER TABLE brands ADD COLUMN webshop_register_id bigint REFERENCES registers(id);
ALTER TABLE brands ADD COLUMN webshop_user_id     bigint REFERENCES users(id);

-- System operator per brand that sells online (cannot log in: inactive, no password).
INSERT INTO users (username, password_hash, display_name, role, active, brand_id)
SELECT 'webshop-' || b.id, '!', 'Web shop', 'cashier', false, b.id
FROM brands b
WHERE b.voucher_online_issuer_company_id IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM users u WHERE u.username = 'webshop-' || b.id);
UPDATE brands b SET webshop_user_id = u.id
FROM users u WHERE u.username = 'webshop-' || b.id AND b.webshop_user_id IS NULL;

-- The register: lowest active device at the online seller's "WSHP" premises
-- (the archive device 99 is never a sales register).
UPDATE brands b SET webshop_register_id = (
    SELECT r.id FROM registers r JOIN offices o ON o.id = r.office_id
    WHERE o.company_id = b.voucher_online_issuer_company_id AND o.premises_code = 'WSHP'
      AND o.active AND r.active AND r.device_code < 99
    ORDER BY r.device_code LIMIT 1)
WHERE b.webshop_register_id IS NULL;
