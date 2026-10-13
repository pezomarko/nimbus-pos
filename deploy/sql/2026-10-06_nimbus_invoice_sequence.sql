-- 6.10.2026: Nimbus Development's legacy fakture (1-2026-1 … 6-2026-1) were
-- imported onto the inactive legacy register 16 (device 99), so the live
-- register 17 started 2026 at 1. Continue the yearly sequence: the first POS
-- invoice becomes 7/NIM/1 and the counter follows.
BEGIN;
UPDATE invoices SET number = 7, display_number = '7/NIM/1'
 WHERE id = 30405 AND display_number = '1/NIM/1' AND register_id = 17;
UPDATE invoice_counters SET last_number = 7 WHERE register_id = 17 AND year = 2026 AND last_number = 1;
COMMIT;
