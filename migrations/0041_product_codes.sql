-- Learned scan codes (Inventura → Učenje): a carton QR/barcode ("box", one
-- scan = products.box_qty pieces) or an extra piece barcode ("unit", besides
-- products.barcode). One code means one thing per brand.
CREATE TABLE IF NOT EXISTS product_codes (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    brand_id    bigint NOT NULL REFERENCES brands(id),
    product_id  bigint NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    code        text   NOT NULL,
    kind        text   NOT NULL CHECK (kind IN ('unit', 'box')),
    created_by  bigint REFERENCES users(id),
    created_at  timestamptz NOT NULL DEFAULT now(),
    UNIQUE (brand_id, code)
);
CREATE INDEX IF NOT EXISTS idx_product_codes_product ON product_codes(product_id);
