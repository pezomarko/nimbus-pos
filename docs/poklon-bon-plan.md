# Poklon bon — plan implementacije, računovodstvo, ugovor i mjesečne namire

Verzija 2 — 26. 8. 2026. **Model s više izdavatelja** (odluka vlasnika
26. 8.). **Status 26. 8. 2026.: faze 1 i 2 implementirane u Nimbusu**
(migracija `0022_vouchers.sql`, `src/handlers/vouchers.rs`, integracija u
kasu/račune/blagajnu/izvještaje; v. §8.13). Ugovor i Opći uvjeti:
`knowledge-base/poklon-bon/`. svaka firma grupe izdaje bonove prodane na vlastitim blagajnama,
matična dodatno online i B2B; **svaki bon vrijedi u svim salonima grupe**.
Nadograđuje pravnu analizu u `predujmovi-i-poklon-kartice.md` (§3 —
vrijednosni kuponi, §8.2–8.4 roadmap); tamo je *zašto*, ovdje je *što točno i
kako*. Odluka D-002 u `company/odluke.md`.

Sadržaj: 0 Sažetak · 1 Nalazi · 2 Model · 3 Tokovi · 4 Isprave (B2C/B2B) ·
5 Knjiženja · 6 Ugovor · 7 Novac po mjesecima · 8 Implementacija u Nimbusu ·
9 Odluke · 10 Izvori

---

## 0. Sažetak

1. **Svaka firma izdaje svoje bonove** (bon prodan u Prečkom je bon Beauty
   d.o.o.; online i korporativne bonove izdaje Studio Marcela d.o.o.), a
   **svaki bon prihvaćaju sve četiri firme**. Zato je svaki bon
   **višenamjenski vrijednosni kupon (MPV)** — pri kupnji se ne zna hoće li
   ga unovčiti firma u sustavu PDV-a (Studio Marcela, Premium) ili izvan
   (Beauty, Elegance).
2. **Prodaja bona: bez računa, bez PDV-a, bez fiskalizacije.** Kupac dobiva
   bon + nefiskalnu *Potvrdu o kupnji*. Novac i obveza ostaju kod izdavatelja,
   u njegovoj ladici i na njegovom računu.
3. **Iskorištenje: normalan fiskalizirani B2C račun firme koja je uslugu
   odradila**, način plaćanja **O (ostalo)**, PDV po njezinom režimu. Bon je
   *plaćanje*, nikad popust ni minus-stavka.
4. **Iskorištenje kod izdavatelja (očekivano > 90 %): nema međufirmine
   transakcije** — obveza po bonu postaje prihod te iste firme.
   **Iskorištenje kod druge firme: mjesečni obračun izdavatelj → izvođač
   (nije račun) + eRačun izdavatelja za proviziju 3 % (+ PDV ako je
   izdavatelj u sustavu)**, neto uplata do 15. u mjesecu uz ugovoreni
   prijeboj. Obračun nastaje samo za parove s prometom.
5. Neiskorišteni saldo nakon isteka (12 mj.) i reaktivacijskog roka (6 mj.)
   = **prihod izdavatelja bez PDV-a**. Povrat samo u zakonskom slučaju ili
   iznimno odlukom vlasnika, uvijek na IBAN.
6. Nimbus dobiva: tablice `vouchers` / `voucher_transactions` /
   `voucher_settlements` / `voucher_agreements`, tile *Poklon bon* na svakoj
   kasi (prodaja u ime firme ureda), gumb *Poklon bon* u naplati (i
   djelomično), stranicu *Bonovi*, modul *Namire* s PDF/CSV/eRačunom, dnevni
   posao za istek, izvještaj *Saldo obveza po bonovima* po firmi. Faza 1 ≈ 5–7
   dev-dana, faza 2 ≈ 3–4.
7. Prije prve prodaje: jedan višestrani ugovor sve četiri firme, zajednički
   Opći uvjeti, potvrda kontnog plana od knjigovođe (§9).

---

## 1. Nalazi (provjereno 26. 8. 2026.)

### 1.1 Pravni okvir — potvrđeno

| Tvrdnja | Izvor | Status |
|---|---|---|
| MPV = kupon kod kojeg u trenutku izdavanja nisu poznati mjesto isporuke i/ili stopa PDV-a; PDV nastaje tek pri stvarnoj isporuci, svaki prethodni prijenos ne podliježe PDV-u (čl. 7.c ZPDV) | TEB, RRiF, Burza | ✔ |
| Bon koji izdaje firma izvan sustava PDV-a, a vrijedi i kod firmi u sustavu (i obratno), jest MPV — test je što se zna *pri izdavanju*, ne gdje se statistički troši | čl. 7.a–7.c ZPDV | ✔ — **uvjet: prihvaćanje u svim salonima mora biti stvarno** (na bonu, u Općim uvjetima, u praksi); bon ograničen na vlastite salone bio bi jednonamjenski → PDV i fiskalni račun pri prodaji |
| Prodaja/izdavanje MPV-a **nije promet u krajnjoj potrošnji** → Zakon o fiskalizaciji se ne primjenjuje; obveza računa nastaje pri zamjeni kupona za uslugu | 1ured Q&A (citira PU) | ✔ |
| „Ako nema isporuke … takav dokument se ne može smatrati računom i na njega se ne odnose odredbe Zakona o fiskalizaciji" | PU: Pitanja i odgovori uz Zakon o fiskalizaciji, pit. 17 | ✔ |
| Za eRačun (B2B prodaja bonova) MPV nosi **KPD 66.19.99**; jednonamjenski nosi KPD usluge | PU „Poklon bonovi", ažurirano 23. 12. 2025. | ✔ |
| B2B prodaja kupona drugoj pravnoj osobi = tuzemna transakcija → eRačun + fiskalizacija 2.0 | 1ured Q&A | ✔ |
| Od 1. 1. 2026. B2C se fiskalizira neovisno o načinu plaćanja (G/K/C/T/O); način plaćanja i dalje ide u fiskalnu poruku | PU Q&A pit. 2, 3; TEB; InFin | ✔ |
| Račun plaćen kombinacijom (bon + gotovina) → oba iznosa iskazana na računu, u fiskalnu poruku ide **O** | uvriježena praksa POS dobavljača; službeni odgovor PU nismo našli | ⚠ potvrditi s knjigovođom |
| Rok valjanosti bona zakon ne propisuje („poklon bon" ne postoji u ZZP-u); vrijede Opći uvjeti kao predugovorna obavijest; praksa 12 mj. | ZZP, primjeri općih uvjeta | ✔ |
| Online prodaja bona = ugovor na daljinu → 14 dana prava na odustanak (ako bon nije iskorišten) | ZZP | ✔ (faza 3) |
| Bon iskoristiv samo u salonima grupe = „ograničena mreža" → nije elektronički novac, ne treba HNB licenca | Zakon o elektroničkom novcu (iznimka ograničene mreže) | ✔ — prag obavijesti HNB-u tek kod ~1 M €/god |
| Usluge među povezenima moraju biti naplaćene tržišno: PDV čl. 33 (primatelj bez prava odbitka), porez na dobit čl. 13 (različite stope / gubici) | `predujmovi-i-poklon-kartice.md` §3, §7; v. §9.1 | ✔ — pogađa samo međufirmina iskorištenja |

Što se **ne** smije: (a) izdati „račun za predujam" pri kupnji bona (prerani
PDV, kriva klasifikacija), (b) knjižiti bon kao popust na računu izvođača
(smanjuje osnovicu PDV-a), (c) izvođač izdaje „račun bez PDV-a" izdavatelju
za iskorištene bonove (nije isporuka), (d) ad-hoc honoriranje isteklih bonova
mimo pisane procedure, (e) isplata međufirminog iskorištenja „97 % nominale"
bez isprave o proviziji.

### 1.2 Stanje grupe (iz baze `nimbus_pos`, brand 1 „Studio Marcela")

| # | Firma | OIB | PDV | Uredi u Nimbusu | Izdaje bonove |
|---|---|---|---|---|---|
| 1 | **Studio Marcela d.o.o.** | 47523637355 | u sustavu | 1 Importane Galleria, 2 Webshop, 3 Ilica | na kasama + **online + B2B** |
| 2 | Beauty Studio Marcela d.o.o. | 10944757992 | izvan | 4 SC Prečko | na kasi |
| 3 | Studio Marcela Premium d.o.o. | 58443443405 | u sustavu | 5 Rixos | na kasi |
| 5 | Studio Marcela Elegance d.o.o. | 58853491132 | izvan | 7 Sheraton | na kasi |
| 8* | Professional Studio Marcela d.o.o. (**nepovezana** — vl. Ružica Čužić, dir. Ivan Čužić) | 69629133809 | izvan (VIES) | 9 Sigečica (Hvarska 10) | na kasi |
| 9* | Ruža Stil d.o.o. (**nepovezana** — vl. Ružica Čužić, dir. Ivan Čužić) | 24799642330 | izvan (VIES) | 10 Jaruščica (Jaruščica 9A) | na kasi |

\* Dodano 26. 8. 2026. (`docs/sql_partner_companies_2026-08.sql`; na test
serveru id 7/8): partnerski saloni III i IV pod nazivom Studio Marcela, do
sada bez POS-a (samo gotovina). Uredi i blagajne su pripremljeni (servisni
asortiman i gradski cjenik kopirani iz Ilice, `premises_code` SIG/JAR su
privremeni), fiskalizacija se uključuje pri prelasku na Nimbus. Za njih
pravila za povezane osobe (čl. 33 ZPDV, transferne cijene) ne vrijede —
provizija je obična tržišna naknada.

