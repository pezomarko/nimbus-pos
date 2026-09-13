-- 13.9.2026 (Pezo): the SM salons continue the wshp numbering on device 4
-- instead of starting Blagajna 5 at 1. Preconditions (checked below): no
-- receipt or any other row on the Blagajna 5 registers, counters on the
-- Blagajna 4 rows equal the last wshp number of 2026.
BEGIN;

-- Guard: nothing was ever issued on a Blagajna 5.
DO $$
DECLARE n bigint;
BEGIN
  SELECT count(*) INTO n FROM invoices i JOIN registers r ON r.id = i.register_id
   WHERE r.device_code = 5 AND r.office_id IN (1,3,4,5,7);
  IF n > 0 THEN RAISE EXCEPTION 'Blagajna 5 already has % receipts — abort', n; END IF;
END $$;

-- Reactivate Blagajna 4, carrying over the printer settings of Blagajna 5.
UPDATE registers o
   SET active = true,
       printer_mode = n.printer_mode, printer_addr = n.printer_addr, printer_width = n.printer_width,
       printer_charset = n.printer_charset, printer_cut = n.printer_cut, printer_drawer = n.printer_drawer
  FROM registers n
 WHERE o.office_id = n.office_id AND o.device_code = 4 AND n.device_code = 5 AND n.active
   AND o.office_id IN (1,3,4,5,7);

-- Retire Blagajna 5.
UPDATE registers SET active = false, name = 'Blagajna 5 (nekorištena)'
 WHERE device_code = 5 AND office_id IN (1,3,4,5,7);

-- Counters: continue from the last number issued in 2026 on each device 4.
INSERT INTO invoice_counters (register_id, year, last_number)
SELECT r.id, 2026, COALESCE(MAX(i.number), 0)
  FROM registers r
  LEFT JOIN invoices i ON i.register_id = r.id
       AND EXTRACT(year FROM i.issued_at AT TIME ZONE 'Europe/Zagreb') = 2026
 WHERE r.device_code = 4 AND r.office_id IN (1,3,4,5,7)
 GROUP BY r.id
ON CONFLICT (register_id, year) DO UPDATE
   SET last_number = GREATEST(invoice_counters.last_number, EXCLUDED.last_number);

SELECT o.name AS office, r.name, r.device_code, r.active, r.printer_mode, r.printer_width,
       c.last_number AS counter_2026
  FROM registers r JOIN offices o ON o.id = r.office_id
  LEFT JOIN invoice_counters c ON c.register_id = r.id AND c.year = 2026
 WHERE r.office_id IN (1,3,4,5,7) AND r.device_code IN (4,5)
 ORDER BY o.id, r.device_code;

COMMIT;
