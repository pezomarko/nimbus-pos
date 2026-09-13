-- nimbus_pos — 9.9.2026: new service "POTPUNA TRANSFORMACIJA BOJE" 250 € in every Studio Marcela salon office
-- (all active brand-1 offices except the Webshop: Galleria, Ilica, Prečko, Rixos, Sheraton, Sigečica, Jaruščica).
-- Group "Bojanje i kemijski procesi", huge-stock convention (9999999), price 250 on every brand-1 price list.
-- service_uuid mirrors the wshp `silky` row (wshp-web/src/main/resources/db/migration/add_potpuna_transformacija_boje.sql).
-- Per environment (local / test / prod), idempotent — not a migration.
\encoding UTF8
BEGIN;
DO $$
DECLARE pid bigint; gid bigint; r record;
BEGIN
  SELECT id INTO pid FROM products WHERE brand_id = 1 AND is_service AND name = 'POTPUNA TRANSFORMACIJA BOJE';
  IF pid IS NULL THEN
    SELECT id INTO gid FROM product_groups WHERE brand_id = 1 AND name = 'Bojanje i kemijski procesi';
    INSERT INTO products (name, price, vat_rate, is_service, active, brand_id, kpd, unit, purpose, sort_key, group_id, web_visible, service_uuid)
    VALUES ('POTPUNA TRANSFORMACIJA BOJE', 250, 25.00, true, true, 1, '96.21.11', 'kom', 'both', 100000, gid, true,
            '4a32d714-a525-4cc2-913d-5d409ece3b26')
    RETURNING id INTO pid;
  END IF;
  FOR r IN SELECT o.id FROM offices o JOIN companies c ON c.id = o.company_id
           WHERE c.brand_id = 1 AND o.active AND NOT o.is_warehouse AND o.name <> 'Webshop' LOOP
    INSERT INTO office_products (office_id, product_id, stock, desired_stock, active)
    VALUES (r.id, pid, 9999999, 9999999, true)
    ON CONFLICT (office_id, product_id) DO UPDATE SET active = true;
  END LOOP;
  INSERT INTO price_list_items (price_list_id, product_id, price)
  SELECT id, pid, 250 FROM price_lists WHERE brand_id = 1
  ON CONFLICT (price_list_id, product_id) DO NOTHING;
END $$;
COMMIT;
SELECT p.id, p.name, p.price, p.group_id, op.office_id, o.name AS office, pli.price AS list_price
FROM products p JOIN office_products op ON op.product_id = p.id JOIN offices o ON o.id = op.office_id
LEFT JOIN price_list_items pli ON pli.product_id = p.id AND pli.price_list_id = o.price_list_id
WHERE p.name = 'POTPUNA TRANSFORMACIJA BOJE' ORDER BY op.office_id;
