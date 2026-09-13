-- nimbus_pos — 13.9.2026 cutover: the only wshp items the legacy sync could not match.
--  * Silky Deco 9 Tones 500g / Silky Never Yellow prašak 500g: NOT added — their EANs already belong
--    to Nimbus products 301 "Izbjeljivač- ljubičasti" and 112 "Izbjeljivač- bijeli" (same goods, old
--    names, stocked and priced). The wshp rows were never in any office assortment.
--  * 14 "MARCELA HAIR – …" / "PODIZANJE EKSTENZIJA – …" package services: DISABLED in wshp since
--    6.9.2026 (replaced by per-strand rows that Nimbus already has). Created INACTIVE (never on the
--    kasa) so old invoice lines and the sync match by name/service_uuid instead of falling to text.
-- Idempotent by name. Apply per environment: psql "$DATABASE_URL" -f this_file.sql
\encoding UTF8
BEGIN;
DO $$
DECLARE gid bigint; r record;
BEGIN
  SELECT id INTO gid FROM product_groups WHERE brand_id = 1 AND name = 'Ekstenzije, trepavice, obrve';
  FOR r IN SELECT * FROM (VALUES
      ('MARCELA HAIR – VOLUMEN, prirodne nijanse (oko 75 pramenova; kosa i ugradnja)',    380, '51e15c00-d6f2-489b-967e-c791f93d4627'),
      ('MARCELA HAIR – VOLUMEN, platinasto plava',                                         450, '6e8c8ac3-af9c-422b-b092-81569d3d0a8f'),
      ('MARCELA HAIR – DUGA KOSA, prirodne nijanse (oko 125 pramenova; kosa i ugradnja)', 630, '2d854cbd-5b7b-40b6-b634-19104a88e5d2'),
      ('MARCELA HAIR – DUGA KOSA, platinasto plava',                                       750, '625e572d-4e8d-420c-a5ed-e420c91c799f'),
      ('MARCELA HAIR – GLAM, prirodne nijanse (oko 150 pramenova; kosa i ugradnja)',      750, 'c5fd8cfa-bbe2-4e14-8bf0-76d7aad9d08c'),
      ('MARCELA HAIR – GLAM, platinasto plava',                                            900, '1968cd1d-7842-4cce-b3de-e5259560a3ee'),
      ('MARCELA HAIR – MEGA GLAM, prirodne nijanse (oko 200 pramenova; kosa i ugradnja)',1000, 'ebc54472-fa89-43b0-8123-a42e640a6960'),
      ('MARCELA HAIR – MEGA GLAM, platinasto plava',                                      1200, 'b84b1ad4-1d91-4104-918a-0a2eb2cd7f9e'),
      ('MARCELA HAIR – TAPE SUSTAV, prirodne nijanse (oko 40 traka; kosa i ugradnja)',    320, '76661592-f75e-48bf-89f9-6df2f1062c2d'),
      ('PODIZANJE EKSTENZIJA – VOLUMEN',    230, '3d04bd12-beef-4849-beee-ca521cf5cc82'),
      ('PODIZANJE EKSTENZIJA – DUGA KOSA',  380, '20b3bf3c-acc5-4c0b-b261-2fd50d817e76'),
      ('PODIZANJE EKSTENZIJA – GLAM',       450, 'ca62bb8b-86b6-4198-95c7-fe02ffdf1459'),
      ('PODIZANJE EKSTENZIJA – MEGA GLAM',  600, '5040168f-275b-49f8-864a-f7c894ebdad1'),
      ('PODIZANJE EKSTENZIJA – TAPE',       120, '202d3860-7d78-43bd-98c3-af55f4e4c005')
    ) AS t(name, price, uuid) LOOP
    IF NOT EXISTS (SELECT 1 FROM products WHERE brand_id = 1 AND name = r.name AND deleted_at IS NULL) THEN
      INSERT INTO products (name, price, vat_rate, is_service, active, brand_id, kpd, unit, purpose, sort_key, group_id, web_visible, service_uuid)
      VALUES (r.name, r.price, 25.00, true, false, 1, '96.21.11', 'kom', 'both', 100000, gid, false, r.uuid::uuid);
    END IF;
  END LOOP;
END $$;
COMMIT;
SELECT p.id, p.name, p.active, p.sku, p.group_id,
       (SELECT count(*) FROM office_products op WHERE op.product_id = p.id) AS offices,
       (SELECT count(*) FROM price_list_items i WHERE i.product_id = p.id) AS lists
FROM products p WHERE p.brand_id = 1 AND (p.name LIKE 'MARCELA HAIR – %' OR p.name LIKE 'PODIZANJE EKSTENZIJA – %')
ORDER BY p.active DESC, p.id;
