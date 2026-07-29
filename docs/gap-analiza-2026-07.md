# Nimbus POS — gap analiza (srpanj 2026.)

> **Status 24.7.2026.: implementirano.** P0 (KPD šifre, napojnice, zaprimanje
> eRačuna + inbox, automatski B2B eRačun, praćenje naplate + CSV izvozi,
> upozorenje na istek certifikata, eskalacija zapelih fiskalizacija,
> blagajnički maksimum), P1 (skladišta, interni prijenosi s razduženjem,
> primka/otpremnica/međuskladišnica/inventura s PDF A4 + 80 mm + HTML,
> nabavne cijene, knjiga popisa, automatski B2B račun uz otpremnicu) i P2
> (tablet layout, touch targeti ≥44 px, idempotentan checkout + hx-sync,
> indikatori, uplaćeno/povrat, PIN numpad, offline banner + čuvanje košarice,
> navigacija s tekstom + odjava na mobitelu). Otvoreno: P3 (predujmovi,
> poklon kartice — čeka knjigovođu) te potvrda točnog API puta za ulazne
> eRačune kod ePoslovanja. Detalji u README-u.

Analiza stanja: UX kase (tablet-first), usklađenost s fiskalizacijom
1.0 + 2.0 i PDV-om, te praznine za distribucijski posao (Silky).
Reference `datoteka:linija` pokazuju na uzrok u kodu.

Sažetak: **fiskalizacija 1.0 je solidna** (ZKI u transakciji, atomsko
numeriranje, storno, retry). **Fiskalizacija 2.0 ima dvije rupe koje su
već na snazi** (KPD šifre, zaprimanje eRačuna + eIzvještavanje).
**Distribucijski dio praktički ne postoji** (nema skladišta, dokumenata,
nabavnih cijena). **UX kase je funkcionalan ali nije tablet-first** —
portret-tablet dobije mobilni layout s košaricom ispod cijele mreže.

---

## A. UX kase — tablet-first (prioritetno po utjecaju)

Sretna vijest: najčešća prodaja (1 usluga + gotovina) su **2 dodira**
(usluge su predselektirane, `pos.rs:164`). Problemi su oko toga:

1. **Ne postoji tablet layout.** Samo 2 breakpointa (`app.css:81` @768,
   `app.css:172` @900). Landscape tablet dobije desktop, **portret
   tablet dobije mobilni layout**: košarica je u DOM-u ispod cijele
   mreže proizvoda (`pos.html:22-26`), pa se do UKUPNO i naplate
   skrola kroz sve artikle nakon svakog dodavanja. Rješenje: trajna
   donja traka s totalom + naplatom, ili sticky panel i za portret.
2. **Premali touch targeti.** Košarica −/+ je **26×26 px**
   (`app.css:235`) — najčešća radnja ima najmanju metu; `.btn.sm`
   ~28 px (filteri, ⇄ Operater, redovi kupaca/operatera); bazni `.btn`
   ~38 px. Minimum za prste je 44–48 px; veliki su samo checkout
   gumbi i pločice (ispravno).
3. **Dupli submit i izgubljene stavke.** Gotovina/Kartica/Virman su tri
   gumba s `hx-disabled-elt="this"` — brzi dodir na dva različita =
   **dva računa** (nema idempotency ključa, `pos_cart.html:68-79`).
   Pločice nemaju ni `hx-sync`: dva brza dodira šalju isti stari
   `cart_json` i druga pobjeđuje — **stavka nestane**
   (`pos_grid.html:12`, `pos_cart.html:2`).
4. **Nula povratne informacije u letu.** `.htmx-indicator` CSS postoji
   (`app.css:262`), ali ga nijedan POS template ne renderira; na sporom
   wifiju dodir na pločicu ne pokazuje ništa → kasirka dodiruje opet
   (v. točku 3).
5. **Nema uplaćeno/povrat za gotovinu** — nigdje se ne unosi primljeni
   iznos ni ne računa ostatak (`checkout_done.html` nosi samo total).
