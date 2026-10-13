-- 6.10.2026: legacy wshp InvoiceControllerBean.save() multiplied every admin
-- (office = NULL) invoice total by 1.25 regardless of company.vat, and
-- migrate_legacy copied that total. The PDFs the customers received were
-- correct (InvoicePrinter honours company.vat: Ukupno = Σ stavki + "nije u
-- sustavu PDV-a"), so only the stored total is wrong. Affected: Nimbus
-- Development (30), Beauty (6, 2023–2025), Elegance (2) = 38 invoices.
BEGIN;
UPDATE invoices i SET total = s.items
FROM (SELECT invoice_id, SUM(line_total) items FROM invoice_items GROUP BY invoice_id) s
JOIN companies co ON NOT co.vat_liable
WHERE s.invoice_id = i.id
  AND i.company_id = co.id
  AND s.items <> 0
  AND i.total = round(s.items * 1.25, 2);
COMMIT;