Posljedice: (1) MPV klasifikacija vrijedi za sve izdavatelje dok je
prihvaćanje uzajamno; (2) iskorišteni bonovi ulaze u promet Beauty i Elegance
→ **prag 60.000 €** za ulazak u sustav PDV-a pratiti (prodaja vlastitih
bonova u prag ne ulazi — nije isporuka); (3) sve fiskalne blagajne su danas
`fiscal_env='disabled'` — modul se testira bez rizika.

### 1.3 Stanje koda — na što se oslanjamo, što nedostaje

Postoji (referenca `datoteka:linija`):

| Gradivni blok | Gdje | Kako ga koristimo |
|---|---|---|
| Brand = više firmi, račun uvijek firme ureda | `migrations/0003_brands.sql`, `invoices.company_id` | bon je brand-scoped, izdavatelj = firma ureda gdje je prodan |
| `payment_method` enum s `other` → fiskalna oznaka **O** | `src/domain.rs:20-24` | iskorištenje ide s O; ne dodajemo novu enum vrijednost |
| Checkout u jednoj transakciji: idempotentni token, brojač, stavke, zaliha, loyalty, ZKI | `src/handlers/pos.rs:640-935` | dekrement salda bona ulazi u istu transakciju (uz loyalty, `:857-879`) |
| Storno računa (negirane stavke, povrat zalihe, eRačun/CIS) | `src/handlers/invoices.rs:348-502` | storno vraća saldo na bon |
| Automatski B2B račun među firmama + pronalazak/izrada kupca-firme po OIB-u + auto-slanje eRačuna | `src/handlers/orders.rs:779-885`, `:759-772` | isti put za mjesečni eRačun provizije |
| eRačun za dobavljača izvan sustava PDV-a (kategorija `E`) | `src/einvoice.rs:221-235` | provizija Beauty/Elegance kao izdavatelja ide bez PDV-a — već podržano |
| Atomsko numeriranje dokumenata po firmi/vrsti/godini | `src/handlers/docs.rs:66-122`, `document_counters` | brojevi bonova (`PB-n/gggg` po firmi) i obračuna (`NAM-n/gggg`) |
| Tri ispisa: HTML, PDF A4 (`pdf.rs::render`, `PdfDoc`), termalni 80 mm (`escpos.rs::SimpleDoc`, `Doc::qr`) | `src/pdf.rs:42-69,393`, `src/escpos.rs:172-196,448-458` | bon, potvrda, obračun |
| E-mail PDF-a kupcu (SMTP relay) | `src/mailer.rs:56`, `invoices.rs:871-957` | slanje bona na e-mail |
| Pozadinski sweeperi (`tokio::spawn`, interval) | `src/main.rs:58-61`, `src/fiscal/mod.rs:336`, `src/einvoice.rs:616` | dnevni posao za istek + nacrt obračuna |
| Izvještaji + CSV helperi (BOM, `;`, decimalni zarez) | `src/handlers/reports.rs:89-151,179-204` | redak „Poklon bon" u prometu, CSV za knjigovođu |
| Blagajna: utržak = float + kretanja + gotovinske prodaje | `src/handlers/register.rs:21-48` | gotovina od prodanih bonova ulazi u ladicu, ne u promet |
| Uloge: `can_sell / can_manage_catalog / can_view_reports / can_admin_company` | `src/auth.rs:46-57` | prodaja i iskorištenje = blagajnik; reaktivacija = voditelj; povrat, namire = vlasnik; izvještaji = knjigovođa |
| Ikona `poklon` „Poklon bon" | `src/handlers/products.rs:60` | samo vizual — tile na kasi |

Nedostaje (gradimo):

- Entitet bona, njegov saldo i knjiga transakcija; dokument koji nije račun
  (potvrda o kupnji) — danas sve što se naplati postaje `invoices` redak.
- **Podijeljeno plaćanje**: `invoices.payment_method` je jedna vrijednost,
  nema `invoice_payments`; bon + gotovina nema gdje sjesti → dodajemo
  `invoices.voucher_amount` (§8.1).
- Fiskalna oznaka O kad je dio plaćen bonom, a `payment_method` ostaje metoda
  ostatka radi blagajne (§8.3).
- Modul namire po paru firmi (obračun, zaključavanje, eRačun provizije,
  uparivanje uplate).
- eRačun s kategorijom PDV-a **O (izvan područja PDV-a)** — `einvoice.rs`
  zna samo `S` i `E` → potrebno za B2B prodaju bonova (faza 3).
- `kpd::suggest("Poklon bon…")` namjerno vraća `None` (`src/kpd.rs:278-280`);
  ad-hoc linija bi pala na `96.99.09` — za bonove KPD mora biti eksplicitan
  (`66.19.99`), za proviziju vlastiti.
- Loyalty „bon od 50 €" (preporuka prijateljice) je **popust koji firma
  poklanja** i u Nimbusu ne postoji kao iznos (`customer_discounts` je samo
  postotak, `0001_init.sql:136-145`; legacy fiksni iznosi su preskočeni pri
  migraciji `migrate_legacy.rs:673`). Ostaje odvojen: nema obveze, nema PDV
  događaja, vezan uz kupca. Ne miješati s plaćenim bonom.

---

## 2. Model — tko što radi

```
  kupac ── € ──▶ IZDAVATELJ = firma salona gdje je bon kupljen
                  (online / B2B: Studio Marcela d.o.o.)
                  • prodaje bon u svoje ime, novac u svoju ladicu/račun
                  • vodi saldo = svoja obveza (konto bonova)
       │ bon
       ▼
  ┌─ isti izdavatelj (> 90 %) ──────────────────────────────────────────┐
  │  fiskalni B2C račun s O · obveza po bonu → vlastiti prihod           │
  │  nema obračuna, nema provizije                                       │
  └──────────────────────────────────────────────────────────────────────┘
  ┌─ druga firma grupe ─────────────────────────────────────────────────┐
  │  IZVOĐAČ: fiskalni B2C račun kupcu s O · potraživanje od izdavatelja │
  │  mjesečno: obračun NAM (izdavatelj → izvođač) + eRačun provizije     │
  │  3 % (+ PDV ako je izdavatelj u sustavu) · neto uplata do 15.        │
  └──────────────────────────────────────────────────────────────────────┘
```

Nimbus je **jedina evidencija** salda svih izdavatelja: iskorištenje bez
zapisa u Nimbusu ne postoji (ugovorna klauzula, §6). Bon je *vrijednosni*
(iznos u €), po želji s oznakom „za Hair Filler tretman" — oznaka je
marketinška, obveza je iznos. Na bonu je otisnut izdavatelj (naziv, OIB) i
rečenica „vrijedi u svim salonima Studio Marcela".

---

## 3. Tokovi i dokumenti

### 3.1 Prodaja bona

| Kanal | Faza | Izdavatelj | Isprave |
|---|---|---|---|
| Kasa bilo kojeg salona — gotovina/kartica | 1 | **firma tog salona** | **Poklon bon** (80 mm ili PDF A4/e-mail) + **Potvrda o kupnji** (nefiskalna, `PB-n/gggg` u seriji te firme) |
| Uplata na žiro (uplatnica/HUB3) | 1 | firma na čiji je račun uplaćeno | vlasnik iz stranice *Bonovi* → *Bon plaćen na račun*: bez kvačice „uplata primljena“ bon je `pending` i kupcu ide **ponuda** (`/bonovi/{id}/ponuda.pdf`, HUB3, poziv HR00 = broj bona, rok 7 d; auto e-mail ako je upisan); nakon izvoda *Uplata primljena — aktiviraj* → bon e-mailom (17.9.2026) |
| Tvrtka kupuje N bonova (npr. za zaposlenike) | 3 | Studio Marcela d.o.o., virman | **eRačun**: stavke „Poklon bon (višenamjenski vrijednosni kupon) PB-…", KPD 66.19.99, **bez PDV-a** (kategorija O, čl. 7.c ZPDV) |
| Web (studiomarcela.hr) — kartica | 3 | Studio Marcela d.o.o. preko payment gatewaya | bon PDF e-mailom; 14 dana pravo odustanka |

Pravila: bon se aktivira odmah po naplati; kod virmana tek kad vlasnik
potvrdi uplatu. Prodaja bona **ne dira zalihu, promet ni PDV**. Gotovina od
bona **ulazi u utržak ladice** (fizički je tu), ali se u izvještajima
prikazuje posebnim retkom *Prodani poklon bonovi*, ne kao promet. Nema novca
tuđe firme ni u jednoj ladici.

### 3.2 Iskorištenje (bilo koja firma grupe)

1. Blagajnik skenira/utipka kod bona → Nimbus pokaže saldo, rok, izdavatelja.
2. Iznos za iskorištenje = min(saldo, iznos računa) — može i manje (kupac želi
   sačuvati ostatak).
3. Ostatak (ako ga ima) plaća se gotovinom/karticom.
4. Račun je **normalan fiskalizirani B2C račun firme ureda** sa svim stavkama
   i PDV-om po njezinom režimu; na računu blok plaćanja:
   `Poklon bon PB-17/2026 ····-M: 50,00 · Gotovina: 12,00 · Preostalo na bonu: 0,00`.
5. Fiskalna poruka: `NacinPlac = O` (i kad je kombinirano — vidi ⚠ u §1.1).
6. Saldo bona se smanjuje **u istoj transakciji** u kojoj nastaje račun;
   dekrement je uvjetni `UPDATE … WHERE balance >= x AND status='active' AND
   valid_until >= today` → dva istovremena iskorištenja istog bona ne mogu
   proći oba.
