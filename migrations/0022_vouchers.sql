-- Poklon bonovi — višenamjenski vrijednosni kuponi (čl. 7.c ZPDV).
-- Model: every company of a brand issues the vouchers sold at its own
-- registers (online/B2B: the brand's online issuer); every company accepts
-- any voucher. Same-company redemption is internal; cross-company redemption
-- is settled monthly per (issuer, redeemer) pair with an issuer commission.
-- See docs/poklon-bon-plan.md §8.

CREATE TYPE voucher_status  AS ENUM ('pending', 'active', 'expired', 'lapsed', 'used', 'refunded', 'void');
CREATE TYPE voucher_tx_kind AS ENUM ('sale', 'redeem', 'redeem_reversal', 'expire', 'reactivate', 'refund', 'void');

-- Brand-level programme settings.
ALTER TABLE brands
  ADD COLUMN voucher_prefix                  text NOT NULL DEFAULT '',            -- code prefix ("SM"); '' = brand initials
  ADD COLUMN voucher_online_issuer_company_id bigint REFERENCES companies(id),  -- issuer for web / B2B / bank-transfer sales
  ADD COLUMN voucher_commission_pct          numeric(5,2) NOT NULL DEFAULT 3.00, -- issuer fee on cross-company redemptions
  ADD COLUMN voucher_commission_product_id   bigint REFERENCES products(id),     -- hidden service line for the fee eRačun
  ADD COLUMN voucher_validity_months         int NOT NULL DEFAULT 12,
  ADD COLUMN voucher_reactivation_months     int NOT NULL DEFAULT 6,
  ADD COLUMN voucher_reactivated_months      int NOT NULL DEFAULT 3,
  ADD COLUMN voucher_terms                   text NOT NULL DEFAULT '';           -- printed summary of Opći uvjeti ('' = built-in)

-- Optional per-pair overrides of the commission (contract annex).
CREATE TABLE voucher_agreements (
    id                  bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    issuer_company_id   bigint NOT NULL REFERENCES companies(id),
    redeemer_company_id bigint NOT NULL REFERENCES companies(id),
    commission_pct      numeric(5,2) NOT NULL,
    contract_ref        text NOT NULL DEFAULT '',
    valid_from          date NOT NULL,
    valid_to            date,
    UNIQUE (issuer_company_id, redeemer_company_id, valid_from)
);

-- Monthly settlement per directed pair (document NAM-n/yyyy in the issuer's series).
CREATE TABLE voucher_settlements (
    id                    bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    issuer_company_id     bigint NOT NULL REFERENCES companies(id),
    redeemer_company_id   bigint NOT NULL REFERENCES companies(id),
    period_month          date NOT NULL,                       -- first day of the month
    number                int,
    year                  int,
    display_number        text,                                -- assigned at lock
    redeemed              numeric(12,2) NOT NULL DEFAULT 0,
    reversed              numeric(12,2) NOT NULL DEFAULT 0,
    net                   numeric(12,2) NOT NULL DEFAULT 0,
    commission_pct        numeric(5,2) NOT NULL DEFAULT 0,
    commission_net        numeric(12,2) NOT NULL DEFAULT 0,
    commission_vat        numeric(12,2) NOT NULL DEFAULT 0,
    payable               numeric(12,2) NOT NULL DEFAULT 0,    -- net − commission (gross)
    status                text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'locked', 'paid')),
    commission_invoice_id bigint REFERENCES invoices(id),
    offset_settlement_id  bigint REFERENCES voucher_settlements(id), -- prijeboj with the opposite direction
    locked_at             timestamptz,
    locked_by             bigint REFERENCES users(id),
    paid_at               date,
    paid_amount           numeric(12,2),
    paid_ref              text NOT NULL DEFAULT '',
    created_at            timestamptz NOT NULL DEFAULT now(),
    CHECK (issuer_company_id <> redeemer_company_id),
    UNIQUE (issuer_company_id, redeemer_company_id, period_month)
);

