-- One base pricelist for every salon + a layered Dubrovnik extra list (21.9.2026).
-- Needs the app with migration 0038 (offices.extra_price_list_id + office_price_items view)
-- deployed FIRST. Rollback: 2026-09-21_single_pricelist_rollback.sql.
--
-- Before: Galleria=list 1, Ilica/Sigečica/Jaruščica=3, Prečko=4, Rixos+Sheraton=5 (all near-identical
-- copies; hotels carried KLASIČNI/MODERNI twins of every service).
-- After:  every salon → list 1 "Cjenik Studio Marcela" (the web prices); Rixos+Sheraton additionally
--         → new list "Dubrovnik – MODERNI i hotelski dodaci" (MODERNI tier + hotel specials, wins on
--         overlap). KLASIČNI products retire (inactive): the plain base rows ARE the classic tier now.
BEGIN;

-- 0) backups for rollback
CREATE TABLE _bak_single_pli_20260921      AS SELECT * FROM price_list_items WHERE price_list_id IN (1,3,4,5);
CREATE TABLE _bak_single_pl_20260921       AS SELECT * FROM price_lists WHERE id IN (1,3,4,5);
CREATE TABLE _bak_single_offices_20260921  AS SELECT id, price_list_id, extra_price_list_id FROM offices;
CREATE TABLE _bak_single_products_20260921 AS SELECT id, active FROM products WHERE is_service AND name ~ '^KLASIČN';
CREATE TABLE _bak_single_op_20260921       AS SELECT * FROM office_products WHERE office_id IN (5,7) AND product_id IN (871, 751);
CREATE TABLE _bak_single_op_ins_20260921 (office_id bigint, product_id bigint);
-- old effective prices per salon office, for the sanity diff at the end
CREATE TABLE _bak_single_eff_20260921 AS
SELECT o.id AS office_id, pli.product_id, COALESCE(pli.price, p.price) AS price
FROM offices o JOIN price_list_items pli ON pli.price_list_id = o.price_list_id
JOIN products p ON p.id = pli.product_id WHERE o.id IN (1,3,4,5,7,9,10);

-- 1) base list = Galleria's list 1 (already the website source), renamed; drop hotel-tier noise from it
UPDATE price_lists SET name = 'Cjenik Studio Marcela (svi saloni)' WHERE id = 1;
DELETE FROM price_list_items WHERE price_list_id = 1
   AND product_id IN (1027,1028,1029,1030,1031,1032,1033,1034);  -- KLASIČNI/MODERNI Hair Filler + Total Repair

-- 2) Dubrovnik extra list: MODERNI tier as it is on list 5 + hotel specials that have no ZG counterpart
INSERT INTO price_lists (brand_id, name) VALUES (1, 'Dubrovnik – MODERNI i hotelski dodaci');
INSERT INTO price_list_items (price_list_id, product_id, price)
SELECT (SELECT id FROM price_lists WHERE name = 'Dubrovnik – MODERNI i hotelski dodaci'),
       pli.product_id, COALESCE(pli.price, p.price)
FROM price_list_items pli JOIN products p ON p.id = pli.product_id
WHERE pli.price_list_id = 5 AND p.deleted_at IS NULL AND p.active
  AND (p.name ~* '^(modern|moderan)'      -- MODERNI/MODERNA/MODERNO/Moderan fade — untouched tier
       OR p.id IN (601,   -- KLASIČNI SILKY PAKET USLUGA 1 55 (top seller, no ZG equivalent)
                   597,   -- KLASIČNA FRIZURA ESLABONDEXX RIXOS 15
                   585,   -- KLASIČNI ESLABONDEXX 2
                   573,   -- KLASIČNI ESLABONDEXX TRETMAN 41
                   563,   -- KLASIČNE UMJETNE TREPAVICE 15
                   763,   -- Klasičan fade: hotel override 18 kept (base 27)
                   749,   -- EKSTENZIJE - set 210 (Rixos override)
                   762,   -- Frizerske i make up usluge 3 dana 2200 (Rixos)
                   283)); -- Silky Sea Salt Spray 150ml 20 (Rixos override, base 30) — 749/762/283 are inactive, listed for completeness

