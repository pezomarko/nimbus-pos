-- Podaci o subjektu za preostale subjekte (nastavak 0017; sudski registar
-- odnosno obrtni registar, kolovoz 2026.).

UPDATE companies SET
    court   = 'Trgovački sud u Zagrebu',
    mbs     = '080950864',
    capital = '10,00 kn (1,33 €)',
    board   = 'Sanja Križanić, direktor',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '59289244339'; -- AUTOOTPAD KARAMBOL j.d.o.o.

-- Obrt: nema temeljnog kapitala ni uprave; MBO + registarsko tijelo.
UPDATE companies SET
    court   = 'Upravni odjel za gospodarstvo i turizam, Zadar',
    mbs     = '98661418',
    bank    = 'Zagrebačka banka d.d., Zagreb'
WHERE oib = '69870660591'; -- Nimbus Development, obrt, vl. Marko Pezo
