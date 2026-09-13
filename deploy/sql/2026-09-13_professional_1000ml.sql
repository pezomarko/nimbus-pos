-- 13.9.2026 (Pezo): 1000 ml sizes are professional (backwash) — not for sale.
BEGIN;
UPDATE products SET purpose = 'salon', shop_visible = false
 WHERE brand_id = 1 AND NOT is_service AND active AND deleted_at IS NULL
   AND name ~* '1000 ?ml' AND purpose <> 'salon';
SELECT id, name, sku, purpose, shop_visible FROM products WHERE brand_id = 1 AND NOT is_service AND active AND deleted_at IS NULL AND name ~* '1000 ?ml' ORDER BY name;
COMMIT;
