-- Uplatnica (HUB3A) na dnu PDF računa — opcionalno po tvrtki, zadano
-- isključeno; uplatnica je uvijek dostupna kao zaseban ispis.

ALTER TABLE companies ADD COLUMN pdf_payment_slip BOOLEAN NOT NULL DEFAULT FALSE;
