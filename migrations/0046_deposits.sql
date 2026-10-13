-- Predujmovi (avansi / polozi): money taken before a service (e.g. 100 € at
-- an extensions consultation). A deposit is VAT-able when received (Zakon o
-- PDV-u čl. 30), so it is sold on a normal fiscal receipt ("račun za
-- predujam") and later deducted on the service receipt as a negative line
-- that references that receipt. One row = one deposit, used at most once;
-- a deposit larger than the service splits: the used part stays on this row,
-- the remainder becomes a fresh open row (parent_id).
CREATE TABLE deposits (
    id               bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    brand_id         bigint NOT NULL REFERENCES brands(id),
    company_id       bigint NOT NULL REFERENCES companies(id),
    customer_id      bigint NOT NULL REFERENCES customers(id),
    invoice_id       bigint NOT NULL REFERENCES invoices(id),      -- the deposit receipt
    amount           numeric(12,2) NOT NULL CHECK (amount > 0),
    vat_rate         numeric(5,2) NOT NULL DEFAULT 25,
    purpose          text NOT NULL DEFAULT '',                      -- "Ekstenzije", free text
    status           text NOT NULL DEFAULT 'open'
                     CHECK (status IN ('open', 'used', 'forfeited', 'refunded')),
    used_invoice_id  bigint REFERENCES invoices(id),                -- the service receipt
    used_at          timestamptz,
    closed_by        bigint REFERENCES users(id),
    closed_note      text NOT NULL DEFAULT '',
    parent_id        bigint REFERENCES deposits(id),                -- remainder split off this one
    expires_on       date,
    created_at       timestamptz NOT NULL DEFAULT now(),
    created_by       bigint NOT NULL REFERENCES users(id)
);
CREATE INDEX idx_deposits_customer_open ON deposits (customer_id) WHERE status = 'open';
CREATE INDEX idx_deposits_invoice ON deposits (invoice_id);
CREATE INDEX idx_deposits_used_invoice ON deposits (used_invoice_id) WHERE used_invoice_id IS NOT NULL;

-- Both legs of a deposit are marked on the receipt lines: the +amount line on
-- the deposit receipt and the −amount deduction line on the service receipt.
-- Reports keep them out of "usluge/proizvodi" and show them as Predujmovi.
ALTER TABLE invoice_items ADD COLUMN deposit_id bigint REFERENCES deposits(id);
CREATE INDEX idx_invoice_items_deposit ON invoice_items (deposit_id) WHERE deposit_id IS NOT NULL;
