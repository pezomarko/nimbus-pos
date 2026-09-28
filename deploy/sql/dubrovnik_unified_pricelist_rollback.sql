-- Rollback of dubrovnik_unified_pricelist.sql (needs the _bak_* tables it created)
BEGIN;
INSERT INTO price_lists OVERRIDING SYSTEM VALUE SELECT * FROM _bak_dubrovnik_pl_20260921 WHERE id = 7 ON CONFLICT (id) DO NOTHING;
UPDATE price_lists SET name = b.name FROM _bak_dubrovnik_pl_20260921 b WHERE price_lists.id = b.id;
DELETE FROM price_list_items WHERE price_list_id IN (5,7);
INSERT INTO price_list_items SELECT * FROM _bak_dubrovnik_pli_20260921;
UPDATE offices o SET price_list_id = b.price_list_id FROM _bak_dubrovnik_offices_20260921 b WHERE o.id = b.id;
UPDATE products p SET price = b.price FROM _bak_dubrovnik_products_20260921 b WHERE p.id = b.id;
COMMIT;