6. **iPad zoom na svakom polju**: svi inputi su 15.2 px (`app.css:139`),
   ispod praga od 16 px → Safari zumira viewport na fokus (tražilica,
   popusti, PIN).
7. **Odjava nedostupna na portretu** — logout živi u sidebaru koji je
   `display:none` ispod 768 px (`app.css:89`); zajednički tablet ostaje
   bez odjave. Donja navigacija = **10 emojija bez teksta**
   (`shell.html:7-23`) — Kasa/Blagajna/Računi se pogađaju.
8. **Greške samo kao prolazni toast (3.5 s)** — 422 fragmenti se nikad
   ne swapaju (htmx default), pa i krivi PIN samo bljesne
   (`app.js:18-28`, `pos_operators.html:38`). Treba trajni banner za
   offline stanje i inline greške.
9. **PIN preko OS tipkovnice** umjesto velikog ekranskog numpada;
   redovi operatera ~26 px (`pos_operators.html:3`).
10. Sitnice: popust se preračuna tek na blur; "loyalty" (engleski) u
    kasi (`pos_cart.html:27`); hover stilovi se "lijepe" na dodir (nema
    `@media(hover:hover)`).

Offline: sw.js kešira samo GET; checkout offline je odbijen (svjesna i
ispravna odluka — fiskalni račun bez sata/CIS-a ne smije nastati,
`sw.js:4-7`), ali košarica preživi samo u DOM-u — reload je gubi, a
jedini signal je toast. Treba trajni "offline" banner + čuvanje košarice
u localStorage.

## B. Fiskalizacija 1.0 — što valja, što fali

Valja (provjereno u kodu): ZKI unutar prodajne transakcije
(`pos.rs:718`), atomski brojač po blagajni/godini (`pos.rs:611-620`),
format broja `N/PROSTOR/UREĐAJ`, storno kao fiskalizirani proturačun s
povratom zalihe (`invoices.rs:329-469`), sweeper s `NakDost=true` svake
2 min (`fiscal/mod.rs:307-336`), QR s prelaskom zki→jir, po-firmi cert +
test/prod okruženje, `vat_liable` (mali obveznik) korektno na poruci,
računu i eRačunu. **Virmani (T) se već fiskaliziraju kao i sve ostalo**
(nema grananja po načinu plaćanja) — usklađeno s proširenjem obveze na
sva plaćanja od 1.1.2026.

Praznine:

1. **Napojnica — ne postoji nigdje** (nula tragova u kodu). Novi Zakon
   od 2026. predviđa evidentiranje bezgotovinskih napojnica kroz sustav
   fiskalizacije; za salone su napojnice svakodnevica. Treba: polje na
   naplati (kartica/prijenos), fiskalna poruka, iskaz na računu i u
   prometu blagajne (odvojeno od utrška).
2. **Sweeper nikad ne odustane i nikog ne zove.** Retry zauvijek na
   120 s; `fiscal_attempts` se piše ali ne čita. Zakonski rok za
   naknadnu dostavu je 2 dana — treba eskalacija (upozorenje na
   dashboardu + notifikacija) kad je račun nefiskaliziran npr. > 12 h,
   i posebno stanje za trajno neuspjele.
3. **Nema provjere isteka FINA certifikata** (`not_after` se nigdje ne
   gleda). Cert istekne → fiskalizacija tiho umre. Treba upozorenje
   60/30/7 dana unaprijed na Postavkama i dashboardu.
4. **Lozinka certifikata u plaintextu** u bazi
   (`companies.fiscal_cert_pass`, `0001_init.sql:24-26`) — barem
   envelope-enkripcija ključem iz `.env`.
5. **Izmjena načina plaćanja** (kupac ipak plati karticom umjesto
   evidentirane gotovine) — poruka nije podržana; danas jedino storno +
   novi račun. Nisko prioritetno, ali postojeći zakonit mehanizam.
6. **Blagajnički maksimum** — nema ni postavke ni upozorenja pri
   "Gotovina u blagajni" iznad limita firme.
