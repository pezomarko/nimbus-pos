-- 25.10.2026: flat-price women's cut / blow-dry items next to the length-tiered ones (old items stay,
-- Pezo: "don't remove old pricing, still allows introducing new pricing"). Mirrors the web booking:
--   ŽENSKO ŠIŠANJE - na suho 20 € · ŽENSKO ŠIŠANJE - bez frizure 30 € (pranje, šišanje, sušenje)
--   ŠIŠANJE I FEN FRIZURA - sve duljine 40 € · FEN FRIZURA - sve duljine 20 €
-- Same family as the tiered items (kasa shows them as one more variant), price list 1 (+ webshop list
-- row with NULL like the others), offered in every office that sells product 322. Idempotent by name.
-- Rollback: 2026-10-25_sisanje_flat_items_rollback.sql
BEGIN;
CREATE TEMP TABLE _new(name text, price numeric, family_id bigint, variant_label text) ON COMMIT DROP;
INSERT INTO _new VALUES
  ('ŽENSKO ŠIŠANJE - na suho', 20.00, 6, 'na suho'),
  ('ŽENSKO ŠIŠANJE - bez frizure', 30.00, 6, 'bez frizure'),
  ('ŠIŠANJE I FEN FRIZURA - sve duljine', 40.00, 14, 'sve duljine'),
  ('FEN FRIZURA - sve duljine', 20.00, 7, 'sve duljine');
INSERT INTO products (name, price, vat_rate, is_service, active, brand_id, kpd, unit, purpose, group_id, family_id, variant_label, web_visible)
SELECT n.name, n.price, 25.00, true, true, 1, '96.21.11', 'kom', 'both', 13, n.family_id, n.variant_label, true
FROM _new n WHERE NOT EXISTS (SELECT 1 FROM products p WHERE p.name = n.name AND p.deleted_at IS NULL);
-- price lists: every list that carries the reference tiered item 322 (price on the salon list, NULL stays NULL)
INSERT INTO price_list_items (price_list_id, product_id, price)
SELECT ref.price_list_id, p.id, CASE WHEN ref.price IS NULL THEN NULL ELSE p.price END
FROM products p JOIN _new n ON n.name = p.name
JOIN price_list_items ref ON ref.product_id = 322
WHERE p.deleted_at IS NULL
ON CONFLICT DO NOTHING;
INSERT INTO office_products (office_id, product_id)
SELECT op.office_id, p.id FROM products p JOIN _new n ON n.name = p.name
JOIN office_products op ON op.product_id = 322 WHERE p.deleted_at IS NULL
ON CONFLICT DO NOTHING;
COMMIT;
SELECT p.id, p.name, p.price, p.family_id, p.variant_label,
       (SELECT count(*) FROM price_list_items WHERE product_id = p.id) lists,
       (SELECT count(*) FROM office_products WHERE product_id = p.id) offices
FROM products p WHERE p.name IN ('ŽENSKO ŠIŠANJE - na suho','ŽENSKO ŠIŠANJE - bez frizure','ŠIŠANJE I FEN FRIZURA - sve duljine','FEN FRIZURA - sve duljine') AND p.deleted_at IS NULL ORDER BY p.id;
