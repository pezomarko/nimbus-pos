-- Reklamacije / servis: a device a customer hands in (hairdryer, straightener…).
-- Any salon of the brand may take it in, whichever company sold it; the customer
-- gets a signed "Potvrda o primitku reklamacije" (ZZP čl. 10: written confirmation,
-- answer within 15 days, records kept one year). Numbered per receiving company
-- and year (document_counters kind 'reklamacija', "REK-3/2026").
CREATE TABLE IF NOT EXISTS service_tickets (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    brand_id        bigint NOT NULL REFERENCES brands(id),
    company_id      bigint NOT NULL REFERENCES companies(id),
    office_id       bigint NOT NULL REFERENCES offices(id),
    number          int    NOT NULL,
    year            int    NOT NULL,
    display_number  text   NOT NULL,
    product_id      bigint REFERENCES products(id),
    product_name    text   NOT NULL,
    serial_no       text   NOT NULL DEFAULT '',
    receipt_ref     text   NOT NULL DEFAULT '',  -- receipt number + selling salon, as typed
    purchased_on    date,
    customer_name   text   NOT NULL,
    customer_phone  text   NOT NULL DEFAULT '',
    customer_email  text   NOT NULL DEFAULT '',
    fault           text   NOT NULL,
    condition       text   NOT NULL DEFAULT '',  -- visible damage, accessories handed in
    swapped         boolean NOT NULL DEFAULT false, -- replaced with a new unit on the spot
    status          text   NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'closed')),
    outcome         text   NOT NULL DEFAULT '',
    closed_at       timestamptz,
    closed_by       bigint REFERENCES users(id),
    created_by      bigint REFERENCES users(id),
    created_at      timestamptz NOT NULL DEFAULT now(),
    UNIQUE (company_id, year, number)
);
CREATE INDEX IF NOT EXISTS idx_service_tickets_brand ON service_tickets(brand_id, id DESC);
