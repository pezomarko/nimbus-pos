-- 13.9.2026 — professional (salon-use) vs take-home products, per the printed
-- magazine (magazine-v2): only products with a retail price there / in the web
-- shop are for sale. Everything else in the warehouse assortment is salon
-- consumable: purpose = 'salon' hides it from the till and its search (D-003)
-- while it stays in Zalihe / Inventura. Take-home = shop_visible OR mapped in
-- studiomarcela-rs/data/shop-map.json (SKU or name). Reversible: set purpose
-- back to 'both' on the product editor.
BEGIN;
UPDATE products p SET purpose = 'salon'
 WHERE p.brand_id = 1 AND NOT p.is_service AND p.active AND p.deleted_at IS NULL
   AND p.purpose <> 'salon'
   AND EXISTS (SELECT 1 FROM office_products w WHERE w.product_id = p.id AND w.office_id = 2 AND w.active)
   AND NOT p.shop_visible
   AND p.sku NOT IN ('CRYSI','GELSI','GLASI','GLOSI','MEGASI','MOUSI','NXT-587.12','OPASI','SEFIA','SESHA','SESHAP','SIACT','SIARGN','SIBAHE','SIBAHEP','SIFECO','SIFECO1','SIFEMI','SIFESEN','SIFESHA','SIFESHA1','SIMAHE','SIMAHEP','SINUFLU','SIREPBAN','SIREPBAPN','SIREPMAN','SIREPMAPN','SISHADA','SISHADAP','SISHAOR','SISHAYEL','SISHAYEL1','SITECBI','SITECCON','SITECCON2','SITECMA','SITECMA2','SITECSE','SITECSHA','SITECSHA2','SMOSI','TRIFI','TRISHA','TRISHAP','VOLSI','WEBSIN','XTRIFIA','XTRISHA','XTRISHAP')
   AND p.name NOT IN ('Shampoo anti-orange 1000ml','Silky Paket Sprej i Maska 02','Silky Restructing Lotion 10x10ml','Silky Trilogy Treatment 250ml','Silver šampon','Restitutive Maska 02 1000ml','Šampon za obojenu kosu','Šampon za obojenu kosu 02');
SELECT purpose, count(*) FILTER (WHERE name LIKE 'Silky Color %') AS colours, count(*) FILTER (WHERE name NOT LIKE 'Silky Color %') AS other
  FROM products p WHERE brand_id = 1 AND NOT is_service AND active AND deleted_at IS NULL
   AND EXISTS (SELECT 1 FROM office_products w WHERE w.product_id = p.id AND w.office_id = 2 AND w.active)
 GROUP BY 1 ORDER BY 1;
COMMIT;
