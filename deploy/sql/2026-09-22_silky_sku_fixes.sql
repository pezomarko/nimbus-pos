-- 22.9.2026 — Silky pricelist 2026 reconciliation (knowledge-base/prodaja-proizvoda/silky_pricelist_2026.csv):
-- (a) two SKU suffix typos vs the official list; (b) 22 active colour shades that are not on
-- the Silky PO form and therefore never received a purchase price — every Color Vive 100 ml
-- tube costs 1.60 € on the 2026 list. SKU stays empty for those (no official code to order by).
BEGIN;
UPDATE products SET sku = 'SIFESE' WHERE brand_id = 1 AND sku = 'SIFESEN';
UPDATE products SET sku = 'WEBSI'  WHERE brand_id = 1 AND sku = 'WEBSIN';
UPDATE products SET purchase_price = 1.60
 WHERE brand_id = 1 AND NOT is_service AND active AND deleted_at IS NULL
   AND name LIKE 'Silky Color % 100ml' AND sku = '' AND purchase_price IS NULL;
SELECT (SELECT count(*) FROM products WHERE brand_id = 1 AND sku IN ('SIFESE','WEBSI')) AS fixed_skus,
       (SELECT count(*) FROM products WHERE brand_id = 1 AND name LIKE 'Silky Color % 100ml' AND active AND deleted_at IS NULL AND purchase_price IS NULL) AS shades_still_without_pp;
COMMIT;
