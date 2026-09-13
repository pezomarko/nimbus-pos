-- 13.9.2026 — inventory clean-up before the first salon stock counts on Nimbus.
--   1. Two "products" that are really services (PAKET PRAMENOVI, DJEČJE ŠIŠANJE
--      - ŽENSKO) become services (service stock convention, service groups).
--   2. Every retail stock in the seven salons is reset to 0 — each change is
--      journaled in stock_movements ('adjustment', explicit note) so the
--      ledger stays complete; staff then count and enter real quantities via
--      /inventory/count.
--   3. Every active warehouse (office 2, Webshop = magazin) product gets an
--      office_products row (stock 0) in all seven salons and joins each salon's
--      pricelist at base price (NULL) when it is a retail-purpose product.
-- Idempotent; safe to re-run. Warehouse stock is NOT touched.
BEGIN;

-- 1. products → services
UPDATE products p
   SET is_service = true,
       shop_visible = false,
       web_visible = false,
       group_id = CASE
           WHEN p.name ILIKE 'DJEČJE ŠIŠANJE%' THEN (SELECT id FROM product_groups g WHERE g.brand_id = p.brand_id AND g.name = 'Šišanje i oblikovanje kose')
           WHEN p.name ILIKE 'PAKET PRAMENOVI%' THEN (SELECT id FROM product_groups g WHERE g.brand_id = p.brand_id AND g.name = 'Bojanje i kemijski procesi')
           ELSE p.group_id END
 WHERE p.brand_id = 1 AND NOT p.is_service AND p.kpd = '96.21.11'
   AND (p.name ILIKE 'DJEČJE ŠIŠANJE%' OR p.name ILIKE 'PAKET PRAMENOVI%');

UPDATE office_products op SET stock = 9999999
  FROM products p
 WHERE p.id = op.product_id AND p.is_service AND p.brand_id = 1 AND p.kpd = '96.21.11'
   AND (p.name ILIKE 'DJEČJE ŠIŠANJE%' OR p.name ILIKE 'PAKET PRAMENOVI%')
   AND op.stock < 1000000;

-- 2. salon retail stock → 0, journaled
CREATE TEMP TABLE _reset AS
SELECT op.office_id, op.product_id, op.stock
  FROM office_products op
  JOIN products p ON p.id = op.product_id
 WHERE op.office_id IN (1, 3, 4, 5, 7, 9, 10)
   AND NOT p.is_service
   AND op.stock <> 0;

INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, note)
SELECT office_id, product_id, NULL, 'adjustment', -stock, 0,
       'Reset zalihe na 0 prije prve inventure u Nimbusu (13.9.2026)'
  FROM _reset;

UPDATE office_products op SET stock = 0
  FROM _reset r
 WHERE r.office_id = op.office_id AND r.product_id = op.product_id;

-- 3. warehouse assortment → all salons
INSERT INTO office_products (office_id, product_id, stock, active)
SELECT o.id, p.id, 0, true
  FROM offices o
  CROSS JOIN products p
  JOIN office_products w ON w.product_id = p.id AND w.office_id = 2 AND w.active
 WHERE o.id IN (1, 3, 4, 5, 7, 9, 10)
   AND NOT p.is_service AND p.active AND p.deleted_at IS NULL
ON CONFLICT (office_id, product_id) DO UPDATE SET active = true;

-- retail-purpose products join the salon pricelists at base price
INSERT INTO price_list_items (price_list_id, product_id, price)
SELECT DISTINCT o.price_list_id, p.id, NULL::numeric
  FROM offices o
  JOIN office_products op ON op.office_id = o.id AND op.active
  JOIN products p ON p.id = op.product_id
 WHERE o.id IN (1, 3, 4, 5, 7, 9, 10) AND o.price_list_id IS NOT NULL
   AND NOT p.is_service AND p.active AND p.deleted_at IS NULL AND p.purpose <> 'salon'
ON CONFLICT (price_list_id, product_id) DO NOTHING;

-- report
SELECT 'services converted' AS what, count(*) FROM products WHERE brand_id = 1 AND is_service AND kpd = '96.21.11' AND (name ILIKE 'DJEČJE ŠIŠANJE%' OR name ILIKE 'PAKET PRAMENOVI%');
SELECT 'rows reset to 0' AS what, count(*) FROM _reset;
SELECT o.id AS office, o.name,
       count(*) FILTER (WHERE NOT p.is_service) AS retail_rows,
       coalesce(sum(op.stock) FILTER (WHERE NOT p.is_service), 0) AS units,
       count(*) FILTER (WHERE NOT p.is_service AND p.purpose <> 'salon' AND pli.product_id IS NULL) AS retail_not_on_pricelist
  FROM offices o
  JOIN office_products op ON op.office_id = o.id AND op.active
  JOIN products p ON p.id = op.product_id AND p.active
  LEFT JOIN price_list_items pli ON pli.price_list_id = o.price_list_id AND pli.product_id = p.id
 WHERE o.id IN (1, 2, 3, 4, 5, 7, 9, 10)
 GROUP BY 1, 2 ORDER BY 1;
DROP TABLE _reset;
COMMIT;
