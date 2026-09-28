-- Rollback of 2026-09-21_single_pricelist.sql (uses its _bak_single_* tables).
BEGIN;
UPDATE offices SET extra_price_list_id = NULL WHERE id IN (5,7);
DELETE FROM price_lists WHERE name = 'Dubrovnik – MODERNI i hotelski dodaci';
INSERT INTO price_lists OVERRIDING SYSTEM VALUE SELECT * FROM _bak_single_pl_20260921 WHERE id IN (3,4,5) ON CONFLICT (id) DO NOTHING;
UPDATE price_lists pl SET name = b.name FROM _bak_single_pl_20260921 b WHERE pl.id = b.id;
DELETE FROM price_list_items WHERE price_list_id IN (1,3,4,5);
INSERT INTO price_list_items SELECT * FROM _bak_single_pli_20260921;
UPDATE offices o SET price_list_id = b.price_list_id, extra_price_list_id = b.extra_price_list_id
  FROM _bak_single_offices_20260921 b WHERE o.id = b.id;
UPDATE products p SET active = b.active FROM _bak_single_products_20260921 b WHERE p.id = b.id;
DELETE FROM office_products op USING _bak_single_op_ins_20260921 b WHERE op.office_id = b.office_id AND op.product_id = b.product_id;
UPDATE office_products op SET active = b.active FROM _bak_single_op_20260921 b WHERE op.office_id = b.office_id AND op.product_id = b.product_id;
DROP TABLE _bak_single_pli_20260921, _bak_single_pl_20260921, _bak_single_offices_20260921, _bak_single_products_20260921,
           _bak_single_op_20260921, _bak_single_op_ins_20260921, _bak_single_eff_20260921;
COMMIT;
