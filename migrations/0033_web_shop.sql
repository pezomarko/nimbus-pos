-- Web shop (studiomarcela.hr/shop): which products are offered online, a
-- per-office reservation counter for paid pickup orders, and the orders
-- themselves. Stock stays the running balance in office_products.stock;
-- what the shop may still sell at an office is stock − reserved.
ALTER TABLE products ADD COLUMN shop_visible boolean NOT NULL DEFAULT false;
ALTER TABLE products ADD COLUMN shop_blurb   text    NOT NULL DEFAULT '';   -- one line under the name in the shop
ALTER TABLE office_products ADD COLUMN reserved numeric(12,3) NOT NULL DEFAULT 0 CHECK (reserved >= 0);

-- A paid web order waiting to be handed over in a salon. Lines are frozen as
-- JSON at payment time (product_id, name, qty, unit_price, at_office).
-- Handing over (status picked_up) books the stock movement at the office;
-- cancelling releases the reservation.
CREATE TABLE web_orders (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    brand_id       bigint NOT NULL REFERENCES brands(id),
    order_ref      text   NOT NULL UNIQUE,          -- the site's order id (SM26…)
    status         text   NOT NULL DEFAULT 'paid' CHECK (status IN ('paid', 'picked_up', 'cancelled')),
    office_id      bigint NOT NULL REFERENCES offices(id),   -- pickup salon
    customer_id    bigint REFERENCES customers(id),
    customer_name  text   NOT NULL DEFAULT '',
    customer_email text   NOT NULL DEFAULT '',
    customer_phone text   NOT NULL DEFAULT '',
    note           text   NOT NULL DEFAULT '',
    lang           text   NOT NULL DEFAULT 'hr',
    total          numeric(12,2) NOT NULL DEFAULT 0,
    currency       text   NOT NULL DEFAULT 'EUR',
    payment_ref    text   NOT NULL DEFAULT '',      -- Stripe PaymentIntent id
    transfer_needed boolean NOT NULL DEFAULT false, -- some line had no stock at the pickup office
    items          jsonb  NOT NULL DEFAULT '[]'::jsonb,
    created_at     timestamptz NOT NULL DEFAULT now(),
    picked_up_at   timestamptz,
    picked_up_by   bigint REFERENCES users(id),
    cancelled_at   timestamptz
);
CREATE INDEX idx_web_orders_office_status ON web_orders (office_id, status, created_at DESC);
