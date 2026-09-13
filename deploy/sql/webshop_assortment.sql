-- Web shop assortment (12.9.2026): every product offered online is listed in every
-- salon (office_products row, stock 0 when the salon has none) so the till can sell
-- it and a web order can be handed over anywhere. Idempotent — safe to re-run.
-- Apply AFTER webshop_seed.sql: psql "$DATABASE_URL" -f deploy/sql/webshop_assortment.sql

-- The legacy "Webshop" office is the central stock, not a salon: flagged as warehouse
-- so it is never a pickup point and its units count as "sellable via transfer".
UPDATE offices SET is_warehouse = true WHERE id = 2 AND name = 'Webshop' AND NOT is_warehouse;

INSERT INTO office_products (office_id, product_id, stock, active)
SELECT o.id, p.id, 0, true
  FROM products p
  JOIN offices o ON o.active AND NOT o.is_warehouse
  JOIN companies c ON c.id = o.company_id AND c.brand_id = p.brand_id
 WHERE p.brand_id = 1 AND p.shop_visible AND p.active AND p.deleted_at IS NULL AND NOT p.is_service
ON CONFLICT (office_id, product_id) DO UPDATE SET active = true;
