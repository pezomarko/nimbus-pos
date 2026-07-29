-- Thermal printing, stock-movement ledger, suppliers, product images.

-- Per-register (per-device) thermal printer configuration.
--   browser  = window.print() via the HTML receipt (no printer attached)
--   network  = server prints directly to an ESC/POS printer on host:port (raw 9100)
--   webusb   = the browser sends ESC/POS bytes to a USB printer via WebUSB
--   rawbt    = Android: hand ESC/POS bytes to the RawBT app (Bluetooth/USB printers)
ALTER TABLE registers
    ADD COLUMN printer_mode    text NOT NULL DEFAULT 'browser'
        CHECK (printer_mode IN ('browser', 'network', 'webusb', 'rawbt')),
    ADD COLUMN printer_addr    text,                       -- host[:port] for network mode
    ADD COLUMN printer_width   int  NOT NULL DEFAULT 48,   -- chars/line: 48 = 80mm, 32 = 58mm
    ADD COLUMN printer_charset text NOT NULL DEFAULT 'cp852'
        CHECK (printer_charset IN ('cp852', 'ascii')),
    ADD COLUMN printer_cut     boolean NOT NULL DEFAULT true,
    ADD COLUMN printer_drawer  boolean NOT NULL DEFAULT false;

-- Immutable stock-movement ledger; office_products.stock stays the running
-- balance, every change writes its delta here (legacy had no history at all).
CREATE TYPE stock_movement_kind AS ENUM ('sale', 'storno', 'delivery', 'adjustment', 'initial');

CREATE TABLE stock_movements (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    office_id   bigint NOT NULL REFERENCES offices(id),
    product_id  bigint NOT NULL REFERENCES products(id),
    user_id     bigint REFERENCES users(id),
    kind        stock_movement_kind NOT NULL,
    qty         numeric(12,3) NOT NULL,        -- signed delta
    stock_after numeric(12,3),                 -- balance after applying the delta
    invoice_id  bigint REFERENCES invoices(id),
    order_id    bigint REFERENCES orders(id),
    note        text NOT NULL DEFAULT '',
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX idx_stock_movements_product ON stock_movements (office_id, product_id, id DESC);
CREATE INDEX idx_stock_movements_office ON stock_movements (office_id, id DESC);

-- Suppliers for purchase orders (shared per brand, like the catalog).
CREATE TABLE suppliers (
    id       bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    brand_id bigint NOT NULL REFERENCES brands(id),
    name     text NOT NULL,
    oib      text,
    email    text,
    phone    text,
    address  text NOT NULL DEFAULT '',
    note     text NOT NULL DEFAULT '',
    active   boolean NOT NULL DEFAULT true
);
CREATE INDEX idx_suppliers_brand ON suppliers (brand_id) WHERE active;

ALTER TABLE orders ADD COLUMN supplier_id bigint REFERENCES suppliers(id);

-- Product images, stored in the DB like the fiscal certificate: thumb for the
-- POS grid, large for catalog views. Both are re-encoded server-side.
CREATE TABLE product_images (
    product_id   bigint PRIMARY KEY REFERENCES products(id) ON DELETE CASCADE,
    thumb        bytea NOT NULL,
    large        bytea NOT NULL,
    content_type text NOT NULL DEFAULT 'image/jpeg',
    updated_at   timestamptz NOT NULL DEFAULT now()
);