7. Ako je firma ureda = izdavatelj, transakcija je *interna* i nikad ne ulazi
   u obračun; inače je *međufirmina* i čeka mjesečni obračun.
8. Napojnica se **ne** može platiti bonom; partner-checkout (GoCierge) ne
   koristi bonove.

### 3.3 Storno računa plaćenog bonom

Storno (postojeći mehanizam) automatski knjiži `redeem_reversal` + iznos na
bon; ako je bon u međuvremenu istekao, vraća se u `expired` (ne `active`) i
kupac traži reaktivaciju. Gotovinski dio storna ide kao i dosad. Ako je
međufirmini mjesec već zaključen, storno ulazi kao **negativna stavka u
sljedeći obračun** — zaključeni obračun se ne mijenja.

### 3.4 Povrat (otkup) bona — ODLUČENO 26. 8. 2026.

Bon nije zamjenjiv za gotovinu — osim: (a) zakonsko pravo odustanka kod online
kupnje (14 dana, neiskorišten), (b) iznimno, odlukom vlasnika. Povrat radi
isključivo **izdavatelj, na IBAN kupca**, sa stranice *Bonovi* (vlasnik):
transakcija `refund` = −saldo, status `refunded`, obavezna napomena. Nikad iz
ladice.

### 3.5 Istek, reaktivacija, prihod — ODLUČENO 26. 8. 2026.

- Rok valjanosti **12 mj.** od prodaje. Nakon isteka bon je `expired`, saldo
  ostaje, kasa ga odbija.
- **Reaktivacijski rok 6 mj.**: voditelj može reaktivirati (novi rok
  **3 mj.**, transakcija `reactivate`). To je *procedura iz Općih uvjeta*, ne
  iznimka.
- Po isteku reaktivacijskog roka dnevni posao prebacuje bon u `lapsed` i knjiži
  `expire` (−saldo). **Taj događaj je prihod izdavatelja bez PDV-a** i izlazi
  u mjesečnom CSV-u za knjigovođu te firme. Reaktivacija nakon toga samo
  vlasnik, uz napomenu — knjigovođa dobiva storno prihoda.
- 30 dana prije isteka: podsjetnik e-mailom kupcu (ako je e-mail poznat; faza 3).

### 3.6 Mjesečni obračun i novac (samo međufirmina iskorištenja)

1. 1. u mjesecu (03:00) Nimbus napravi **nacrt obračuna** za svaki usmjereni
   par izdavatelj → izvođač koji je u prethodnom mjesecu imao promet: sve
   `redeem` i `redeem_reversal` transakcije bonova tog izdavatelja na kasama
   tog izvođača (broj računa, datum, poslovnica, iznos), zbroj, provizija po
   ugovoru, PDV na proviziju (samo ako je izdavatelj u sustavu), **iznos za
   isplatu = neto iskorišteno − provizija (s PDV-om)**.
2. Do 5. vlasnik pregleda i **zaključa** (od 15. 9. 2026. zaključavanje je
   moguće tek nakon isteka mjeseca — par izdavatelj/izvođač ima jedan obračun
   po mjesecu, pa bi ranije zaključavanje gurnulo kasnija iskorištenja u
   sljedeći mjesec) → obračun dobiva broj `NAM-n/gggg`
   u seriji izdavatelja, transakcije se trajno vežu na obračun, automatski
   nastaje **B2B račun provizije** izdavatelja prema izvođaču i šalje se kao
   eRačun. PDF + CSV + HTML obračuna; PDF sadrži HUB3 2D kod za uplatu
   (postojeći `hub3.rs`).
3. Do 10. izvođač može prigovoriti (rijetko — obje strane gledaju iste podatke).
4. Do 15. izdavatelj plaća; poziv na broj = broj obračuna. Ako u istom mjesecu
   postoje obračuni u oba smjera (A→B i B→A), ugovor dopušta prijeboj i
   plaća se samo razlika — na oba obračuna piše s čime je prebijen. Vlasnik
   klikne *Plaćeno* (datum, iznos, referenca). **Iznos mora biti u cent
   jednak** — razlika diže alarm na dashboardu.
5. Knjigovođe obiju firmi dobivaju: obračun PDF, eRačun provizije (već u
   ePoslovanju), CSV prometa bonova, izvod.

---

## 4. Isprave

### 4.1 Poklon bon (isprava koju kupac nosi)

Sadržaj: brand/logo, „POKLON BON", **iznos**, broj `PB-17/2026`, **kod
`SM-A7K3-9Q2X-M`** (velikim, čitljivo) + **QR** (URL za provjeru
`https://<pos>/bon/SM-A7K3-9Q2X-M`) + Code128 na termalnom (skener na kasi),
za koga / poruka, **vrijedi do**, **„vrijedi u svim salonima Studio
Marcela"** + popis salona, **izdavatelj** (naziv, OIB, adresa firme koja ga
je prodala), sažetak Općih uvjeta. Formati: 80 mm termalni (kasa) i **PDF
A4** (e-mail, web).

### 4.2 Potvrda o kupnji poklon bona (nefiskalna)

Broj `PB-17/2026` (isti kao bon, serija izdavatelja), datum/vrijeme,
poslovnica, operater, iznos, način plaćanja, kod bona (maskiran
`SM-A7K3-····-M`), izdavatelj, i obvezan tekst:

> Ovo nije račun u smislu Zakona o PDV-u i Zakona o fiskalizaciji. Poklon bon
> je višenamjenski vrijednosni kupon (čl. 7.c Zakona o PDV-u): PDV se
> obračunava i račun izdaje pri korištenju bona za usluge ili proizvode.

Bez JIR/ZKI/QR fiskalnog koda, izvan serije računa (`document_counters`,
vrsta `poklon_bon`, po firmi).

### 4.3 Račun pri iskorištenju (fiskalni B2C, firma ureda)

Nepromijenjen sadržaj računa (stavke, PDV, JIR/ZKI/QR) + blok plaćanja:

```
Način plaćanja: Ostalo
  Poklon bon PB-17/2026 ····-M      50,00
  Gotovina                          12,00
Preostalo na bonu                    0,00
```

Kod djelomične uplate bonom: u `invoices.payment_method` ostaje metoda
ostatka (radi ladice), `voucher_amount` = iskorišteno, fiskalno **O**.

### 4.4 eRačun za B2B prodaju bonova (faza 3)

Studio Marcela d.o.o. → kupac-tvrtka: stavke „Poklon bon (višenamjenski
vrijednosni kupon) PB-…/gggg — 50,00", KPD 66.19.99, kategorija PDV-a **O —
izvan područja PDV-a**, razlog: „Ne podliježe PDV-u — čl. 7.c Zakona o PDV-u
(višenamjenski vrijednosni kupon)". Takav račun se **ne** zbraja u promet ni
u I-RA kao oporeziva isporuka (zaseban tip u Nimbusu). ⚠ Točan UBL/CIUS-2025
kod kategorije i tekst razloga potvrditi s ePoslovanjem prije implementacije.

### 4.5 eRačun za proviziju (faza 2)

Izdavatelj → izvođač, jednom mjesečno uz obračun, samo za međufirmina
iskorištenja: stavka „Naknada za distribuciju i administraciju poklon bonova
— 08/2026 (3 % od 240,00 €)", KPD **82.99.09** (ostale raznovrsne poslovne pomoćne
usluge, d. n. — jedina 82.99 šifra u KPD 2025 popisu), PDV 25 % ako je izdavatelj u sustavu (Studio
Marcela, Premium), bez PDV-a ako nije (Beauty, Elegance — postojeća kategorija
`E`), dospijeće = datum isplate obračuna, napomena „Prijeboj s obračunom
NAM-3/2026". Nastaje automatski pri zaključavanju obračuna kroz postojeći put
B2B računa (`is_b2b`, `orders.rs::create_b2b_invoice` obrazac).

### 4.6 Obračun namire `NAM-n/gggg` (nije račun)

Zaglavlje (izdavatelj, izvođač, razdoblje, ugovor), tablica iskorištenja
(datum, broj računa izvođača, poslovnica, iznos, ± storno), zbroj, provizija
(neto, PDV, bruto, broj eRačuna), **za isplatu**, izjava o prijeboju (čl. 195.
ZOO; i s obračunom suprotnog smjera ako postoji), HUB3 kod, potpisi (izdao /
primio). Format: HTML, PDF A4, CSV.

---

## 5. Računovodstvo — knjiženja

Konta su **orijentacijska (RRiF kontni plan)**; konačne brojeve i analitiku
određuje knjigovođa (§9). Svaka firma je i izdavatelj (svojih bonova) i
izvođač (tuđih). Primjer: bon 100 € prodan za gotovinu.

### 5.1 Izdavatelj (firma koja je bon prodala)

