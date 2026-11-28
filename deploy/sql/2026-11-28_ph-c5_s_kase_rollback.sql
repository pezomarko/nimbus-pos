-- Vraća stanje prije 2026-11-28_ph-c5_s_kase.sql (usluge pH-C5 natrag na kasu i cjenike).
BEGIN;
UPDATE products p SET active = b.active, web_visible = b.web_visible FROM _bak_phc5_20261128_products b WHERE p.id = b.id;
INSERT INTO price_list_items SELECT * FROM _bak_phc5_20261128_pli b
  WHERE NOT EXISTS (SELECT 1 FROM price_list_items x WHERE x.price_list_id = b.price_list_id AND x.product_id = b.product_id);
COMMIT;
