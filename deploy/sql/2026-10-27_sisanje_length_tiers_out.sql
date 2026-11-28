-- Pezo 27.10.2026: "nimbus pos will need old services by length removed from till" — the flat 20/30/40 pricing
-- (web + kasa since 25.10., items 1219–1222) is in effect and working, but tills kept ringing the length tiers
-- (25.–27.10.: 19 tiered sales vs 1 flat). Zagreb lists only (1 Galleria / 3 Ilica+Sigečica+Jaruščica / 4 Prečko
-- + webshop 2 NULL rows). Families: 6 ŽENSKO ŠIŠANJE, 7 FEN FRIZURA, 14 ŠIŠANJE I FEN FRIZURA — kratka/poluduga/
-- duga/extra duga tiers out. The "ekstenzije" variants (324/332/340) stay (hair with extensions ≠ length).
-- Dubrovnik list 5 (klasično/moderno × duljina) untouched — needs its own flat prices first.
-- Booking PosItemMap already maps 8/13/18/74 → 1220/1222/1221/1219, so "Naplati na kasi" is unaffected.
-- Deactivation as in 2026-10-25_nadoplata_duzina_gustoca_out: active=false → gone from Kasa and web /cjenik
-- (API filters active AND web_visible); old receipts keep their FK. Rollback: *_rollback.sql.
BEGIN;
CREATE TABLE IF NOT EXISTS _bak_sisanje_tiers_20261027_products AS SELECT * FROM products WHERE false;
INSERT INTO _bak_sisanje_tiers_20261027_products
  SELECT * FROM products WHERE id IN (318,320,322,449, 326,328,330,447, 334,336,338,451);
CREATE TABLE IF NOT EXISTS _bak_sisanje_tiers_20261027_pli AS SELECT * FROM price_list_items WHERE false;
INSERT INTO _bak_sisanje_tiers_20261027_pli
  SELECT * FROM price_list_items WHERE product_id IN (318,320,322,449, 326,328,330,447, 334,336,338,451);
UPDATE products SET active = false, web_visible = false
 WHERE id IN (318,320,322,449, 326,328,330,447, 334,336,338,451);
DELETE FROM price_list_items WHERE product_id IN (318,320,322,449, 326,328,330,447, 334,336,338,451);
COMMIT;
SELECT id, name, active, web_visible, (SELECT count(*) FROM price_list_items WHERE product_id = p.id) pli
  FROM products p WHERE id IN (318,320,322,449, 326,328,330,447, 334,336,338,451, 324,332,340, 1219,1220,1221,1222) ORDER BY family_id, id;