7. **Izvozi za knjigovođu ne postoje** (nema CSV/XML, nema knjige
   izlaznih računa I-RA). Mjesečni paket: I-RA po firmi + rekapitulacija
   PDV-a po stopama + promet po načinu plaćanja, CSV/PDF.
8. Presjek dana je samo ispis ("PROMET BLAGAJNE") — nema zaključka dana
   koji zaključava period ni rednog broja presjeka. Nije zakonska
   obveza, ali olakšava kontrolu utrška.
9. Provjeriti (s knjigovođom): treba li na računu i **OIB operatera** —
   danas se ispisuje samo ime (`escpos.rs:301`), OIB ide samo u CIS
   poruku. Po starom zakonu dovoljna je "oznaka operatera"; potvrditi
   da novi pravilnik nije postrožio.

## C. Fiskalizacija 2.0 — rupe koje su VEĆ na snazi (od 1.1.2026.)

Implementirano: UBL 2.1 CIUS-2025, Invoice 380 / CreditNote 381 s
referencom na original, operater kao SellerContact s OIB-om,
UNCL4461 šifre plaćanja, FRE/HRFISK20Data za male obveznike, po-firmi
ePoslovanje API ključ. To je dobra jezgra, ali:

1. **KPD šifre — KRITIČNO.** Od 1.1.2026. svaka stavka eRačuna mora
   nositi KPD šifru (Klasifikacija proizvoda po djelatnostima); u
   UBL-u nema nikakve `CommodityClassification` (`einvoice.rs:302` —
   stavka nosi samo ime). Treba: `products.kpd` polje (+ default po
   kategoriji, npr. frizerske usluge 96.02, Silky proizvodi po
   asortimanu), unos u admin, emitiranje u UBL.
2. **Zaprimanje eRačuna ne postoji** — postoji samo send + status
   (`einvoice.rs`). Od 1.1.2026. svi poslovni subjekti (i mali
   obveznici!) moraju **zaprimati eRačune i fiskalizirati zaprimanje**.
   Naši saloni-firme će zaprimati eRačune matične (D-001!). Minimalno:
   povlačenje inboxa preko ePoslovanje API-ja s prikazom u aplikaciji;
   provjeriti što od fiskalizacije zaprimanja posrednik radi
   automatski.
3. **eIzvještavanje** — podaci o **naplati** računa dostavljaju se
   Poreznoj do 20. u mjesecu za prethodni mjesec (tuzemni B2B), i
   podatak o **odbijanju** eRačuna. U aplikaciji ne postoji ni
   evidencija naplate eRačuna (samo status s posrednika). Razjasniti s
   ePoslovanjem što pokrivaju; ostatak ugraditi (oznaka "naplaćen" +
   datum na računu, API poziv ili mjesečni izvoz).
4. **Slanje eRačuna je ručni gumb** (`invoices.rs:560`) — za obvezni
   B2B promet (matična→saloni) treba automatsko slanje pri izdavanju,
   automatski CreditNote pri stornu, periodičko osvježavanje statusa i
   alarm za odbijene.
5. **Predujmovi**: nema BT-112/113/115 ni veze avansni↔konačni — blokira
   roadmap iz `predujmovi-i-poklon-kartice.md` §8.