-- 3) offices: every salon on the base list, hotels get the extra list on top
UPDATE offices SET price_list_id = 1 WHERE id IN (3,4,9,10,5,7);
UPDATE offices SET extra_price_list_id = (SELECT id FROM price_lists WHERE name = 'Dubrovnik – MODERNI i hotelski dodaci')
 WHERE id IN (5,7);
DELETE FROM price_lists WHERE id IN (3,4,5);   -- items cascade; nothing references them any more

-- 4) hotel assortment rows for the base services they did not carry (web items + the kept non-web ZG rows)
WITH ins AS (
    INSERT INTO office_products (office_id, product_id, stock, desired_stock, active)
    SELECT o, p.id, 9999999, 9999999, true
    FROM products p JOIN price_list_items pli ON pli.product_id = p.id AND pli.price_list_id = 1
    CROSS JOIN unnest(ARRAY[5,7]) o
    WHERE p.is_service AND p.active AND p.deleted_at IS NULL
      AND (p.web_visible OR p.id IN (342,  -- SVEČANA FRIZURA 40
                                     390,  -- UGRADNJA TREPAVICA vl. 10
                                     392,  -- ČUPANJE OBRVA
                                     356,  -- NANOŠENJE VLASTITE BOJE 13
                                     893, 884, 875, 781, 785, 787, 766))
    ON CONFLICT (office_id, product_id) DO NOTHING
    RETURNING office_id, product_id)
INSERT INTO _bak_single_op_ins_20260921 SELECT * FROM ins;
-- base rows the hotels must NOT show (expired promo, old extensions model)
UPDATE office_products SET active = false WHERE office_id IN (5,7) AND product_id IN (871, 751);

-- 5) retire the KLASIČNI tier: the plain base rows are the classic tier at exactly these prices
UPDATE products SET active = false
 WHERE is_service AND deleted_at IS NULL AND name ~ '^KLASIČN'
   AND id NOT IN (563, 601, 597, 585, 573);   -- KLASIČNI-named hotel specials that stay on the extra list

-- 6) sanity ---------------------------------------------------------------
SELECT o.id, o.name, o.price_list_id, o.extra_price_list_id FROM offices o WHERE o.id IN (1,3,4,5,7,9,10) ORDER BY 1;
-- Zagreb salons: effective price changes (expected only ČUPANJE OBRVA 6→10, Klasičan fade 20→27,
-- Svečani Make up 90→60 at Ilica-list offices, Prečko's 'Popust 10%' gone, plus rows Prečko lacked)
SELECT b.office_id, p.name, b.price AS old, n.price AS new
FROM _bak_single_eff_20260921 b
FULL JOIN (SELECT v.office_id, v.product_id, COALESCE(v.price, p.price) AS price
           FROM office_price_items v JOIN products p ON p.id = v.product_id WHERE v.office_id IN (1,3,4,9,10)) n
       ON n.office_id = b.office_id AND n.product_id = b.product_id
JOIN products p ON p.id = COALESCE(b.product_id, n.product_id)
WHERE COALESCE(b.office_id, n.office_id) IN (1,3,4,9,10) AND p.active AND p.deleted_at IS NULL
  AND (b.price IS DISTINCT FROM n.price)
ORDER BY 1, 2;
-- Hotels: what the till offers now, by tier
SELECT o AS office, CASE WHEN p.name ~* '^(modern|moderan)' THEN 'MODERNI' ELSE 'osnovni' END AS tier, count(*)
FROM unnest(ARRAY[5,7]) o
JOIN office_products op ON op.office_id = o AND op.active
JOIN products p ON p.id = op.product_id AND p.active AND p.is_service
JOIN office_price_items v ON v.office_id = o AND v.product_id = p.id
GROUP BY 1, 2 ORDER BY 1, 2;
COMMIT;
