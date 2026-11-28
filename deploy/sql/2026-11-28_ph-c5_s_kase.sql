-- Pezo 28.11.2026: "completely remove ph-c5 from system, web, KB and everywhere … we aren't offering it for several months now".
-- Usluge 459 „pH-C5 TRETMAN" (40 €) i 461 „pH-C5 tretman i frizura" (50 €) skidaju se s kase i s cjenika svih salona
-- (javni /cjenik, .csv cjenici i tiskani listovi čitaju kasu: nakon ovoga `salon-cjenik/build.py --all --export` + novi listovi u salone).
-- Mehanizam kao 2026-11-16_*: products.active=false, web_visible=false + price_list_items obrisani (stari računi čuvaju FK na products).
-- Rollback: 2026-11-28_ph-c5_s_kase_rollback.sql
BEGIN;
CREATE TABLE IF NOT EXISTS _bak_phc5_20261128_products AS SELECT * FROM products WHERE false;
INSERT INTO _bak_phc5_20261128_products SELECT * FROM products WHERE is_service AND name ~* '^ph-?c5 tretman'
  AND NOT EXISTS (SELECT 1 FROM _bak_phc5_20261128_products);
CREATE TABLE IF NOT EXISTS _bak_phc5_20261128_pli AS SELECT * FROM price_list_items WHERE false;
INSERT INTO _bak_phc5_20261128_pli SELECT * FROM price_list_items WHERE product_id IN (SELECT id FROM _bak_phc5_20261128_products)
  AND NOT EXISTS (SELECT 1 FROM _bak_phc5_20261128_pli);

UPDATE products SET active = false, web_visible = false WHERE id IN (SELECT id FROM _bak_phc5_20261128_products);
DELETE FROM price_list_items WHERE product_id IN (SELECT id FROM _bak_phc5_20261128_products);
COMMIT;
SELECT id, name, active, web_visible, (SELECT count(*) FROM price_list_items WHERE product_id = p.id) pli
  FROM products p WHERE id IN (SELECT id FROM _bak_phc5_20261128_products) ORDER BY id;