Izvori (provjereno 24.7.2026.): [Porezna — izdavanje i primanje eRačuna](https://porezna-uprava.gov.hr/hr/izdavanje-i-primanje-eracuna-i-fiskalizacija-eracuna/8047),
[Porezna — izvještajni sustav](https://porezna-uprava.gov.hr/hr/izvjestajni-sustav/8051),
[KPD obveza](https://fira.finance/hr/novosti/kpd-2025/),
[rokovi i obveze](https://expertise.hr/fiskalizacija-2-0-kljucne-promjene-rokovi-i-obveze-za-eracune-od-2026/),
[napojnice u novom zakonu](https://www.infin.hr/fiskalizacija-racuna-u-krajnjoj-potrosnji-u-2026/).

## D. Distribucija i skladište — uglavnom neizgrađeno

Stanje: zaliha postoji samo kao `office_products.stock` po uredu, s
urednim ledgerom `stock_movements` (`0005:20-36`) — to je dobra podloga.
Ali:

1. **Nema skladišta kao entiteta.** Hijerarhija je brand→firma→ured→
   blagajna; "centralno skladište" bi danas bio samo još jedan ured.
   Narudžbe idu isključivo vanjski dobavljač → ured, **isporuka samo
   povećava odredište** (`orders.rs:317-340`) — izvorna strana se nikad
   ne razdužuje, pa prijenos među uredima/firmama nije ni predstavljiv.
2. **Nema dokumenata.** Otpremnica, primka, međuskladišnica, inventura,
   zapisnik o promjeni cijena: **0 tragova**. Postoje samo narudžbenica
   (HTML A4 browser-print) i cjenik. Zahtjev je svaki dokument u
   **PDF A4 + 80 mm + HTML** — danas ne postoji nikakav server-side PDF
   (nema PDF crate-a), a CloudPRNT/ESC-POS zna ispisati samo račun i
   presjek blagajne (`print.rs:185-193`).
3. **Nema nabave (uvoz iz Italije).** `suppliers` tablica postoji ali
   bez cijena; nema ulazne kalkulacije, nabavne cijene nigdje u shemi →
   nema marže/COGS-a; "vrijednost zalihe" je po prodajnim cijenama
   (`inventory.rs:82`). Bez nabavne vrijednosti ne može se voditi ni
   **knjiga popisa robe** koju Zakon o trgovini traži za maloprodaju u
   salonima ([RIF](https://www.rif.hr/obvezna-evidencija-o-stanju-robe-u-trgovini-na-malo-knjiga-popisa-ili-slicna-evidencija/)) — compliance rupa maloprodajnog kraka.
4. **Nema veze narudžba→račun/eRačun** (`invoices` nema `order_id`) —
   a D-001 model (A) traži: narudžba → otpremnica → automatski B2B
   eRačun → primka kod salona.
5. **Salonska vs. maloprodajna namjena**: postoji samo `is_service`;
   usluge "troše" sentinel zalihu 99999999 (hack za sortiranje,
   `0006`); salonska potrošnja se vodi jedino ručnim otpisom. Treba
   oznaka namjene proizvoda (salonski/maloprodajni/oba) i razdvajanje
   pri isporuci — v. odluku D-003.
6. Nema jedinica mjere (sve je implicitno "kom").

## E. Prioritetni redoslijed

**P0 — usklađenost, već kasni (obveze na snazi od 1.1.2026.):**
KPD šifre na proizvodima + u UBL-u · zaprimanje eRačuna + eIzvještavanje
(naplata/odbijanje; razjasniti pokriće s ePoslovanjem) · upozorenje na
istek certifikata · eskalacija zapelih fiskalizacija · napojnice.

**P1 — distribucijski posao (blokira Silky tok):**
skladište kao izvor + prijenosi s razduženjem izvora · dokumenti
(otpremnica, primka, međuskladišnica, inventura) s PDF A4 + 80 mm +
HTML · nabavna cijena + ulazna kalkulacija + knjiga popisa robe ·
automatski B2B eRačun iz među-firmine isporuke (nakon potvrde D-001) ·
jedinice mjere.

**P2 — tablet-first UX kase:**
tablet layout s uvijek vidljivim totalom/naplatom · touch targeti
≥48 px · idempotentni checkout + `hx-sync` · indikator u letu ·
uplaćeno/povrat · logout na portretu + tekst u navigaciji · 16 px
inputi · trajni offline banner + košarica u localStorage · ekranski
PIN numpad.

**P3 — novi moduli:** predujmovi, poklon/vrijednosne kartice, namire —
po roadmapu u `predujmovi-i-poklon-kartice.md` §8 (čeka knjigovođu, §9).
