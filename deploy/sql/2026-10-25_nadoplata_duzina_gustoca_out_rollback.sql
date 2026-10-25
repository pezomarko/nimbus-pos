-- Rollback za 2026-10-25_nadoplata_duzina_gustoca_out.sql
BEGIN;
UPDATE products p SET active = b.active, web_visible = b.web_visible FROM _bak_nadoplata_20261025_products b WHERE b.id = p.id AND p.id = 436;
INSERT INTO price_list_items SELECT * FROM _bak_nadoplata_20261025_pli WHERE product_id = 436 ON CONFLICT DO NOTHING;
COMMIT;
