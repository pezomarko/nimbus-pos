-- Datum isporuke (čl. 79 Zakona o PDV-u: on the invoice when it differs from
-- the issue date) — set at checkout for transfer invoices or edited later on
-- the invoice page. NULL = same as the issue date.
ALTER TABLE invoices ADD COLUMN delivery_date date;