| # | Događaj | Duguje | Potražuje |
|---|---|---|---|
| 1 | Prodaja bona (gotovina 100) | 1000 Blagajna 100 | **23xx Obveze za izdane poklon bonove** 100 |
| 1b | Prodaja bona tvrtki (eRačun, faza 3; samo Studio Marcela) | 12xx Kupci 100 | 23xx 100 |
| 2 | **Iskorištenje u vlastitom salonu** (> 90 % slučajeva) | 23xx 100 | 75xx Prihodi od usluga 100 (Beauty/Elegance) · ili 75xx 80 + 24xx PDV 20 (Studio Marcela/Premium) |
| 3 | Iskorištenje kod druge firme (obračun) | 23xx 100 | **22xx Obveze prema povezanom društvu — izvođač** 100 |
| 4 | eRačun provizije izvođaču, 3 % | 12xx Potraživanja od povezanog društva 3,75 (u sustavu) · 3,00 (izvan) | 75xx Prihodi od provizije 3,00 · 24xx Obveza za PDV 0,75 (samo u sustavu) |
| 5 | Prijeboj i isplata (15. u mjesecu) | 22xx 100 | 12xx 3,75 · 1020 Žiro 96,25 |
| 6 | Istek (nakon reaktivacijskog roka) | 23xx saldo | **78xx Ostali poslovni prihodi (bez PDV-a)** |
| 7 | Reaktivacija nakon isteka (iznimka) | 78xx | 23xx |
| 8 | Povrat neiskorištenog bona | 23xx | 1020 Žiro |
| 9 | Storno međufirminog iskorištenja (sljedeći obračun) | 22xx | 23xx |

Konto 23xx vodi se **analitički po bonu** (ili po mjesecu, uz Nimbus popis kao
pomoćnu knjigu). Saldo 23xx svake firme u svakom trenutku = zbroj `balance`
njezinih aktivnih + isteklih-u-roku bonova u Nimbusu (izvještaj *Saldo obveza
po bonovima*, po firmi).

### 5.2 Izvođač izvan sustava PDV-a — Beauty, Elegance (tuđi bon)

| # | Događaj | Duguje | Potražuje |
|---|---|---|---|
| 1 | B2C račun plaćen tuđim bonom (O) 100 | **12xx Potraživanja od povezanog društva — izdavatelj** 100 | 75xx Prihodi od usluga 100 (bez PDV-a; **ulazi u prag 60.000 €**) |
| 1b | Djelomično bonom 50 + gotovina 12 | 12xx 50 · 1000 Blagajna 12 | 75xx 62 |
| 2 | Primljeni eRačun provizije | 41xx Troškovi usluga (provizija) 3,75 (bez pretporeza) | 22xx Obveze prema povezanom društvu 3,75 |
| 3 | Uplata izdavatelja 96,25 + prijeboj | 1020 Žiro 96,25 · 22xx 3,75 | 12xx 100 |
| 4 | Storno računa plaćenog tuđim bonom | 75xx | 12xx |

### 5.3 Izvođač u sustavu PDV-a — Studio Marcela, Premium (tuđi bon)

| # | Događaj | Duguje | Potražuje |
|---|---|---|---|
| 1 | B2C račun plaćen tuđim bonom (O) 100 | 12xx 100 | 75xx 80,00 · 24xx Obveza za PDV 20,00 |
| 2 | Primljeni eRačun provizije (izdavatelj u sustavu) | 41xx 3,00 · 14xx Pretporez 0,75 | 22xx 3,75 |
| 2b | Primljeni eRačun provizije (izdavatelj izvan sustava) | 41xx 3,00 | 22xx 3,00 |
| 3 | Uplata + prijeboj | 1020 96,25 · 22xx 3,75 | 12xx 100 |

### 5.4 Kontrolni trokut (za nadzor i za knjigovođu)

```
 23xx obveze po bonovima (svaki izdavatelj) ⇄ B2C računi s O (svaki izvođač) ⇄ obračuni NAM + izvodi (parovi)
        Nimbus: vouchers.balance                Nimbus: invoices.voucher_amount   Nimbus: voucher_settlements
```

Mjesečni CSV za knjigovođu (§8.4) daje sva tri stupca iz iste baze, po firmi.

### 5.5 Primjer mjeseca (08/2026, provizija 3 %)

Interna iskorištenja (bon i usluga u istoj firmi) nemaju obračun. Međufirmina:

| Izdavatelj → izvođač | Iskorišteno | Storno | Neto | Provizija neto | PDV | Za isplatu |
|---|---|---|---|---|---|---|
| Studio Marcela (online bonovi) → Beauty (Prečko) | 240,00 | 0,00 | 240,00 | 7,20 | 1,80 | **231,00** |
| Studio Marcela (online bonovi) → Premium (Rixos) | 150,00 | 0,00 | 150,00 | 4,50 | 1,13 | **144,37** |
| Beauty (Prečko) → Studio Marcela (Galleria) | 95,00 | 0,00 | 95,00 | 2,85 | — (izvan sustava) | **92,15** |

Tri obračuna, tri eRačuna provizije. Studio Marcela ↔ Beauty: dva obračuna u
suprotnim smjerovima → jedna uplata razlike 231,00 − 92,15 = **138,85 €**
Studio Marcela → Beauty, s prijebojem na oba obračuna.

---

## 6. Ugovor između firmi

**„Ugovor o izdavanju i uzajamnom prihvaćanju poklon bonova"** — jedan
višestrani ugovor koji potpisuje svih **šest** firmi (četiri povezane
Jadranke Pezo + Professional Studio Marcela d.o.o. i Ruža Stil d.o.o. kao
nepovezani partneri; svaka je i izdavatelj i prihvatitelj). Tekst je u
`knowledge-base/poklon-bon/` (HTML + PDF, 17 str.). Nacrt strukture:

1. **Stranke i definicije** — šest firmi (povezane vs. nepovezane izrijekom, jer ista osoba zastupa više stranaka — odluke jedinog člana za svih šest); *izdavatelj* = firma koja je bon
   prodala (za online i B2B: Studio Marcela d.o.o.); *izvođač* = firma koja
   je bon primila kao plaćanje; *bon* = višenamjenski vrijednosni kupon u
   smislu čl. 7.c ZPDV-a; *Nimbus* = zajednička evidencija; *saldo*; *obračun*.
2. **Predmet** — svaka stranka izdaje bonove u svoje ime i za svoj račun na
   vlastitim prodajnim mjestima; svaka se obvezuje prihvatiti valjani bon
   bilo koje stranke kao (djelomično) plaćanje **svih** usluga i proizvoda u
   svim svojim poslovnicama, do visine salda.
3. **Izdavanje i naplata** — izdavatelj naplaćuje bon u svoju ladicu/na svoj
   račun; novac i obveza prema kupcu su isključivo izdavateljevi; bon nosi
   naziv i OIB izdavatelja i oznaku da vrijedi u svim salonima grupe.
4. **Prihvaćanje** — provjera i iskorištenje isključivo kroz Nimbus (zapis u
   Nimbusu je jedini dokaz iskorištenja); izvođač kupcu izdaje fiskalizirani
   račun; bon se ne isplaćuje u gotovini; ostatak plaća kupac.
5. **Interno iskorištenje** — kad je izvođač ujedno izdavatelj, među
   strankama ne nastaje nikakva tražbina.
6. **Obračun međufirminih iskorištenja** — mjesečni, do 5. za prethodni
   mjesec, po usmjerenom paru, sadržaj po §4.6; prigovor u 5 radnih dana,
   šutnja = prihvat.
7. **Naknada izdavatelja** — 3 % neto međufirminog iskorištenog iznosa + PDV
   ako je izdavatelj obveznik, za distribuciju, promidžbu, administraciju i
   rizik neiskorištenih bonova; eRačun uz obračun. (ODLUČENO 26. 8. 2026.)
8. **Plaćanje i prijeboj** — izdavatelj plaća do 15. u mjesecu neto iznos
   (iskorišteno − naknada); stranke suglasno prebijaju međusobne tražbine
   (čl. 195.–202. ZOO), uključujući obračune suprotnog smjera u istom
   mjesecu; poziv na broj = broj obračuna; zatezna kamata po zakonu.
9. **Storno i reklamacije** — storno računa izvođača vraća saldo na bon i
   umanjuje sljedeći obračun; reklamacije usluge snosi izvođač.
10. **Istek i neiskorišteni saldo** — pripada izdavatelju; rok valjanosti i
    reaktivacija po Općim uvjetima (12 / 6 / 3 mj.); izvođač prihvaća istekli
    bon samo nakon reaktivacije u Nimbusu.
11. **Osobni podaci** — izdavatelj je voditelj obrade za podatke kupca bona;
    izvođač vidi samo kod, saldo, rok i izdavatelja; svrha, rok čuvanja (11
    godina za knjigovodstvene isprave — ZOR), sigurnost.
12. **Evidencija i uvid** — Nimbus zapisi i mjesečni obračuni su
    vjerodostojne knjigovodstvene isprave; sve stranke imaju uvid i izvoz.
13. **Zloupotreba** — izvođač odgovara za iskorištenja koja su evidentirali
    njegovi djelatnici bez stvarne isporuke; pravo izdavatelja na kontrolu
    (uparivanje s fiskaliziranim računima).
14. **Trajanje, pristupanje, istupanje** — neodređeno; nova firma grupe
    pristupa aneksom; istupanje uz otkazni rok 3 mj., bonovi izdani do
    istupanja prihvaćaju se do isteka (ili ih izdavatelj otkupljuje po saldu).
15. **Povezane osobe** — naknada je tržišna; stranke vode dokumentaciju o
    transfernim cijenama u opsegu koji propisuje Zakon o porezu na dobit; ako
    ista osoba zastupa više stranaka, priložiti odluke skupština o odobrenju
    (samougovaranje — provjeriti s odvjetnikom).
16. **Završne odredbe** — izmjene pisano, nadležnost suda u Zagrebu.

Prilozi: (1) Opći uvjeti poklon bona, (2) tehnički opis evidencije (Nimbus:
kod, saldo, transakcije, obračun), (3) obrazac obračuna.

