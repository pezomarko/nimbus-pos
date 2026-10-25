-- Pezo 25.10.2026: "remove nadoplata za gustoću/duljinu from pricelist and POS, this is no longer an option."
-- Stavka 436 NADOPLATA ZA DUŽINU/GUSTOĆU KOSE 7 € (cjenici 1/3/4 + webshop NULL, uredi 1/3/4/5/7/9/10).
-- Knjiga usluga / Marcela standard je već od 1.9.2026 vodi kao ukinutu (više VREMENA, ne viša cijena) —
-- na POS-u i web cjeniku (API office/pricelist/1 filtrira p.active AND p.web_visible) je ostala. Zadnja prodaja 21.10.2026.
-- Booking servis 64 istog imena je soft-deleted od 23.2.2026, ništa za raditi.
-- Rollback: 2026-10-25_nadoplata_duzina_gustoca_out_rollback.sql (koristi _bak_nadoplata_20261025_*).
BEGIN;
CREATE TABLE IF NOT EXISTS _bak_nadoplata_20261025_products AS SELECT * FROM products WHERE false;
INSERT INTO _bak_nadoplata_20261025_products SELECT * FROM products WHERE id = 436;
CREATE TABLE IF NOT EXISTS _bak_nadoplata_20261025_pli AS SELECT * FROM price_list_items WHERE false;
INSERT INTO _bak_nadoplata_20261025_pli SELECT * FROM price_list_items WHERE product_id = 436;
-- deaktivacija kao u 2026-09-28_cjenik_ciscenje: active=false → nestaje s Kase i s web cjenika; stari računi ostaju (FK na products).
UPDATE products SET active = false, web_visible = false WHERE id = 436;
DELETE FROM price_list_items WHERE product_id = 436;
COMMIT;
SELECT id, name, active, web_visible FROM products WHERE id = 436;
SELECT count(*) AS pli_left FROM price_list_items WHERE product_id = 436;
