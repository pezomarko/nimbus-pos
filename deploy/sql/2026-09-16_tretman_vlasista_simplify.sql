-- nimbus_pos — 16.9.2026 (Pezo): scalp treatment simplified to ONE add-on line.
--   TRETMAN VLASIŠTA 15 € (was "TRETMAN VLASIŠTA UZ USLUGU") — rung next to any service;
--   35 € "s fen frizurom" = FEN FRIZURA + TRETMAN VLASIŠTA on the receipt (no own tile).
-- The 20 € standalone and 35 € combined tiles from 2026-09-15_tretman_vlasista.sql are soft-deleted
-- (deleted_at, inactive) and their one-member service_families removed; booking services 91-93 are
-- gone (booking/drop-tretman-vlasista-services.sql), so booking_service_id is cleared.
-- Per environment (local / test / prod), idempotent — not a migration.
\encoding UTF8
BEGIN;
DO $$
DECLARE pid bigint; keep bigint;
BEGIN
  IF EXISTS (SELECT 1 FROM invoice_items ii JOIN products p ON p.id = ii.product_id
             WHERE p.brand_id = 1 AND p.is_service AND p.name IN ('TRETMAN VLASIŠTA', 'TRETMAN VLASIŠTA I FRIZURA')
               AND p.deleted_at IS NULL AND p.family_id IS NOT NULL) THEN
    RAISE EXCEPTION 'receipts reference the 20/35 € scalp tiles — keep them';
  END IF;
  -- families of the two retired tiles (products.family_id -> NULL via ON DELETE SET NULL)
  DELETE FROM service_families WHERE brand_id = 1 AND name IN ('TRETMAN VLASIŠTA', 'TRETMAN VLASIŠTA I FRIZURA');
  FOR pid IN SELECT id FROM products WHERE brand_id = 1 AND is_service AND deleted_at IS NULL
                                       AND name IN ('TRETMAN VLASIŠTA', 'TRETMAN VLASIŠTA I FRIZURA') LOOP
    DELETE FROM price_list_items WHERE product_id = pid;
    DELETE FROM office_products WHERE product_id = pid;
    UPDATE products SET active = false, web_visible = false, deleted_at = now(), name = name || ' (ukinuto 16.9.2026)'
     WHERE id = pid;
  END LOOP;
  -- the surviving add-on line
  SELECT id INTO keep FROM products WHERE brand_id = 1 AND is_service AND deleted_at IS NULL AND name = 'TRETMAN VLASIŠTA UZ USLUGU';
  IF keep IS NOT NULL THEN
    UPDATE products SET name = 'TRETMAN VLASIŠTA' WHERE id = keep;
    UPDATE service_families SET name = 'TRETMAN VLASIŠTA', booking_service_id = NULL WHERE brand_id = 1 AND name = 'TRETMAN VLASIŠTA UZ USLUGU';
  END IF;
END $$;
COMMIT;
SELECT p.id, p.name, p.price, p.active, p.deleted_at IS NOT NULL AS deleted, p.family_id,
       (SELECT count(*) FROM office_products op WHERE op.product_id = p.id) AS offices,
       (SELECT count(*) FROM price_list_items pli WHERE pli.product_id = p.id) AS lists
FROM products p WHERE p.name LIKE 'TRETMAN VLASIŠTA%' ORDER BY p.id;
SELECT id, name, booking_service_id FROM service_families WHERE name LIKE 'TRETMAN VLASI%';