CREATE TABLE vouchers (
    id                  bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    brand_id            bigint NOT NULL REFERENCES brands(id),
    issuer_company_id   bigint NOT NULL REFERENCES companies(id),   -- company of the selling register / online issuer
    number              int NOT NULL,
    year                int NOT NULL,
    display_number      text NOT NULL,                               -- "PB-17/2026" (per issuer, document_counters kind 'poklon_bon')
    code                text NOT NULL UNIQUE,                        -- canonical bearer code, no separators
    face_value          numeric(12,2) NOT NULL CHECK (face_value > 0),
    balance             numeric(12,2) NOT NULL CHECK (balance >= 0),
    status              voucher_status NOT NULL DEFAULT 'active',
    valid_until         date NOT NULL,
    reactivation_until  date NOT NULL,
    label               text NOT NULL DEFAULT '',                    -- e.g. "Hair Filler tretman" (informational)
    sold_at             timestamptz NOT NULL DEFAULT now(),
    sold_office_id      bigint REFERENCES offices(id),
    sold_register_id    bigint REFERENCES registers(id),
    sold_user_id        bigint REFERENCES users(id),
    channel             text NOT NULL DEFAULT 'pos' CHECK (channel IN ('pos', 'transfer', 'web', 'b2b')),
    payment_method      payment_method,                              -- NULL for web/B2B
    sale_token          uuid UNIQUE,                                 -- checkout-style idempotency
    b2b_invoice_id      bigint REFERENCES invoices(id),
    buyer_customer_id   bigint REFERENCES customers(id),
    buyer_name          text NOT NULL DEFAULT '',
    buyer_email         text NOT NULL DEFAULT '',
    recipient_name      text NOT NULL DEFAULT '',
    message             text NOT NULL DEFAULT '',
    email_sent_at       timestamptz,
    email_error         text,
    note                text NOT NULL DEFAULT '',
    UNIQUE (issuer_company_id, year, number)
);
CREATE INDEX idx_vouchers_brand_status ON vouchers (brand_id, status, valid_until);
CREATE INDEX idx_vouchers_issuer ON vouchers (issuer_company_id, status);
CREATE INDEX idx_vouchers_register_day ON vouchers (sold_register_id, sold_at);

-- Append-only ledger; a correction is always a new transaction.
CREATE TABLE voucher_transactions (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    voucher_id    bigint NOT NULL REFERENCES vouchers(id),
    kind          voucher_tx_kind NOT NULL,
    amount        numeric(12,2) NOT NULL,        -- sale/reactivate/redeem_reversal +, redeem/expire/refund/void −
    balance_after numeric(12,2) NOT NULL,
    company_id    bigint NOT NULL REFERENCES companies(id),   -- who booked it (the redeemer for redeem)
    office_id     bigint REFERENCES offices(id),
    register_id   bigint REFERENCES registers(id),
    user_id       bigint REFERENCES users(id),
    invoice_id    bigint REFERENCES invoices(id),  -- redeem → B2C invoice; reversal → storno invoice
    settlement_id bigint REFERENCES voucher_settlements(id),  -- NULL for internal redemptions
    note          text NOT NULL DEFAULT '',
    created_at    timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX idx_voucher_tx_voucher ON voucher_transactions (voucher_id, id);
CREATE INDEX idx_voucher_tx_settle ON voucher_transactions (company_id, created_at)
    WHERE kind IN ('redeem', 'redeem_reversal') AND settlement_id IS NULL;

-- Part of an invoice paid by a voucher (one voucher per invoice); the fiscal
-- NacinPlac becomes "O" whenever this is non-zero. Storno carries the negative.
ALTER TABLE invoices ADD COLUMN voucher_amount numeric(12,2) NOT NULL DEFAULT 0;
ALTER TABLE invoices ADD COLUMN voucher_id bigint REFERENCES vouchers(id);
