-- Website price list API parity with the legacy wshp `office_product.export`
-- flag + `product.service_uuid` (the id the booking site links services by).
ALTER TABLE products ADD COLUMN web_visible boolean NOT NULL DEFAULT false;
ALTER TABLE products ADD COLUMN service_uuid text;
CREATE UNIQUE INDEX idx_products_service_uuid ON products (service_uuid) WHERE service_uuid IS NOT NULL;
