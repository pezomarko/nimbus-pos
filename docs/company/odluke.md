# Registar poslovnih odluka

Format: jedna odluka = jedan odjeljak. Status: **OTVORENO** /
**PREDLOŽENO** / **ODLUČENO** (s datumom). Kad se odluči, ne briše se
obrazloženje — buduće rasprave počinju od zapisanog konteksta.

---

## D-001 · Maloprodajni model za salone drugih firmi

**Status: PREDLOŽENO (srpanj 2026.) — čeka potvrdu vlasnika + knjigovođe**

### Pitanje

Salon koji nije studio marcela d.o.o. prodaje Silky consumer proizvode
krajnjim kupcima. Dvije opcije:

- **(A) Kupoprodaja s maržom** — matična proda robu salonu (B2B eRačun),
  salon je preprodaje u svoje ime uz svoju maržu, vodi svoju zalihu i
  izdaje svoje fiskalizirane B2C račune.
- **(B) Matična prodaje izravno** — salon je samo skladišno-preuzimna
  točka (komisijska roba), B2C račun kupcu izdaje matična firma.

### Prijedlog: (A) kupoprodaja s maržom

Obrazloženje:

1. **Fiskalizacija i gotovina.** Kod (B) bi matična morala fiskalizirati
   prodaju na tuđem pultu: registrirati salon kao svoj poslovni prostor,
   držati svoj naplatni uređaj i blagajnu u tuđem lokalu, a radnica tuđe
   firme bi naplaćivala u ime matične (treba ugovor o posredovanju,
   odvojena ladica, odvojen utržak). Dvije blagajne dvaju OIB-a na
   jednom pultu — operativna noćna mora i magnet za nadzor.
2. **Postojeća analiza to već izbjegava.** U
   `../predujmovi-i-poklon-kartice.md` §5 komisijski model je predviđen
   samo za budući web kanal, i to izričito **"bez gotovine na pultu tuđe
   firme"** (preuzimanje unaprijed plaćenih narudžbi). Walk-in
   maloprodaja s gotovinom je upravo suprotan slučaj → (B) tamo ne stane.
3. **Čisti papiri kod (A).** Narudžba → otpremnica → **B2B eRačun**
   (ionako obvezan od 1.1.2026.) → salonova zaliha → salonov B2C račun.
   Svaka karika je standardan dokument koji Nimbus može automatski
   generirati iz modula narudžbi.
4. **PDV/transferne cijene su rješive.** Cijena matična→salon mora biti
   tržišna (povezane osobe). Ako je salon PDV obveznik, rizik čl. 33
   praktički nestaje (ima pravo odbitka); ako je mali obveznik izvan
   sustava, vrijedi upozorenje iz `../predujmovi-i-poklon-kartice.md` §7
   (osnovica = tržišna vrijednost) — maržu salona držati u razumnom,
   dokazivom rasponu i cjenik matične prema svima jednak.
5. **Jednostavnost u Nimbusu.** (A) koristi postojeći model
   (brand-cjenici, per-office zaliha, narudžbe); (B) bi tražio "strani
   ured" matične firme u tuđem prostoru i razdvajanje utrška po firmama
   na istoj kasi.

Kod (A) salon smije slobodno formirati maloprodajnu cijenu; preporuka:
jedinstveni maloprodajni cjenik na razini branda (već podržano) da kupci
u svim salonima vide istu cijenu.

### Posljedice za Nimbus (kad se potvrdi)

- Modul narudžbi dobiva korak **isporuke s otpremnicom** i, za
  među-firmine isporuke, **automatski B2B eRačun** iz otpremnice.
- Centralno skladište kao izvor (zaliha se skida kod matične, diže kod
  salona).
- Nabavna cijena (matična→salon) po cjeniku "veleprodaja" branda.

### Otvoreno uz odluku

- Visina marže/rabata za povezane salone (s knjigovođom — transferne cijene).
- Tko je mali obveznik, tko u sustavu PDV-a (utječe na čl. 33 rizik).

---

## D-002 · Predujmovi, poklon kartice, namire

**Status: OTVORENO** — pravni okvir i roadmap razrađeni u
`../predujmovi-i-poklon-kartice.md`; čekaju se odgovori knjigovođe
(§9 tamo: kontni plan, provizija, rokovi kartica, odbitak vs storno).

---

## D-003 · Razdvajanje salonske potrošnje od maloprodajne zalihe

**Status: ODLUČENO (srpanj 2026.)** — vode se odvojeno. Maloprodajna
zaliha po komadu (prodaja skida, storno vraća, inventura); salonska
potrošnja samo kroz zaduženje salona isporukama, bez praćenja po komadu.
Proizvod mora imati oznaku namjene (salonski / maloprodajni / oba), a
isporuka salonu se dijeli po namjeni.
