-- Nimbus POS — initial schema.
-- Design notes vs. the legacy system:
--  * users are separated from customers (legacy overloaded Customer for both)
--  * cash registers are first-class (legacy hardcoded device codes "1"/"4")
--  * invoice numbers come from an atomic per-register-per-year counter
--    (legacy used count(*)+1 — racy under concurrency)
--  * VAT rate lives on the product (legacy hardcoded 25%)
--  * fiscalization has a retry queue with NakDost (legacy silently dropped JIR)

CREATE TYPE user_role AS ENUM ('admin', 'owner', 'manager', 'cashier', 'accountant');
CREATE TYPE payment_method AS ENUM ('cash', 'card', 'transfer', 'cheque', 'other');
CREATE TYPE order_status AS ENUM ('draft', 'ordered', 'approved', 'delivered', 'cancelled');
CREATE TYPE movement_kind AS ENUM ('opening_float', 'cash_in', 'cash_out', 'payout');
CREATE TYPE discount_status AS ENUM ('available', 'used', 'permanent', 'expired');

CREATE TABLE companies (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name            text NOT NULL,
    oib             char(11) NOT NULL UNIQUE,
    address         text NOT NULL DEFAULT '',
    city            text NOT NULL DEFAULT '',
    iban            text,
    vat_liable      boolean NOT NULL DEFAULT true,
    -- fiscalization: PKCS#12 client certificate (FINA aplikacijski certifikat)
    fiscal_cert_p12 bytea,
    fiscal_cert_pass text,
    fiscal_env      text NOT NULL DEFAULT 'test' CHECK (fiscal_env IN ('test', 'production', 'disabled')),
    created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE offices (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id      bigint NOT NULL REFERENCES companies(id),
    name            text NOT NULL,
    address         text NOT NULL DEFAULT '',
    city            text NOT NULL DEFAULT '',
    premises_code   text NOT NULL,              -- OznPosPr, fiscal business premises label
    active          boolean NOT NULL DEFAULT true,
    price_list_id   bigint,                     -- FK added after price_lists exists
    UNIQUE (company_id, premises_code)
);

CREATE TABLE registers (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    office_id       bigint NOT NULL REFERENCES offices(id),
    name            text NOT NULL,
    device_code     int NOT NULL,               -- OznNapUr, fiscal device number
    active          boolean NOT NULL DEFAULT true,
    UNIQUE (office_id, device_code)
);

CREATE TABLE users (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id      bigint REFERENCES companies(id),  -- NULL for global admin
    username        text NOT NULL UNIQUE,
    password_hash   text NOT NULL,
    display_name    text NOT NULL,
    oib             char(11),                   -- OibOper on fiscal receipts
    role            user_role NOT NULL DEFAULT 'cashier',
    office_id       bigint REFERENCES offices(id),    -- home office, NULL = all offices
    active          boolean NOT NULL DEFAULT true,
    created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE categories (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id      bigint NOT NULL REFERENCES companies(id),
    name            text NOT NULL,
    UNIQUE (company_id, name)
);

CREATE TABLE products (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id      bigint NOT NULL REFERENCES companies(id),
    category_id     bigint REFERENCES categories(id),
    name            text NOT NULL,
    barcode         text,
    price           numeric(12,2) NOT NULL DEFAULT 0,  -- base gross price (VAT incl.)
    vat_rate        numeric(5,2) NOT NULL DEFAULT 25.00,
    is_service      boolean NOT NULL DEFAULT false,
    active          boolean NOT NULL DEFAULT true,
    created_at      timestamptz NOT NULL DEFAULT now(),
    UNIQUE (company_id, barcode)
);
CREATE INDEX idx_products_company ON products (company_id) WHERE active;

CREATE TABLE price_lists (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id      bigint NOT NULL REFERENCES companies(id),
    name            text NOT NULL,
    valid_from      date,
    valid_to        date
);

CREATE TABLE price_list_items (
    price_list_id   bigint NOT NULL REFERENCES price_lists(id) ON DELETE CASCADE,
    product_id      bigint NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    price           numeric(12,2) NOT NULL,
    PRIMARY KEY (price_list_id, product_id)
);

ALTER TABLE offices ADD FOREIGN KEY (price_list_id) REFERENCES price_lists(id);

-- Per-office assortment: stock + optional price override.
-- Effective price = office_products.price ?? active pricelist ?? products.price
CREATE TABLE office_products (
    office_id       bigint NOT NULL REFERENCES offices(id),
    product_id      bigint NOT NULL REFERENCES products(id),
    price           numeric(12,2),              -- NULL = inherit
    stock           numeric(12,3) NOT NULL DEFAULT 0,
    desired_stock   numeric(12,3) NOT NULL DEFAULT 0,
    active          boolean NOT NULL DEFAULT true,
    PRIMARY KEY (office_id, product_id)
);

CREATE TABLE customers (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id      bigint NOT NULL REFERENCES companies(id),
    name            text NOT NULL,
    oib             char(11),
    address         text NOT NULL DEFAULT '',
    email           text,
    phone           text,
    is_company      boolean NOT NULL DEFAULT false,
    loyalty_card_uid text UNIQUE,
    loyalty_member  boolean NOT NULL DEFAULT false,
    birthday        date,
    gdpr_consent_at timestamptz,
    active          boolean NOT NULL DEFAULT true,
    created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX idx_customers_company ON customers (company_id);

-- Loyalty: earned discounts redeemable on a future purchase.
CREATE TABLE customer_discounts (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    customer_id     bigint NOT NULL REFERENCES customers(id) ON DELETE CASCADE,
    description     text NOT NULL DEFAULT '',
    percent         numeric(5,2) NOT NULL,
    status          discount_status NOT NULL DEFAULT 'available',
    earned_at       timestamptz NOT NULL DEFAULT now(),
    expires_at      timestamptz,
    used_at         timestamptz,
    used_invoice_id bigint
);
CREATE INDEX idx_cust_disc ON customer_discounts (customer_id, status);

-- Atomic invoice numbering, per register per year.
CREATE TABLE invoice_counters (
    register_id     bigint NOT NULL REFERENCES registers(id),
    year            int NOT NULL,
    last_number     int NOT NULL DEFAULT 0,
    PRIMARY KEY (register_id, year)
);

CREATE TABLE invoices (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id      bigint NOT NULL REFERENCES companies(id),
    office_id       bigint NOT NULL REFERENCES offices(id),
    register_id     bigint NOT NULL REFERENCES registers(id),
    user_id         bigint NOT NULL REFERENCES users(id),          -- operator
    customer_id     bigint REFERENCES customers(id),
    number          int NOT NULL,                                  -- BrOznRac
    year            int NOT NULL,
    display_number  text NOT NULL,                                 -- "17/POSL1/2"
    payment_method  payment_method NOT NULL,
    total           numeric(12,2) NOT NULL,
    discount_total  numeric(12,2) NOT NULL DEFAULT 0,
    issued_at       timestamptz NOT NULL DEFAULT now(),
    -- fiscalization
    zki             text,
    jir             text,
    fiscalized_at   timestamptz,
    fiscal_attempts int NOT NULL DEFAULT 0,
    fiscal_error    text,
    -- storno chain
    reversal_of     bigint REFERENCES invoices(id),
    UNIQUE (register_id, year, number)
);
CREATE INDEX idx_invoices_office_day ON invoices (office_id, issued_at);
CREATE INDEX idx_invoices_company_day ON invoices (company_id, issued_at);
CREATE INDEX idx_invoices_fiscal_pending ON invoices (id) WHERE jir IS NULL AND zki IS NOT NULL;

ALTER TABLE customer_discounts ADD FOREIGN KEY (used_invoice_id) REFERENCES invoices(id);

CREATE TABLE invoice_items (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    invoice_id      bigint NOT NULL REFERENCES invoices(id) ON DELETE CASCADE,
    product_id      bigint REFERENCES products(id),
    name            text NOT NULL,               -- snapshot, invoices are immutable
    quantity        numeric(12,3) NOT NULL,
    unit_price      numeric(12,2) NOT NULL,      -- gross
    discount_pct    numeric(5,2) NOT NULL DEFAULT 0,
    vat_rate        numeric(5,2) NOT NULL,
    line_total      numeric(12,2) NOT NULL
);
CREATE INDEX idx_invoice_items ON invoice_items (invoice_id);

-- Cash drawer movements; current cash = sum of movements + cash sales since opening.
CREATE TABLE register_movements (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    register_id     bigint NOT NULL REFERENCES registers(id),
    user_id         bigint NOT NULL REFERENCES users(id),
    kind            movement_kind NOT NULL,
    amount          numeric(12,2) NOT NULL,
    note            text NOT NULL DEFAULT '',
    created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX idx_register_movements ON register_movements (register_id, created_at);

-- Product ordering: office restocking orders over the POS catalog.
CREATE TABLE orders (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    company_id      bigint NOT NULL REFERENCES companies(id),
    office_id       bigint NOT NULL REFERENCES offices(id),
    created_by      bigint NOT NULL REFERENCES users(id),
    status          order_status NOT NULL DEFAULT 'draft',
    note            text NOT NULL DEFAULT '',
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX idx_orders_office ON orders (office_id, status);

CREATE TABLE order_items (
    order_id        bigint NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    product_id      bigint NOT NULL REFERENCES products(id),
    quantity        numeric(12,3) NOT NULL,
    received_qty    numeric(12,3),
    PRIMARY KEY (order_id, product_id)
);
