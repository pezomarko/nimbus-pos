-- Podaci o subjektu iz sudskog registra — ZTD čl. 21 traži ih na poslovnom
-- papiru i e-mailu: sud registra + MBS, banka i račun, temeljni kapital,
-- članovi uprave. Prazno = ne prikazuje se (obrt nema MBS ni kapital).
ALTER TABLE companies
    ADD COLUMN court   text NOT NULL DEFAULT '',
    ADD COLUMN mbs     text NOT NULL DEFAULT '',
    ADD COLUMN capital text NOT NULL DEFAULT '',
    ADD COLUMN board   text NOT NULL DEFAULT '',
    ADD COLUMN bank    text NOT NULL DEFAULT '';

-- Izvor: sudski registar, izvodi "podaci o subjektu" (kolovoz 2026.).
UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '080718302',
    capital = '20.000,00 kn (2.654,46 €)',
    board   = 'Jadranka Pezo, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '47523637355'; -- STUDIO MARCELA d.o.o.

UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '080942240',
    capital = '20.000,00 kn (2.654,46 €)',
    board   = 'Jadranka Pezo, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '10944757992'; -- BEAUTY STUDIO MARCELA d.o.o.

UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '081292260',
    capital = '20.000,00 kn (2.654,46 €)',
    board   = 'Jadranka Pezo, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '58443443405'; -- STUDIO MARCELA PREMIUM d.o.o.

UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '081558643',
    capital = '2.500,00 €',
    board   = 'Jadranka Pezo, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '58853491132'; -- Studio Marcela Elegance d.o.o.
