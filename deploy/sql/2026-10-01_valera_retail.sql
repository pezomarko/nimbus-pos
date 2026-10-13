-- 1.10.2026 — Valera retail pilot at the till: NEXT-PRO ColorPro AC 586.12 hairdryer
-- + SQ Pulsa ColorPro straightener (order 13219). Shelf stock 3 dryers + 1 iron in
-- Galleria (1), Ilica (3), Prečko (4). Prices: EU list 129,90 / 119,90 € (19 % VAT)
-- → 139 / 129 € at 25 % VAT, never below sx.hr. Not in the web shop (shop_visible
-- stays false until content + packshots are ready). No EAN published — scan the box
-- onto the product at the till (product_codes). Idempotent.
BEGIN;
INSERT INTO product_groups (brand_id, name, sort_key, color, kind)
SELECT 1, 'Alati', 105, 'slate', 'product'
WHERE NOT EXISTS (SELECT 1 FROM product_groups WHERE brand_id = 1 AND name = 'Alati');

INSERT INTO products (name, price, vat_rate, unit, purpose, sku, original_name, sort_key, group_id,
                      purchase_price, kpd, brand_id, is_service, active)
SELECT v.name, v.price, 25.00, 'kom', 'retail', v.sku, v.original_name, v.sort_key,
       (SELECT id FROM product_groups WHERE brand_id = 1 AND name = 'Alati'),
       v.cost, '27.51.23', 1, false, true
  FROM (VALUES
        ('Valera NEXT-PRO ColorPro AC fen 586.12', 139.00, 'NXT-586.12', 'NEXT PRO ColorPro AC 586.12 RC (55861258)', 10, 58.46),
        ('Valera SQ Pulsa ColorPro pegla za kosu', 129.00, 'SQP-CP',     'SQP CP SQ Pulsa ColorPro (51012021)',       20, 53.96)
       ) AS v(name, price, sku, original_name, sort_key, cost)
 WHERE NOT EXISTS (SELECT 1 FROM products p WHERE p.brand_id = 1 AND p.sku = v.sku AND p.deleted_at IS NULL);

-- price on the three salon lists (Galleria 1, Ilica 3, Prečko 4)
INSERT INTO price_list_items (price_list_id, product_id, price)
SELECT l.id, p.id, p.price
  FROM (VALUES (1), (3), (4)) AS l(id)
  CROSS JOIN products p
 WHERE p.brand_id = 1 AND p.sku IN ('NXT-586.12', 'SQP-CP') AND p.deleted_at IS NULL
ON CONFLICT (price_list_id, product_id) DO NOTHING;

-- assortment + opening stock, with a movement row for the stock card
WITH ins AS (
    INSERT INTO office_products (office_id, product_id, stock, desired_stock, active, reserved)
    SELECT o.id, p.id, CASE p.sku WHEN 'NXT-586.12' THEN 3 ELSE 1 END, 0, true, 0
      FROM (VALUES (1), (3), (4)) AS o(id)
      CROSS JOIN products p
     WHERE p.brand_id = 1 AND p.sku IN ('NXT-586.12', 'SQP-CP') AND p.deleted_at IS NULL
    ON CONFLICT (office_id, product_id) DO NOTHING
    RETURNING office_id, product_id, stock
)
INSERT INTO stock_movements (office_id, product_id, kind, qty, stock_after, note)
SELECT office_id, product_id, 'initial', stock, stock, 'Valera pilot — početna zaliha na polici (narudžba 13219)'
  FROM ins;

SELECT o.name AS office, p.name, p.sku, pli.price, op.stock
  FROM office_products op
  JOIN products p ON p.id = op.product_id
  JOIN offices o ON o.id = op.office_id
  LEFT JOIN office_price_items pli ON pli.office_id = o.id AND pli.product_id = p.id
 WHERE p.sku IN ('NXT-586.12', 'SQP-CP') ORDER BY o.id, p.sort_key;
COMMIT;

-- EAN from Valera's suggested-salon-price sheet (list 129,90 €); iron EAN still unknown
UPDATE products SET barcode = '7610558016489'
 WHERE brand_id = 1 AND sku = 'NXT-586.12' AND deleted_at IS NULL AND barcode IS NULL;