**Opći uvjeti poklon bona (B2C, zajednički za sve izdavatelje; skraćeno na
bonu, cijeli na webu)**: izdavatelji (popis sve četiri firme s OIB-ima;
izdavatelj konkretnog bona otisnut je na bonu); gdje vrijedi (svi saloni
Studio Marcela — popis); za što (sve usluge i proizvodi); vrijednost i
djelomično korištenje (ostatak ostaje do isteka); rok 12 mj. od kupnje;
reaktivacija na zahtjev unutar 6 mj. nakon isteka (novi rok 3 mj.);
nezamjenjiv za gotovinu (iznimka: zakonsko pravo odustanka od online kupnje u
14 dana ako nije iskorišten); bon glasi na donositelja — čuvati kao novac,
izgubljeni se ne nadoknađuje (ako je kupac evidentiran, može se blokirati i
ponovno izdati); reklamacije (kome, rok); PDV napomena (višenamjenski kupon,
račun pri korištenju); zaštita podataka (link).

---

## 7. Novac po mjesecima — kalendar i kontrole

| Dan | Tko | Što | Nimbus |
|---|---|---|---|
| 1. (03:00) | sustav | nacrti obračuna za prošli mjesec, samo parovi s prometom | job → `voucher_settlements(status='draft')` |
| do 5. | vlasnik | pregled, **zaključavanje**; eRačuni provizije odlaze automatski | `NAM-n/gggg`, `commission_invoice_id`, ePoslovanje |
| do 10. | knjigovođe | prigovor (usporedba s I-RA — svi računi s O) | CSV iskorištenja po firmi |
| do 15. | izdavatelj | **uplata** neto iznosa (HUB3 s obračuna), poziv na broj = obračun; suprotni smjerovi prebijeni | *Označi plaćeno* (datum, iznos, ref) |
| 16. | sustav | alarm: nezaključen obračun, neplaćen obračun, uplata ≠ obračun | dashboard |
| mjesečno | knjigovođa svake firme | CSV: promet vlastitih bonova (prodano/iskorišteno interno i međufirmino/isteklo/vraćeno), saldo obveza | `/bonovi/izvjestaj.csv?company=` |
| 31. 12. | knjigovođe | usklađenje 23xx ↔ *Saldo obveza po bonovima* po firmi | izvještaj na dan |

Pravila: obračun i uplata **u cent**; nikad „okrugla" akontacija bez ugovora;
jedan obračun = jedna uplata (ili jedan dokumentirani prijeboj) = jedan poziv
na broj; višak uplate se odmah vraća.

---

## 8. Implementacija u Nimbus POS

Dizajn je **brand-generičan** (Nimbus služi više klijenata): izdavatelji,
rokovi i provizije su podaci, ne konstante. Model s više izdavatelja je
prirodan za Nimbus: izdavatelj bona = `companies` redak firme ureda, kao i kod
računa.

### 8.1 Podatkovni model — `migrations/0022_vouchers.sql` (nacrt)

```sql
CREATE TYPE voucher_status  AS ENUM ('pending','active','expired','lapsed','used','refunded','void');
CREATE TYPE voucher_tx_kind AS ENUM ('sale','redeem','redeem_reversal','expire','reactivate','refund','void');

-- postavke po brandu
ALTER TABLE brands
  ADD COLUMN voucher_online_issuer_company_id bigint REFERENCES companies(id),  -- web / B2B
  ADD COLUMN voucher_commission_pct      numeric(5,2) NOT NULL DEFAULT 3.00,   -- međufirmina iskorištenja
  ADD COLUMN voucher_commission_product_id bigint REFERENCES products(id),     -- skrivena usluga s KPD-om (purpose='salon')
  ADD COLUMN voucher_validity_months     int  NOT NULL DEFAULT 12,
  ADD COLUMN voucher_reactivation_months int  NOT NULL DEFAULT 6,
  ADD COLUMN voucher_reactivated_months  int  NOT NULL DEFAULT 3,
  ADD COLUMN voucher_terms               text NOT NULL DEFAULT '';             -- sažetak općih uvjeta za ispis

-- iznimke po paru (opcionalno; bez retka vrijedi postavka branda)
CREATE TABLE voucher_agreements (
  id                  bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  issuer_company_id   bigint NOT NULL REFERENCES companies(id),
  redeemer_company_id bigint NOT NULL REFERENCES companies(id),
  commission_pct      numeric(5,2) NOT NULL,
  contract_ref        text NOT NULL DEFAULT '',
  valid_from          date NOT NULL,
  valid_to            date,
  UNIQUE (issuer_company_id, redeemer_company_id, valid_from)
);

-- mjesečni obračun po usmjerenom paru (dokument NAM-n/gggg u seriji izdavatelja)
CREATE TABLE voucher_settlements (
  id                    bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  issuer_company_id     bigint NOT NULL REFERENCES companies(id),
  redeemer_company_id   bigint NOT NULL REFERENCES companies(id),
  period_month          date   NOT NULL,                  -- 1. dan mjeseca
  number int, year int, display_number text,              -- dodijeljeno pri zaključavanju
  redeemed numeric(12,2) NOT NULL DEFAULT 0, reversed numeric(12,2) NOT NULL DEFAULT 0,
  net numeric(12,2) NOT NULL DEFAULT 0,
  commission_pct numeric(5,2) NOT NULL DEFAULT 0,
  commission_net numeric(12,2) NOT NULL DEFAULT 0, commission_vat numeric(12,2) NOT NULL DEFAULT 0,
  payable numeric(12,2) NOT NULL DEFAULT 0,               -- net − (commission_net + commission_vat)
  status text NOT NULL DEFAULT 'draft' CHECK (status IN ('draft','locked','paid')),
  commission_invoice_id bigint REFERENCES invoices(id),
  offset_settlement_id  bigint REFERENCES voucher_settlements(id),   -- prijeboj s obračunom suprotnog smjera
  locked_at timestamptz, locked_by bigint REFERENCES users(id),
  paid_at date, paid_amount numeric(12,2), paid_ref text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  CHECK (issuer_company_id <> redeemer_company_id),
  UNIQUE (issuer_company_id, redeemer_company_id, period_month)
);

CREATE TABLE vouchers (
  id                  bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  brand_id            bigint NOT NULL REFERENCES brands(id),
  issuer_company_id   bigint NOT NULL REFERENCES companies(id),   -- firma ureda gdje je prodan / online izdavatelj
  number int NOT NULL, year int NOT NULL, display_number text NOT NULL,   -- PB-17/2026 (document_counters, kind 'poklon_bon', po firmi)
  code                text NOT NULL UNIQUE,                 -- SM-A7K3-9Q2X-M, tajni nositelj
  face_value          numeric(12,2) NOT NULL CHECK (face_value > 0),
  balance             numeric(12,2) NOT NULL CHECK (balance >= 0),
  status              voucher_status NOT NULL DEFAULT 'active',
  valid_until         date NOT NULL,
  reactivation_until  date NOT NULL,
  label               text NOT NULL DEFAULT '',             -- npr. "Hair Filler tretman" (informativno)
  sold_at             timestamptz NOT NULL DEFAULT now(),
  sold_office_id bigint REFERENCES offices(id), sold_register_id bigint REFERENCES registers(id),
  sold_user_id bigint REFERENCES users(id),
  channel             text NOT NULL DEFAULT 'pos' CHECK (channel IN ('pos','transfer','web','b2b')),
  payment_method      payment_method,                       -- NULL za B2B/web
  b2b_invoice_id      bigint REFERENCES invoices(id),       -- faza 3
  buyer_customer_id   bigint REFERENCES customers(id),
  buyer_name text NOT NULL DEFAULT '', buyer_email text NOT NULL DEFAULT '',
  recipient_name text NOT NULL DEFAULT '', message text NOT NULL DEFAULT '',
  email_sent_at timestamptz, email_error text,
  note                text NOT NULL DEFAULT '',
  UNIQUE (issuer_company_id, year, number)
);
CREATE INDEX vouchers_brand_status ON vouchers (brand_id, status, valid_until);
CREATE INDEX vouchers_issuer ON vouchers (issuer_company_id, status);

CREATE TABLE voucher_transactions (
  id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  voucher_id    bigint NOT NULL REFERENCES vouchers(id),
  kind          voucher_tx_kind NOT NULL,
  amount        numeric(12,2) NOT NULL,        -- sale/reactivate/redeem_reversal +, redeem/expire/refund/void −
  balance_after numeric(12,2) NOT NULL,
  company_id    bigint NOT NULL REFERENCES companies(id),   -- tko je knjižio (izvođač kod redeem)
  office_id bigint REFERENCES offices(id), register_id bigint REFERENCES registers(id),
  user_id bigint REFERENCES users(id),
  invoice_id    bigint REFERENCES invoices(id),  -- redeem → B2C račun; reversal → storno
  settlement_id bigint REFERENCES voucher_settlements(id),  -- NULL za interna iskorištenja
  note          text NOT NULL DEFAULT '',
  created_at    timestamptz NOT NULL DEFAULT now()
);
-- međufirmina iskorištenja koja čekaju obračun: company_id <> vouchers.issuer_company_id
CREATE INDEX voucher_tx_settle ON voucher_transactions (company_id, created_at)
  WHERE kind IN ('redeem','redeem_reversal') AND settlement_id IS NULL;

-- dio računa plaćen bonom (jedan bon po računu u fazi 1)
ALTER TABLE invoices ADD COLUMN voucher_amount numeric(12,2) NOT NULL DEFAULT 0;
-- docs.rs kind_prefix: 'poklon_bon' → PB, 'namira' → NAM
```

