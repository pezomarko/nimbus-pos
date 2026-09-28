-- nimbus_pos — 15.9.2026: scalp treatment (Trivix / Energizing protocol) as three service tiles in every
-- Studio Marcela salon office (all active brand-1 offices except the Webshop), group "Njega kose i tretmani":
--   TRETMAN VLASIŠTA UZ USLUGU 15 € · TRETMAN VLASIŠTA 20 € · TRETMAN VLASIŠTA I FRIZURA 35 €
-- Huge-stock convention (99999999, see migration 0006), explicit price on every brand-1 price list.
-- service_uuid + booking_service_id mirror booking `services` 91/92/93 (booking/add-tretman-vlasista.sql)
-- and the wshp rows (wshp-web/src/main/resources/db/migration/add_tretman_vlasista.sql).
-- One-member service_families rows so the booking link exists (pattern of 2026-09-05_booking_service_links.sql).
-- Per environment (local / test / prod), idempotent — not a migration.
\encoding UTF8
BEGIN;
DO $$
DECLARE gid bigint; pid bigint; fid bigint; r record; s record;
BEGIN
  SELECT id INTO gid FROM product_groups WHERE brand_id = 1 AND name = 'Njega kose i tretmani';
  IF gid IS NULL THEN RAISE EXCEPTION 'product group "Njega kose i tretmani" not found'; END IF;
  FOR s IN SELECT * FROM (VALUES
      ('TRETMAN VLASIŠTA UZ USLUGU', 15.00, 'b8a45b2b-239c-46a3-bd8a-0191ce45096e', 91),
      ('TRETMAN VLASIŠTA',           20.00, 'a09b9a73-3a55-4389-8194-d071879b288e', 92),
      ('TRETMAN VLASIŠTA I FRIZURA', 35.00, '86608e53-b9b0-4db9-8d25-31671a082612', 93)
    ) AS v(name, price, uuid, bid) LOOP
    SELECT id INTO pid FROM products WHERE brand_id = 1 AND is_service AND name = s.name AND deleted_at IS NULL;
    IF pid IS NULL THEN
      INSERT INTO products (name, price, vat_rate, is_service, active, brand_id, kpd, unit, purpose, sort_key, group_id, web_visible, service_uuid)
      VALUES (s.name, s.price, 25.00, true, true, 1, '96.21.11', 'kom', 'both', 100000, gid, true, s.uuid)
      RETURNING id INTO pid;
    END IF;
    FOR r IN SELECT o.id FROM offices o JOIN companies c ON c.id = o.company_id
             WHERE c.brand_id = 1 AND o.active AND NOT o.is_warehouse AND o.name <> 'Webshop' LOOP
      INSERT INTO office_products (office_id, product_id, stock, desired_stock, active)
      VALUES (r.id, pid, 99999999, 99999999, true)
      ON CONFLICT (office_id, product_id) DO UPDATE SET active = true;
    END LOOP;
    INSERT INTO price_list_items (price_list_id, product_id, price)
    SELECT id, pid, s.price FROM price_lists WHERE brand_id = 1
    ON CONFLICT (price_list_id, product_id) DO NOTHING;
    INSERT INTO service_families (brand_id, name, group_id, booking_service_id)
    VALUES (1, s.name, gid, s.bid)
    ON CONFLICT (brand_id, name) DO UPDATE SET booking_service_id = EXCLUDED.booking_service_id
    RETURNING id INTO fid;
    UPDATE products SET family_id = fid WHERE id = pid AND family_id IS NULL;
  END LOOP;
END $$;
COMMIT;
SELECT p.id, p.name, p.price, f.booking_service_id, count(op.office_id) AS offices,
       (SELECT count(*) FROM price_list_items pli WHERE pli.product_id = p.id) AS lists
FROM products p LEFT JOIN service_families f ON f.id = p.family_id
LEFT JOIN office_products op ON op.product_id = p.id AND op.active
WHERE p.name LIKE 'TRETMAN VLASIŠTA%' GROUP BY 1,2,3,4 ORDER BY p.price;
