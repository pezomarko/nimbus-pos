-- Two partner salons (independent owners) join the Studio Marcela brand in Nimbus:
-- companies + one office/register each, service assortment + city pricelist copied from Ilica (office 3).
DO $$
DECLARE pl bigint; c1 bigint; c2 bigint; o1 bigint; o2 bigint;
BEGIN
  SELECT price_list_id INTO pl FROM offices WHERE id = 3;

  INSERT INTO companies (name, oib, address, city, vat_liable, fiscal_env, brand_id, court, mbs, capital, board, einvoice_auto)
  VALUES ('Professional Studio Marcela d.o.o.', '69629133809', 'Hvarska ulica 10', '10000 Zagreb', false, 'disabled', 1,
          'Trgovački sud u Zagrebu', '080912997', '2.654,46 €', 'Ivan Čužić, direktor', true)
  ON CONFLICT (oib) DO NOTHING;
  INSERT INTO companies (name, oib, address, city, vat_liable, fiscal_env, brand_id, court, mbs, capital, board, einvoice_auto)
  VALUES ('Ruža Stil d.o.o.', '24799642330', 'Jaruščica 9A', '10000 Zagreb', false, 'disabled', 1,
          'Trgovački sud u Zagrebu', '081087105', '2.654,46 €', 'Ivan Čužić, direktor', true)
  ON CONFLICT (oib) DO NOTHING;
  SELECT id INTO c1 FROM companies WHERE oib = '69629133809';
  SELECT id INTO c2 FROM companies WHERE oib = '24799642330';

  IF NOT EXISTS (SELECT 1 FROM offices WHERE company_id = c1) THEN
    INSERT INTO offices (company_id, name, address, city, premises_code, active, price_list_id)
    VALUES (c1, 'Sigečica', 'Hvarska 10', '10000 Zagreb', 'SIG', true, pl) RETURNING id INTO o1;
    INSERT INTO registers (office_id, name, device_code) VALUES (o1, 'Blagajna 1', 1);
    INSERT INTO office_products (office_id, product_id, stock, active)
      SELECT o1, op.product_id, op.stock, op.active FROM office_products op JOIN products p ON p.id = op.product_id
      WHERE op.office_id = 3 AND p.is_service AND p.active AND p.deleted_at IS NULL;
  END IF;
  IF NOT EXISTS (SELECT 1 FROM offices WHERE company_id = c2) THEN
    INSERT INTO offices (company_id, name, address, city, premises_code, active, price_list_id)
    VALUES (c2, 'Jaruščica', 'Jaruščica 9A', '10000 Zagreb', 'JAR', true, pl) RETURNING id INTO o2;
    INSERT INTO registers (office_id, name, device_code) VALUES (o2, 'Blagajna 1', 1);
    INSERT INTO office_products (office_id, product_id, stock, active)
      SELECT o2, op.product_id, op.stock, op.active FROM office_products op JOIN products p ON p.id = op.product_id
      WHERE op.office_id = 3 AND p.is_service AND p.active AND p.deleted_at IS NULL;
  END IF;
END $$;
SELECT c.id, c.name, c.oib, c.vat_liable, c.fiscal_env, o.id AS office_id, o.name AS office, o.premises_code, o.price_list_id,
       (SELECT count(*) FROM office_products WHERE office_id = o.id) AS assortment,
       (SELECT count(*) FROM registers WHERE office_id = o.id) AS registers
FROM companies c LEFT JOIN offices o ON o.company_id = c.id
WHERE c.oib IN ('69629133809','24799642330') ORDER BY c.id, o.id;