Kod bona: prefiks branda (`SM`) + 8 znakova Crockford base32 iz CSPRNG-a +
kontrolni znak (mod 37). Normalizacija unosa: velika slova, bez razmaka i
crtica, `O→0`, `I/L→1`. QR nosi URL provjere; Code128 nosi kod. Kod ne
otkriva izdavatelja — to je u bazi i otisnuto na bonu.

### 8.2 Prodaja na kasi

- `templates/partials/pos_grid.html`: sintetički tile **🎁 Poklon bon** prvi
  u gridu na **svakoj** blagajni branda; izdavatelj = `s.company_id` (firma
  ureda), isprave nose njezine podatke (kao i računi).
- Dijalog: iznos (chipovi 30/50/80/100/150 + ručni), *za koga*, *poruka*,
  *e-mail kupca* (ako upisan → PDF ide e-mailom), *kupac* (opcionalno,
  postojeća pretraga kupaca), naplata **Gotovina / Kartica** (virman samo sa
  stranice *Bonovi* nakon izvoda → `pending` → `active`).
- Handler `POST /vouchers/sell` (novi `src/handlers/vouchers.rs`): u jednoj
  transakciji: brojač `poklon_bon` za `s.company_id`, generiraj jedinstveni
  kod (retry na UNIQUE), `INSERT vouchers` + `voucher_transactions(sale)`; ne
  dira `invoices`, zalihu ni `invoice_counters`. Idempotentni token kao na
  checkoutu.
- Odgovor (`partials/voucher_done.html`): gumbi za ispis kao
  `print::buttons_for_bytes` — **bon** (bespoke `escpos::Doc` s `.qr()` i
  Code128) + **potvrda** (`SimpleDoc`), PDF A4 (`PdfDoc` + novi opcionalni QR
  blok), *Pošalji e-mailom* (generalizirati `mailer::InvoiceEmail` u
  `DocumentEmail`).

### 8.3 Iskorištenje na kasi

- `pos_cart.html` dijalog *Ostalo*: gumb **Poklon bon** → polje koda
  (skener/tipkanje; kamera QR u PWA — kasnije). Tražilica grida: unos koji
  počinje prefiksom branda (`SM-`) otvara isti dijalog (skener radi bilo
  gdje). `GET /vouchers/lookup?code=` vraća saldo/rok/izdavatelja (HTMX).
- `CartForm` + `voucher_code`, `voucher_amount`; `pos_cart.html` skriveni
  inputi uz `payment`/`partner_id`.
- `checkout()` (`pos.rs:640`): prije `tx.begin()` validiraj kod, brand,
  status, rok; `use = min(balance, total, traženo)`; `remainder = total − use`;
  `payment = remainder>0 ? odabrana metoda : Other`. U transakciji, uz loyalty
  (`:857`): uvjetni `UPDATE vouchers SET balance = balance − $1, status = CASE
  WHEN balance − $1 = 0 THEN 'used' ELSE status END WHERE id=$2 AND
  status='active' AND balance >= $1 AND valid_until >= current_date RETURNING
  balance` — 0 redaka → `AppError::Bad("Bon nema pokriće ili nije aktivan")`
  i rollback; zatim `voucher_transactions(redeem, −use, company_id =
  s.company_id, invoice_id)`; `invoices.voucher_amount = use`. Interno ili
  međufirmino odlučuje usporedba `company_id` s `vouchers.issuer_company_id`
  — ništa se posebno ne označava.
- Fiskalno: `FiscalContext`/`compute_zki` i `RacunZahtjev` dobivaju
  `nacin_plac = if voucher_amount > 0 { "O" } else { payment_method.code() }`
  (jedno mjesto u `fiscal/mod.rs`). Napojnica bonom nije dopuštena
  (`tip_method` ostaje G/K). Partner-checkout odbija `voucher_code`.
- `Receipt`/`receipt.html`/`escpos::receipt_bytes`/`invoice_pdf`: blok
  plaćanja iz §4.3, *Preostalo na bonu*.
- Storno (`invoices.rs:348`): ako `voucher_amount > 0` → `redeem_reversal`
  (+iznos, status `active` ili `expired` prema roku), veza na storno račun.

### 8.4 Blagajna i izvještaji

- `register.rs` utržak: gotovinske prodaje = `SUM(total − voucher_amount)` za
  `payment_method='cash'` **+** `SUM(face_value)` bonova prodanih gotovinom
  na toj blagajni od zadnje predaje; ispis presjeka dobiva redak *Prodani
  poklon bonovi (gotovina)*. `cash_max` alarm ih uključuje.
- `reports.rs` *po načinu plaćanja*: gotovina/kartica prikazuju
  `total − voucher_amount`, novi redak **Poklon bon (iskorišteno)** =
  `SUM(voucher_amount)`; promet ostaje `SUM(total)` (bon je plaćanje).
  Novi izvještaj **Bonovi** (`/bonovi/izvjestaj`, mjesec, po firmi): prodano
  (broj, iznos, po načinu plaćanja, po kanalu), iskorišteno — interno /
  međufirmino po izvođaču, storno, isteklo → prihod, vraćeno, **saldo
  obveza na kraju mjeseca**; CSV (`csv_response` helperi). **Saldo obveza po
  bonovima na dan** (za 31. 12.) s popisom otvorenih bonova, po firmi. I-RA
  CSV nepromijenjen (prodaja bona nije račun).

### 8.5 Stranica *Bonovi* (`/bonovi`, nav 🎁, `can_sell`)

Popis (pretraga po kodu/broju/kupcu, filter izdavatelj/status/mjesec), detalj
(`/bonovi/{id}`): zaglavlje s izdavateljem, knjiga transakcija s linkovima na
račune, akcije: *Ispis* (80 mm / PDF), *E-mail*, *Reaktiviraj* (voditelj,
unutar `reactivation_until`; vlasnik i poslije uz napomenu), *Povrat na IBAN*
(vlasnik firme izdavatelja; `refund` = −saldo), *Poništi* (vlasnik; samo isti
dan, bez iskorištenja — ispravak krive prodaje; gotovina se vraća kroz
`cash_out` kretanje), *Novi bon (uplata na račun)* (vlasnik, bira firmu na
čiji je račun uplaćeno). Javna provjera `GET /bon/{code}` bez prijave:
valjan/nevaljan, saldo, vrijedi do, izdavatelj — rate-limit po IP-u.

### 8.6 Modul *Namire* (`/bonovi/namire`, `can_view_reports`; akcije `can_admin_company`)

Popis po mjesecu i paru sa statusom; detalj = §4.6. *Zaključaj*: u
transakciji dodijeli `NAM-n/gggg` (`create_doc`-stil brojač, vrsta `namira`,
firma = izdavatelj), veži transakcije (`settlement_id`), izračunaj proviziju
(brand postavka ili `voucher_agreements` za par i razdoblje), kreiraj B2B
račun provizije (obrazac `orders.rs::create_b2b_invoice`: kupac-firma po
OIB-u, prvi aktivni register izdavatelja za numeraciju, `is_b2b`, `transfer`,
stavka = `voucher_commission_product_id`, bruto = neto × (1 + PDV) ako je
izdavatelj u sustavu, inače neto — postojeća `E` logika u `einvoice.rs`),
nakon commita `send_einvoice_core` ako `einvoice_auto`. Ako u istom mjesecu
postoji zaključen obračun suprotnog smjera, ponudi *Prebij* →
`offset_settlement_id` na oba, na PDF-u razlika za uplatu. *Označi plaćeno*:
`paid_at/amount/ref`; `paid_amount ≠ payable` (ili razlika kod prijeboja) →
status ostaje `locked` + alarm. Izlazi: HTML, PDF (`PdfDoc` + `PaymentSlip`
HUB3 iz `hub3.rs`), CSV. Postavke → *Poklon bonovi*: postavke branda +
iznimke po paru.

### 8.7 Ispis i e-mail

- `escpos.rs`: `voucher_bytes(&VoucherSlip, &PrinterCfg)` (veliki iznos, kod,
  QR modul 6, Code128, rok, izdavatelj, uvjeti) i `SimpleDoc` za
  potvrdu/obračun.
- `pdf.rs`: `PdfDoc.qr: Option<QrBlock{label,data}>` (postojeći `QrElement`),
  builder `vouchers::build_pdf` (A4, po želji A5 rez).
- `mailer.rs`: `DocumentEmail { to, subject, intro, pdf_name, pdf, footer }`;
  `InvoiceEmail` postaje tanki wrapper. Podsjetnik 30 dana prije isteka
  (faza 3, isti mailer, dnevni job).

### 8.8 Pozadinski poslovi (`main.rs`, kostur kao `retry_sweeper`)

`vouchers::daily_sweeper`: interval 1 h, radi jednom po kalendarskom danu
(Europe/Zagreb): (1) `active` & `valid_until < today` → `expired`;
(2) `expired` & `reactivation_until < today` → `lapsed` + `expire(−balance)`;
(3) prvog u mjesecu: nacrti `voucher_settlements` za prethodni mjesec za
svaki usmjereni par (izdavatelj, izvođač) s nezaključenim međufirminim
`redeem/redeem_reversal` transakcijama; (4) faza 3: podsjetnici. Sve greške
se logiraju, petlja nikad ne puca.

### 8.9 Prava

| Radnja | Uloga |
|---|---|
| prodaja, iskorištenje, provjera, ispis | `can_sell` (blagajnik+) |
| reaktivacija u roku, ponovno slanje e-maila | `can_manage_catalog` (voditelj+) |
| povrat, poništenje, novi bon po uplati, zaključavanje/prijeboj/plaćanje obračuna, postavke | `can_admin_company` (vlasnik/admin) |
| izvještaji, CSV, pregled obračuna | `can_view_reports` (uklj. knjigovođa) |

