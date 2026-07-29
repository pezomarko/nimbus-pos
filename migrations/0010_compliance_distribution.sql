-- Fiskalizacija 2.0 compliance + distribution (warehouse, transfers,
-- documents, purchase costs). See docs/gap-analiza-2026-07.md.

-- ==== P0: compliance ========================================================

-- KPD 2025 classification: every eRačun line must carry one from 1.1.2026.
ALTER TABLE products ADD COLUMN kpd text NOT NULL DEFAULT '';
-- Unit of measure, printed on documents and mapped to a UBL unitCode.
ALTER TABLE products ADD COLUMN unit text NOT NULL DEFAULT 'kom';
-- Nabavna cijena (net, no VAT): cost side for margins and knjiga popisa.
-- Updated automatically from the latest goods receipt (primka).
ALTER TABLE products ADD COLUMN purchase_price numeric(12,2);
-- Namjena (D-003): retail products are sold at the POS and stock-tracked;
-- salon products are working consumables (never offered at the POS).
ALTER TABLE products ADD COLUMN purpose text NOT NULL DEFAULT 'both'
    CHECK (purpose IN ('retail', 'salon', 'both'));

-- Napojnica: outside the invoice total (not part of ZKI), reported to CIS
-- via the Napojnica element, shown on the receipt and the register report.
ALTER TABLE invoices ADD COLUMN tip_amount numeric(12,2) NOT NULL DEFAULT 0;
ALTER TABLE invoices ADD COLUMN tip_method payment_method;
-- Cash tender (uplaćeno) — informational, prints Uplaćeno/Povrat on the receipt.
ALTER TABLE invoices ADD COLUMN tendered numeric(12,2);
-- One-time token from the cart render: a re-submitted checkout (double tap,
-- retry after timeout) finds the existing invoice instead of minting another.
ALTER TABLE invoices ADD COLUMN checkout_token uuid;
CREATE UNIQUE INDEX idx_invoices_checkout_token ON invoices (checkout_token)
    WHERE checkout_token IS NOT NULL;
-- eIzvještavanje: date the invoice was collected (naplata reporting, B2B).
ALTER TABLE invoices ADD COLUMN paid_at date;
-- B2B (veleprodajni) invoices are fiscalized through eRačun, not CIS.
ALTER TABLE invoices ADD COLUMN is_b2b boolean NOT NULL DEFAULT false;

-- Certificate expiry, parsed from the PKCS#12 at upload (warned in admin).
ALTER TABLE companies ADD COLUMN fiscal_cert_not_after timestamptz;
-- Blagajnički maksimum: warn when drawer cash exceeds this (0 = off).
ALTER TABLE companies ADD COLUMN cash_max numeric(12,2) NOT NULL DEFAULT 0;
-- Send the eRačun automatically when a B2B invoice is issued.
ALTER TABLE companies ADD COLUMN einvoice_auto boolean NOT NULL DEFAULT true;

-- Incoming eRačun inbox, pulled from the ePoslovanje account per company.
CREATE TABLE einvoice_inbox (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id  bigint NOT NULL REFERENCES companies(id),
    edoc_id     bigint NOT NULL,          -- ePoslovanje document id
    sender_name text NOT NULL DEFAULT '',
    sender_oib  text NOT NULL DEFAULT '',
    doc_number  text NOT NULL DEFAULT '',
    issued_on   date,
    amount      numeric(12,2),
    status      text NOT NULL DEFAULT '',
    fetched_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (company_id, edoc_id)
);

-- ==== P1: warehouse, transfers, documents ===================================

-- The central warehouse is an office flagged as such: no POS sales, but it
-- is offered as the source for internal restocking orders.
ALTER TABLE offices ADD COLUMN is_warehouse boolean NOT NULL DEFAULT false;

-- Internal orders: goods come from another office of the brand instead of an
-- external supplier. Delivery then also decrements the source and, when the
-- source belongs to a different legal entity, issues the B2B invoice (D-001).
ALTER TABLE orders ADD COLUMN source_office_id bigint REFERENCES offices(id);
ALTER TABLE orders ADD COLUMN invoice_id bigint REFERENCES invoices(id);

-- Net purchase cost per line, captured at goods receipt (primka).
ALTER TABLE order_items ADD COLUMN unit_cost numeric(12,2);

ALTER TYPE stock_movement_kind ADD VALUE IF NOT EXISTS 'transfer_out';
ALTER TYPE stock_movement_kind ADD VALUE IF NOT EXISTS 'transfer_in';
ALTER TYPE stock_movement_kind ADD VALUE IF NOT EXISTS 'inventory';

-- Robni dokumenti: primka (supplier receipt), otpremnica (delivery note,
-- cross-company), međuskladišnica (same-company transfer), inventura.
-- Printable as HTML / PDF A4 / 80mm thermal.
CREATE TABLE stock_docs (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind           text NOT NULL
        CHECK (kind IN ('primka', 'otpremnica', 'medjuskladisnica', 'inventura')),
    number         int NOT NULL,
    year           int NOT NULL,
    display_number text NOT NULL,                 -- "PRI-3/2026"
    company_id     bigint NOT NULL REFERENCES companies(id),  -- issuing entity
    from_office_id bigint REFERENCES offices(id),
    to_office_id   bigint REFERENCES offices(id),
    supplier_id    bigint REFERENCES suppliers(id),
    order_id       bigint REFERENCES orders(id),
    invoice_id     bigint REFERENCES invoices(id),            -- B2B račun uz otpremnicu
    note           text NOT NULL DEFAULT '',
    created_by     bigint REFERENCES users(id),
    created_at     timestamptz NOT NULL DEFAULT now(),
    UNIQUE (company_id, kind, year, number)
);
CREATE INDEX idx_stock_docs_company ON stock_docs (company_id, id DESC);

CREATE TABLE stock_doc_items (
    id           bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    doc_id       bigint NOT NULL REFERENCES stock_docs(id) ON DELETE CASCADE,
    product_id   bigint REFERENCES products(id),
    name         text NOT NULL,                   -- snapshot
    unit         text NOT NULL DEFAULT 'kom',
    quantity     numeric(12,3) NOT NULL,
    unit_cost    numeric(12,2),                   -- net (primka/kalkulacija)
    unit_price   numeric(12,2),                   -- gross retail (knjiga popisa)
    vat_rate     numeric(5,2),
    expected_qty numeric(12,3)                    -- inventura: knjižno stanje
);
CREATE INDEX idx_stock_doc_items ON stock_doc_items (doc_id);

-- Atomic per-company/kind/year numbering, same pattern as invoice_counters.
CREATE TABLE document_counters (
    company_id  bigint NOT NULL REFERENCES companies(id),
    kind        text NOT NULL,
    year        int NOT NULL,
    last_number int NOT NULL DEFAULT 0,
    PRIMARY KEY (company_id, kind, year)
);
