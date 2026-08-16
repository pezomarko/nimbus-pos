-- Supplier catalog data (official Silky PO form + Studio Marcela pricelist
-- 2026): SKU, the supplier's original item name, and a catalog sort key that
-- mirrors the supplier's color-chart/pricelist order so colors line up the
-- way hairdressers expect. Default sort_key pushes unmapped items last.
ALTER TABLE products ADD COLUMN sku text NOT NULL DEFAULT '';
ALTER TABLE products ADD COLUMN original_name text NOT NULL DEFAULT '';
ALTER TABLE products ADD COLUMN sort_key integer NOT NULL DEFAULT 100000;
CREATE INDEX idx_products_sku ON products (brand_id, sku) WHERE sku <> '';