### 8.10 Rubni slučajevi

- Bon drugog branda / nepostojeći kod → odbij bez otkrivanja postoji li kod.
- Iznos > saldo → odbij; blagajnik bira manji iznos.
- Dva bona na jednom računu → faza 1: ne (jedan bon, ostatak gotovina); faza 2:
  `invoice_payments` tablica ako se pokaže potreba.
- Bon kupljen u Prečkom, iskorišten u Prečkom → interno, nikad u obračunu;
  isti bon dijelom u Prečkom, dijelom u Rixosu → samo dio iz Rixosa u
  obračun Beauty → Premium.
- Storno nakon zaključenog obračuna → negativna stavka sljedećeg mjeseca.
- Bon istekao između provjere i naplate → uvjetni UPDATE odbija, poruka.
- Izgubljeni bon: nositelj; ako je kupac poznat, vlasnik izdavatelja može
  `void` + novi bon istog salda (`sale` s `payment_method NULL`, napomena).
- Bon „za tretman" skuplji od salda → doplata; jeftiniji → ostatak ostaje.
- Popusti: bon se primjenjuje **nakon** svih popusta, na iznos za platiti.
- Povrat proizvoda kupljenog bonom → storno računa vraća saldo na bon, ne novac.
- Izvođač izvan PDV-a prijeđe prag → `companies.vat_liable` se mijenja;
  bonovi ne trebaju ništa (PDV je stvar računa i provizije od tog datuma).
- Firma istupi iz ugovora → kasa te firme odbija tuđe bonove nakon datuma
  (`voucher_agreements.valid_to` ili flag na firmi); njezini bonovi vrijede
  kod ostalih do isteka po ugovoru.

### 8.11 Testovi

Jedinični: generiranje/normalizacija/kontrolni znak koda; izračun
`use/remainder` i fiskalne oznake; interno vs međufirmino; matematika
obračuna sa stornom, zaokruživanjem i prijebojem suprotnih smjerova; UBL
eRačuna provizije za izdavatelja u sustavu i izvan (`dump_ubl` obrazac).
Integracijski (lokalna baza, skill `verify`): prodaja → potvrda + bon;
naplata bonom u cijelosti i djelomično; dvostruko istovremeno iskorištenje →
točno jedno prolazi; storno vraća saldo; istek/lapsed job; zaključavanje
obračuna kreira B2B račun; uplata ≠ obračun diže alarm. Fiskalni test: račun
s O dobiva JIR na `cistest`.

### 8.12 Faze i procjena

| Faza | Sadržaj | Procjena |
|---|---|---|
| **0 — odluke** | §9 s knjigovođom/odvjetnikom, višestrani ugovor potpisan, Opći uvjeti, skriveni proizvod „Naknada za distribuciju bonova" s KPD-om | 1–2 tjedna kalendarski, 0 dev |
| **1 — bon** | 0022 migracija, prodaja na svim kasama (izdavatelj = firma ureda), iskorištenje svugdje (i djelomično), storno, fiskalna oznaka O, ispisi/PDF/e-mail, stranica *Bonovi*, blagajna i izvještaji po firmi, dnevni job istek, saldo obveza + CSV | 5–7 dev-dana |
| **2 — namire** | modul obračuna po paru, zaključavanje, eRačun provizije (S/E), prijeboj suprotnih smjerova, HUB3, uparivanje uplate, dashboard alarmi, postavke branda + iznimke | 3–4 dev-dana |
| **3 — kanali** | B2B prodaja bonova (UBL kategorija O, KPD 66.19.99, izuzeće iz prometa/I-RA), web prodaja (stranica + payment gateway + webhook → `POST /api/vouchers`, 14 dana odustanak), javna provjera, podsjetnici | 6–9 dev-dana (gateway ovisi o pružatelju) |

Go-live faze 1 ne ovisi o fiskalizaciji (prodaja bona nije fiskalna), ali
iskorištenje treba live CIS u firmi izvođača — **uzajamno prihvaćanje kreće
kad su sve četiri firme na Nimbusu s fiskalizacijom**; do tada faza 1 radi na
testu.

### 8.13 Što je implementirano (26. 8. 2026.)

> **Rollout:** bonovi kreću tek kad je **zadnja poslovnica na Nimbusu** — wshp
> blagajna ne može iskoristiti bon. Postupak prelaska (API za loyalty na
> Nimbusu, satni `migrate_legacy --incremental`, registri, zaliha) je u
> `docs/cutover-runbook.md`.

Faze 1 i 2 u cijelosti, provjereno lokalno (prodaja → iskorištenje kod druge
firme → storno → djelomično iskorištenje + gotovina → obračun → zaključavanje
s eRačunom provizije → uplata; istek → reaktivacija → istek roka → prihod;
povrat; poništenje; uplata na račun → aktivacija):

- `migrations/0022_vouchers.sql` — tablice iz §8.1 (+ `vouchers.sale_token`
  za idempotentnu prodaju, `vouchers.channel`, `invoices.voucher_id`).
- `src/handlers/vouchers.rs` — kodovi (Crockford base32 + kontrolni znak,
  normalizacija O→0, I/L→1), prodaja na kasi (`POST /vouchers/sell`), uplata
  na račun (`POST /bonovi`, status `pending` → *Aktiviraj*), provjera u
  naplati (`GET /vouchers/lookup`), iskorištenje/storno unutar transakcije
  računa, stranica *Bonovi* (`/bonovi`, detalj, reaktivacija, povrat na
  IBAN, poništenje), javna provjera `GET /bon/{kod}` (QR), mjesečni izvještaj
  po izdavatelju + CSV (`/bonovi/izvjestaj[.csv]`), otvoreni bonovi na dan
  (`/bonovi/saldo.csv`), namire (`/bonovi/namire`: nacrt → zaključaj →
  eRačun provizije → prijeboj → plaćeno), PDF/CSV obračuna s HUB3 nalogom,
  dnevni sweeper (istek, istek roka → `expire`, nacrti obračuna) +
  `POST /bonovi/sweep` na zahtjev, alarmi na dashboardu, postavke branda i
  iznimke provizije u Postavkama.
- Kasa: tile *Poklon bon* (prodaja u ime firme blagajne, gotovina/kartica,
  potvrda + bon na termalni pisač / PDF / e-mail), gumb *Poklon bon* u
  naplati (skener u tražilici otvara dijalog), djelomično plaćanje bonom s
  ostatkom gotovina/kartica; `invoices.voucher_amount`, fiskalna oznaka
  **O** kad je dio plaćen bonom (`fiscal/mod.rs`), blok plaćanja na računu
  (HTML/termalni/PDF), napojnica nikad bonom.
- Blagajna i izvještaji: utržak = gotovina računa **bez** dijela plaćenog
  bonom + gotovina od prodanih bonova; redak *Poklon bon (iskorišteno)* u
  izvještajima; I-RA CSV označava račune plaćene bonom.
- Provizija: skriveni servis „Naknada za distribuciju poklon bonova" (KPD
  82.99.09, `purpose='salon'`) nastaje automatski pri prvom zaključavanju;
  eRačun s PDV-om samo kad je izdavatelj u sustavu (postojeća `E` logika).
- Konfiguracija: `PUBLIC_URL` u `.env` (QR link za provjeru bona).

