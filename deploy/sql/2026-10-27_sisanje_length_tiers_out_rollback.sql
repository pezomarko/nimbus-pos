-- Rollback of 2026-10-27_sisanje_length_tiers_out.sql (uses the _bak_sisanje_tiers_20261027_* tables).
BEGIN;
UPDATE products p SET active = b.active, web_visible = b.web_visible
  FROM _bak_sisanje_tiers_20261027_products b WHERE b.id = p.id;
INSERT INTO price_list_items (price_list_id, product_id, price)
  SELECT price_list_id, product_id, price FROM _bak_sisanje_tiers_20261027_pli
  ON CONFLICT (price_list_id, product_id) DO UPDATE SET price = EXCLUDED.price;
COMMIT;
SELECT id, name, active, (SELECT count(*) FROM price_list_items WHERE product_id = p.id) pli
  FROM products p WHERE id IN (SELECT id FROM _bak_sisanje_tiers_20261027_products) ORDER BY id;
