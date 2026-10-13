-- 0017/0018 ran before the legacy import re-created the companies on prod, so
-- the ZTD čl. 21 register data ended up empty for the six imported firms.
-- Re-apply it (only where still empty) and add the phone shown on the A4
-- invoice header (wshp printed "Tel: …" next to the OIB).
ALTER TABLE companies ADD COLUMN IF NOT EXISTS phone text NOT NULL DEFAULT '';

UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '080718302',
    capital = '20.000,00 kn (2.654,46 €)',
    board   = 'Jadranka Pezo, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '47523637355' AND court = ''; -- STUDIO MARCELA d.o.o.

UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '080942240',
    capital = '20.000,00 kn (2.654,46 €)',
    board   = 'Jadranka Pezo, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '10944757992' AND court = ''; -- BEAUTY STUDIO MARCELA d.o.o.

UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '081292260',
    capital = '20.000,00 kn (2.654,46 €)',
    board   = 'Jadranka Pezo, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '58443443405' AND court = ''; -- STUDIO MARCELA PREMIUM d.o.o.

UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '081558643',
    capital = '2.500,00 €',
    board   = 'Jadranka Pezo, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '58853491132' AND court = ''; -- Studio Marcela Elegance d.o.o.

UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '080950864',
    capital = '10,00 kn (1,33 €)',
    board   = 'Sanja Križanić, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '59289244339' AND court = ''; -- AUTOOTPAD KARAMBOL j.d.o.o.

UPDATE companies SET
    court   = 'Upravni odjel za gospodarstvo i turizam, Zadar',
    mbs     = '98661418',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '69870660591' AND court = ''; -- Nimbus Development, obrt, vl. Marko Pezo

UPDATE companies SET phone = '092 1826 736'
WHERE oib IN ('47523637355', '10944757992', '58443443405', '58853491132', '69870660591') AND phone = '';
UPDATE companies SET phone = '098 551 957'
WHERE oib = '59289244339' AND phone = '';
