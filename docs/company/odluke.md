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

**Status: ODLUČENO za poklon bonove (26. 8. 2026.) — čeka knjigovođu i odvjetnika za provedbu; predujmovi i dalje OTVORENO**

Pravni okvir i roadmap u `../predujmovi-i-poklon-kartice.md`; kompletan
operativni plan za poklon bonove u `../poklon-bon-plan.md` (v2).

**Odluke vlasnika, 26. 8. 2026.:**

1. **Svaka firma izdaje svoje bonove** (prodane na vlastitim blagajnama;
   online i B2B izdaje Studio Marcela d.o.o.), **sve četiri firme prihvaćaju
   svaki bon**. Time je svaki bon višenamjenski vrijednosni kupon: prodaja
   bez računa/PDV-a/fiskalizacije, fiskalni račun izvođača s načinom
   plaćanja O pri iskorištenju. Iskorištenje kod izdavatelja (> 90 %) nema
   međufirmine transakcije.
2. **Provizija 3 % (+ PDV ako je izdavatelj u sustavu) samo na međufirmina
   iskorištenja**, mjesečni obračun po paru, eRačun provizije, prijeboj s
   isplatom (obrazloženje: plan §9.1).
3. Rok valjanosti **12 mj.**, reaktivacija do **6 mj.** nakon isteka,
   reaktivirani bon vrijedi još **3 mj.**; istekli saldo = prihod izdavatelja.
4. Povrat neiskorištenog bona samo u zakonskom slučaju (online, 14 dana) ili
   iznimno odlukom vlasnika, uvijek na IBAN.

**Implementirano 26. 8. 2026.** — modul u Nimbusu (plan §8.13), ugovor i
Opći uvjeti u `knowledge-base/poklon-bon/` (čekaju odvjetnika).
**Otvoreno za provedbu:** knjigovođa — konta, fiskalna oznaka kombiniranog
plaćanja, KPD provizije (u sustavu 82.99.09); odvjetnik — višestrani ugovor + Opći uvjeti +
potpisivanje (samougovaranje); Pezo — UBL kategorija O za B2B prodaju bonova
(faza 3). Predujmovi (odbitak vs storno) i dalje otvoreni.

---

## D-003 · Razdvajanje salonske potrošnje od maloprodajne zalihe

**Status: ODLUČENO (srpanj 2026.)** — vode se odvojeno. Maloprodajna
zaliha po komadu (prodaja skida, storno vraća, inventura); salonska
potrošnja samo kroz zaduženje salona isporukama, bez praćenja po komadu.
Proizvod mora imati oznaku namjene (salonski / maloprodajni / oba), a
isporuka salonu se dijeli po namjeni.