**Loyalty kartica kao nositelj bona (26. 8. 2026., migracija `0023_voucher_cards.sql`):**
bon se može vezati uz osobu (`vouchers.holder_customer_id`) pri prodaji na
kasi („Na loyalty karticu"), kod uplate na račun ili naknadno na stranici
bona; kupac na kartici može imati više bonova, a jedan račun može povući s
više njih (`invoice_vouchers`, `invoices.voucher_amount` = zbroj). U naplati
se skenira kod bona **ili loyalty kartica** (ili se uzima kupac odabran u
košarici — košarica pokazuje „🎁 bon X €"); loyalty popust i plaćanje bonom
rade zajedno na istom računu. Stranica kupca prikazuje bonove na kartici.
**Bonovi → Promet i dugovi** (`/bonovi/promet`, CSV): svako iskorištenje s
kupcem/karticom, izdavateljem, izvođačem, računom i obračunom; po paru
izdavatelj → izvođač otvoreno / zaključano-neplaćeno / plaćeno ove godine i
neto smjer plaćanja; obračun (HTML/PDF/CSV) nosi stupac kupac/kartica.

**Registar kartica (26. 8. 2026., migracija `0024_loyalty_cards.sql`):**
kartica je sad entitet (`loyalty_cards`: UID kako je tiskan, brand, izvor
`pool`/`customer`/`manual`), a ne samo atribut kupca. Tiskana serija
(5.000 UID-ova iz `/opt/mgms/UIDs/uid.csv` na silkycolorshop.click, QR →
`studiomarcela.hr/loyalty/<UID>`) uvezena je na lokalnu i test bazu; nove
serije se uvoze u Postavke → Poklon bonovi (lijepljenje UID-ova ili QR
URL-ova). Bon nosi `card_uid` (+ `holder_customer_id` kad je kartica
registrirana): bon se može staviti na **neregistriranu** karticu, a kad
kupac registrira karticu (na kasi ili na webu → wshp/Nimbus), bonovi su
automatski njegovi — traženje ide po kartici *i* po osobi. Kartice upisane
kupcima izvan tiskane serije (legacy 9-znamenkasti UID-ovi) automatski ulaze
u registar kao `customer`.

Napomena: registraciju kartice s weba (`studiomarcela.hr/loyalty/<UID>`)
danas obavlja **wshp** REST (`/api/loyalty/customers`); Nimbus kupce dobiva
migracijom. Dok se web ne prespoji na Nimbus, registracije s weba ne
stižu u Nimbus u realnom vremenu — kartica s bonom se u Nimbusu tada veže
uz kupca pri prvom dolasku na kasu (traženje kupca po kartici radi i za
neregistrirane kartice iz registra).

Nije u ovoj isporuci (faza 3): B2B prodaja bonova s UBL kategorijom O,
web prodaja s payment gatewayom, podsjetnici e-mailom pred istek, više bonova
na jednom računu. Legacy artikl „Poklon bon 50" u katalogu (naslijeđen iz
wshp-a) treba deaktivirati — bon se više ne prodaje kao stavka računa.

---

### 8.14 Kasa — pojednostavljeni tok (14. 9. 2026.)

Pezo: „u salonu kupac traži bon — treba ga staviti na postojeću ili novu
loyalty karticu i naplatiti gotovinom/karticom; klik, skeniraj, naplati."
Pregled na testu pokazao je da je pozadina (izdavatelj = firma blagajne,
`voucher_transactions` s firmom/poslovnicom/blagajnom/operaterom pri prodaji
i pri svakom iskorištenju, `invoice_vouchers`, Promet/Namire) točna, ali je
tok na kasi bio zakopan i dijelom pokvaren:

- **Bug:** upis/sken kartice u dijalogu prodaje zatvarao je i resetirao
  dijalog (htmx `afterRequest` pretrage kartice bubblao je do `hx-on` na
  formi). Vezanje bona na karticu pri prodaji zato nije radilo.
- **Bug:** u dijalogu plaćanja bonom istodobno su se vidjeli „Ostatak
  gotovina/kartica" i „Plati bonom" (`.pay-buttons{display:grid}` jači od
  `hidden`).
- Prodaja = mali gumb u alatnoj traci + 9 polja; kartica zadnja i
  „opcionalno". Plaćanje = ⋯ Ostalo → Poklon bon → kod → Provjeri → …;
  pretraga kupca u košarici nije poznavala neregistrirane kartice s bonom.

Napravljeno: pločica **Poklon bon** prva u gridu (svaki pregled, i pretraga
„bon"), dijalog u 3 koraka (Iznos → Loyalty kartica [sken, kamera, točan sken
se sam odabere, Enter ne šalje formu] → Gotovina/Kartica; ostalo pod „Više");
u košarici pretraga kartice prepoznaje pool karticu s bonom i otvara plaćanje
bonom, kupac sa saldom dobiva veliki gumb **Plati bonom · X €** iznad
Gotovina/Kartica, gumb **Bon** uz „Ostalo" prima sken bona ili kartice u bilo
kojem trenutku, sken QR-a kartice u tražilici proizvoda ide u pretragu
kupca. Ikone SVG umjesto emojija, SW v59.

**Dopuna istog dana (Pezo: „klik bojanje → sken kartice → za platiti 10 €“):**
sken kartice u košarici (registrirane ili ne — `CartForm.card_uid`) automatski
odbija bon (`holder_vouchers`, `use_voucher` checkbox za isključenje), košarica
pokazuje „Poklon bon −X“ i podebljano „Za platiti“; potpuno pokriven račun ima
jedan gumb „Izdaj račun · plaćeno bonom“ (način O), inače Gotovina/Kartica nose
bon preko `data-voucher-*` na `#pos-total`. Pregled računa uvijek završava
podebljanim okvirom „Za naplatu …“ = račun − bon + napojnica (nikad iznos bez
napojnice). SW v60. Deploy TEST + PROD 14. 9. 2026.

## 9. Odluke

| # | Pitanje | Tko | Stanje |
|---|---|---|---|
| 1 | Model: jedan izdavatelj (matična) ili svaka firma izdaje svoje bonove uz uzajamno prihvaćanje | vlasnik | **ODLUČENO 26. 8. 2026.: svaka firma svoje, uzajamno prihvaćanje; online i B2B izdaje Studio Marcela d.o.o.** |
| 2 | Provizija na međufirmina iskorištenja | vlasnik | **ODLUČENO 26. 8. 2026.: 3 % + PDV (ako je izdavatelj u sustavu), prijeboj s isplatom** — obrazloženje u 9.1 |
| 3 | Rok valjanosti / reaktivacija / novi rok nakon reaktivacije | vlasnik | **ODLUČENO 26. 8. 2026.: 12 / 6 / 3 mj.** |
| 4 | Povrat neiskorištenog bona | vlasnik | **ODLUČENO 26. 8. 2026.: zakonski slučaj + iznimno vlasnik, uvijek na IBAN** |
| 5 | Konta: obveze za izdane bonove, potraživanja/obveze prema povezanima, prihod od isteka, prihod/trošak provizije; analitika po bonu ili po mjesecu | knjigovođa | otvoreno — prijedlog §5 |
| 6 | Fiskalna oznaka za kombinirano plaćanje (bon + gotovina) | knjigovođa (po potrebi upit PU) | otvoreno — prijedlog O |
| 7 | KPD za proviziju | knjigovođa | otvoreno — u sustavu 82.99.09 (jedina 82.99.x šifra u KPD 2025) |
| 8 | Tekst višestranog ugovora i Općih uvjeta; potpisivanje kad ista osoba zastupa više firmi | odvjetnik | otvoreno — nacrt §6 |
| 9 | Kategorija PDV-a „O" u UBL-u za B2B prodaju bonova — potvrda kod ePoslovanja | Pezo | otvoreno — faza 3 |

### 9.1 Zašto provizija ostaje (i zašto je sad mala tema)

- Provizija **ne mijenja cijenu kupcu** (95 € je 95 € u svakom salonu) i
  **ne smanjuje prihod izvođača** (izvođač knjiži punih 95 €; izdavatelju ne
  izdaje račun). To je zaseban B2B trošak izvođača za usluge programa
  (prodaja, držanje novca, administracija, promidžba), koji se samo prebija s
  isplatom.
- Zakon je ne propisuje; traže je pravila za povezane osobe: **PDV čl. 33**
  (usluga povezanoj osobi bez prava odbitka — Beauty, Elegance — po tržišnoj
  vrijednosti) i **porez na dobit čl. 13** (transferne cijene među domaćim
  povezenima kad se razlikuju stope 10 %/18 % ili postoje gubici).
- U modelu s više izdavatelja provizija pogađa **samo međufirmina
  iskorištenja** (očekivano < 10 % prometa bonova, uglavnom online bonovi
  matične) — iznosi su simbolični, administracija nula (Nimbus generira
  eRačun i prijeboj), a odnos je potpuno dokumentiran.
- Izdavatelj izvan sustava PDV-a (Beauty, Elegance) zaračunava proviziju bez
  PDV-a; izdavatelj u sustavu s PDV-om — Nimbus to već razlikuje po
  `companies.vat_liable`.

---

## 10. Izvori (provjereno 26. 8. 2026.)

- Porezna uprava — [Poklon bonovi (ažurirano 23. 12. 2025.)](https://porezna-uprava.gov.hr/hr/poklon-bonovi-azurirano-23-12-2025/7923): KPD 66.19.99 za višenamjenske, KPD usluge za jednonamjenske.
- Porezna uprava — [Pitanja i odgovori vezani uz Zakon o fiskalizaciji (PDF, 45 str.)](https://porezna-uprava.gov.hr/UserDocsImages/Fiskalizacija/Fiskalizacija_eRacun/Pitanja%20i%20odgovori%20vezani%20uz%20Zakon%20o%20fiskalizaciji.pdf): pit. 2–3 (B2C neovisno o načinu plaćanja), pit. 17 (dokument bez isporuke nije račun), pit. 94 (386 račun za predujam).
- Porezna uprava — [Računi u krajnjoj potrošnji (ažurirano 30. 1. 2026.)](https://porezna-uprava.gov.hr/hr/racuni-u-krajnjoj-potrosnji-azurirano-30-1-2026/8034).
- 1 Ured — [Fiskalizacija 2.0 pitanja/odgovori](https://1ured.hr/korisnicka-pitanja/): prodaja MPV-a nije promet u krajnjoj potrošnji; obveza računa pri zamjeni; B2B prodaja kupona = eRačun.
- TEB — [Vrijednosni kuponi – kada se plaća PDV?](https://www.teb.hr/novosti/2019/vrijednosni-kuponi-kada-se-placa-pdv/); RRiF — [Višenamjenski vrijednosni kuponi s motrišta PDV-a](https://www.rrif.hr/clanak-22056/) (sažetak); Burza — [Jednonamjenski i višenamjenski vrijednosni kuponi](https://burza.com.hr/portal/jednonamjenski-i-visenamjenski-vrijednosni-kuponi-pdv/12812).
- TEB — [Fiskalizacija računa u krajnjoj potrošnji](https://www.teb.hr/novosti/2025/fiskalizacija-racuna-u-krajnjoj-potrosnji/); InFin — [Fiskalizacija u 2026.](https://www.infin.hr/fiskalizacija-racuna-u-krajnjoj-potrosnji-u-2026/).
- [Zakon o zaštiti potrošača](https://www.zakon.hr/z/193/zakon-o-zastiti-potrosaca) (ugovor na daljinu, predugovorna obavijest); primjer općih uvjeta poklon bona (Argentum, 2025).
- Interno: `predujmovi-i-poklon-kartice.md` (§3, §7, §8), `company/odluke.md` D-001/D-002, `gap-analiza-2026-07.md` P3.
