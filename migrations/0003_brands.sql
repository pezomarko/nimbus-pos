-- Brands: several legal entities (companies) operate as one business.
-- Catalog (products, categories), pricelists, employees and customers are
-- shared at brand level; offices/registers/invoices stay on the company —
-- the legal issuer with its own OIB and fiscal certificate.
--
-- Every existing company gets its own brand; merging brands (e.g. all
-- Studio Marcela entities into one) is an admin operation in the app.

CREATE TABLE brands (
    id      bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name    text NOT NULL
);

ALTER TABLE companies ADD COLUMN brand_id bigint REFERENCES brands(id);

DO $$
DECLARE c RECORD;
        b bigint;
BEGIN
    FOR c IN SELECT id, name FROM companies ORDER BY id LOOP
        INSERT INTO brands (name) VALUES (c.name) RETURNING id INTO b;
        UPDATE companies SET brand_id = b WHERE id = c.id;
    END LOOP;
END $$;

ALTER TABLE companies ALTER COLUMN brand_id SET NOT NULL;

-- Re-scope shared tables from company to brand.
ALTER TABLE users ADD COLUMN brand_id bigint REFERENCES brands(id);
UPDATE users u SET brand_id = c.brand_id FROM companies c WHERE u.company_id = c.id;
ALTER TABLE users DROP COLUMN company_id;

ALTER TABLE categories ADD COLUMN brand_id bigint REFERENCES brands(id);
UPDATE categories t SET brand_id = c.brand_id FROM companies c WHERE t.company_id = c.id;
ALTER TABLE categories ALTER COLUMN brand_id SET NOT NULL;
ALTER TABLE categories DROP COLUMN company_id;
ALTER TABLE categories ADD UNIQUE (brand_id, name);

ALTER TABLE products ADD COLUMN brand_id bigint REFERENCES brands(id);
UPDATE products t SET brand_id = c.brand_id FROM companies c WHERE t.company_id = c.id;
ALTER TABLE products ALTER COLUMN brand_id SET NOT NULL;
ALTER TABLE products DROP COLUMN company_id;
ALTER TABLE products ADD UNIQUE (brand_id, barcode);
CREATE INDEX idx_products_brand ON products (brand_id) WHERE active;

ALTER TABLE price_lists ADD COLUMN brand_id bigint REFERENCES brands(id);
UPDATE price_lists t SET brand_id = c.brand_id FROM companies c WHERE t.company_id = c.id;
ALTER TABLE price_lists ALTER COLUMN brand_id SET NOT NULL;
ALTER TABLE price_lists DROP COLUMN company_id;

ALTER TABLE customers ADD COLUMN brand_id bigint REFERENCES brands(id);
UPDATE customers t SET brand_id = c.brand_id FROM companies c WHERE t.company_id = c.id;
ALTER TABLE customers ALTER COLUMN brand_id SET NOT NULL;
ALTER TABLE customers DROP COLUMN company_id;
CREATE INDEX idx_customers_brand ON customers (brand_id);

-- Fast operator switching on the POS: short PIN per user (Argon2-hashed).
ALTER TABLE users ADD COLUMN pin_hash text;
