# Predujmovi, poklon kartice i međufirmine namire

Plan poslovnih tokova i budućih modula za Nimbus POS: predujam za uslugu,
poklon/loyalty kartice preko više firmi (brandova), obračunske namire i
blagajnički utržak. Sažetak pravnog okvira + specifikacija featura.

Nastalo iz analize u srpnju 2026.; referentna (djelomična) implementacija
postoji u `wshp-web` (vidi §10).

> **26. 8. 2026.:** za poklon bonove postoji razrađen operativni plan —
> `poklon-bon-plan.md` (nalazi, knjiženja, ugovor, namire, model u Nimbusu).
> Ovaj dokument ostaje pravna podloga (§3, §7).

---

## 1. Pravni okvir — Fiskalizacija 2.0 (od 1.1.2026.)

Dva odvojena kolosijeka:

| | B2C (krajnja potrošnja) | B2B (eRačun) |
|---|---|---|
| Što se šalje Poreznoj | **Samo sažetak**: iznos, razrada po PDV stopama, način plaćanja, JIR/ZKI. **Bez stavki, bez oznake predujma, bez referenci na druge račune.** | **Cijeli račun** (XML po EN 16931): sve stavke, tip dokumenta, reference na prethodne račune, BT-112/113/115 |
| Fiskaliziraju se i virmani (T) | Da (novost od 1.1.2026.) | — |
| Predujam vidljiv Poreznoj | Ne (samo iz knjiga, u nadzoru) | Da (propisana sekvenca, v. dolje) |
| Račun od 0,00 € | Prolazi, CIS vraća JIR bez upozorenja | — |

Službena sekvenca za **eRačun predujma** (B2B): 1) eRačun za predujam po
zaprimljenoj uplati → 2) eRačun koji stornira predujam → 3) konačni eRačun
(BT-112 ukupno, BT-113 plaćeno predujmom, BT-115 dospijeva). Svaki se
fiskalizira. Za B2C ta sekvenca NIJE propisana — dopuštene su obje varijante
iz §2.

Kontrola pokrića predujma u B2C svijetu ne postoji automatski: čuvaju je
(1) knjigovođa preko konta primljenih predujmova, (2) analitika Porezne na
razini obrazaca (npr. puno računa od 0,00 bez avansa iza sebe), (3) nadzor
s knjigama u ruci.

Izvori:
- [Tehnička specifikacija za korisnike v2.7 (Porezna, PDF)](https://porezna-uprava.gov.hr/UserDocsImages/Fiskalizacija/Tehni%C4%8Dke%20specifikacije/Fiskalizacija%20-%20Tehnicka%20specifikacija%20za%20korisnike_v2.7.pdf)
- [Fiskalizacija 2.0 — primjeri i način postupanja, eRačun za predujam (Porezna, PDF)](https://porezna-uprava.gov.hr/UserDocsImages/Fiskalizacija/Letci/F2_primjeri_20251124.pdf)

## 2. Predujam za konkretnu uslugu (npr. poklon-tretman)

Slučaj: treća osoba unaprijed plaća uslugu za nekog drugog (rođendanski
poklon), uplatom na žiro račun. "Predujam" je zakonski izraz; "avans"
kolokvijalni.

### Tok (varijanta ODBITAK — preferirana na kasi)

1. Uplata sjedne na žiro → **fiskalizirani račun za predujam** (način
   plaćanja T), stavka: `Predujam za uslugu XX, termin DD.MM.GGGG.`
   Običan broj u redovnoj seriji poslovnog prostora — bez posebne serije!
2. Na dan usluge → konačni račun: usluga +95,00; stavka
   `Odbitak predujma po računu NNN/XX/N od DD.MM.GGGG.` −95,00;
   **ukupno 0,00** → fiskalizira se normalno.
3. PDV: obračunat na predujmu, minus-stavka ga na konačnom netira —
   metoda iz Pravilnika o PDV-u (odbitak PDV-a obračunanog na predujam).

### Tok (varijanta STORNO — ako knjigovođa preferira)

Na dan usluge: storno avansnog računa (−95) + novi konačni račun na puni
iznos (+95, plaćanje T). Klijent dobije oba dokumenta, neto 0. Poklapa se
s B2B sekvencom koju propisuje Porezna, pa je nekim knjigovođama draža.

### Pravila (obje varijante)

- **Ili odbitak ili storno — nikad oboje** za isti predujam.
- Djelomično iskorištenje je legalno: predujam 200 → odbici 80 + 70,
  saldo 50 ostaje. Zbroj odbitaka NIKAD ne smije preći iznos avansa
  (višak = usluga bez računa = neizdavanje računa + utaja PDV-a).
- Storno predujma se izdaje na dan usluge, ne unaprijed.
- Predujam vrijedi dok su sve usluge iste PDV stope; "za bilo što jednom"
  klizi u režim bona (§3).
- **GDPR**: B2C račun ne mora (i najbolje da ne) sadrži ime/OIB kupca.
  Veza tko je platio drži se preko bankovnog izvoda + broja računa.
  Ime uplatitelja na računu je dopušteno (osnova: izvršenje ugovora),
  OIB/adresa se ne stavljaju ni ne traže. Plaćanje tuđe usluge je uredno
  (ispunjenje obveze od strane trećega).

## 3. Poklon kartice / stored value (novac koji klijent uplaćuje)

Ključna PDV distinkcija — **vrijednosni kuponi**:

- **Jednonamjenski bon**: kod uplate se zna mjesto isporuke i PDV
  (= jedna firma/OIB + sve iste stope). PDV pri uplati, mehanika identična
  predujmu iz §2.
- **Višenamjenski bon (MPV)**: kod uplate se NE zna (više firmi ili više
  stopa). **Bez računa i bez PDV-a pri uplati** — samo evidencija salda.
  Račun tek pri trošenju. Izdati "račun za predujam" pri uplati bila bi
  greška (prerani PDV).

**Loyalty popusti/bodovi koje firma poklanja NISU bon** — običan popust u
trenutku računa. Ne miješati na istom saldu s uplaćenim novcem klijenta.

### Model preko više firmi (brandova) — MPV

Uloge: **glavna firma = izdavatelj** (prima uplate, vodi salda kao svoju
obvezu), ostale firme = izvođači usluga.

1. **Uplata na karticu** (glavna): bez računa, bez PDV-a. Knjiži se kao
   obveza po izdanim bonovima. Novac je tuđi novac u prolazu.
2. **Trošenje** (bilo koja firma): izvođač izdaje **fiskalizirani B2C
   račun klijentu** (ne glavnoj firmi!), način plaćanja "O". PDV po
   režimu izvođača: u sustavu → s PDV-om; mali porezni obveznik → bez.
   PDV se plaća jednom, kod onog tko je uslugu odradio.
3. **Namira** (glavna → izvođač): **obračun, NE račun** — prijenos novca
   nije isporuka (usluga je već isporučena klijentu u koraku 2).
   Vjerodostojna isprava = mjesečni obračun: popis iskorištenih bonova s
   referencama na B2C račune (broj, datum, iznos) + ugovor između firmi.
   Račun "bez PDV-a" prema glavnoj bio bi pogrešan dokument.
4. **Provizija — NAPLATITI JE.** Bez provizije aranžman izgleda kao
   agencija koja radi besplatno, a gratis usluge među povezenim osobama su
   magnet za pitanja o transfernim cijenama. Skromna naknada (npr. 2–3 %
   od iskorištenog) je jedina prava B2B isporuka u modelu → glavna za nju
   izdaje **eRačun s PDV-om** izvođačima. Time glavna pokriva
   administraciju i cijeli odnos dobiva tržišnu logiku.

### Pravila namire

- Obračun i uplata poklapaju se **u cent**. Višak uplate nema etiketu →
  u nadzoru postaje zajam (treba ugovor + kamata među povezenima),
  predujam (samo ako ga ugovor predviđa) ili — najgore — prikriveni
  prihod / isplata dobiti. Ako operativno treba tampon, ugovoriti ga
  izrijekom kao rotirajući predujam.
- Trokut koji se u nadzoru mora zatvoriti: konto obveza po bonovima kod
  glavne ↔ B2C računi s "O" kod izvođača ↔ obračuni + izvodi.
- Iskorišteni bonovi ulaze u promet izvođača → **mali obveznici paze na
  prag 60.000 €** (ulazak u sustav PDV-a).

### Istekle kartice

- Neiskorišteni saldo pri isteku → **prihod glavne firme bez PDV-a**
  (oporezivog događaja nije bilo).
- Honoriranje isteklog bona je dopušteno, ali kao **procedura, ne
  iznimka**: u uvjete kartice upisati reaktivacijski rok (npr. "istekli
  saldo se na zahtjev reaktivira unutar 6 mjeseci"). Prihod se tada
  knjiži tek nakon isteka + reaktivacijskog roka; reaktivacija = storno
  prihoda + povrat u obvezu + normalno trošenje. Navika ad-hoc
  honoriranja čini rok fikcijom i ruši pouzdanost cijele evidencije.
- Kod izvođača honoriranje isteklog ništa ne mijenja: normalan B2C račun.

### Prije prve kartice

- **Ugovor među firmama**: tko drži novac, rok namire, provizija, rizik
  neiskorištenog salda, reaktivacijska procedura.
- **Blagoslov knjigovođe** za kontni plan (obveze po bonovima, prihodi od
  isteka, provizije).

## 4. Blagajna (utržak)

- **Transakcijski račun (T) ne ulazi u blagajnički utržak** — novac nikad
  nije prošao kroz ladicu; s njim bi brojanje blagajne uvijek bilo u
  minusu za iznos svakog avansa. (Implementirano u wshp-web, v. §10;
  Nimbus već vodi utržak po načinima plaćanja — zadržati.)
- Poželjno razdvojiti prikaz: gotovina / kartice / virman, jer ni kartice
  nisu fizički novac u ladici.

## 5. Web kanal — MOŽDA (kasnija faza)

> **Status: ideja.** Jedna stranica za cijeli brend; kupnja tretmana ili
> uvoznog proizvoda, iskoristivo/preuzimljivo u bilo kojem salonu.
> Ne graditi prije nego što model kartica iz §3 zaživi.

- **Usluge** idu kroz MPV bon iz §3 — i to robusno: zbog miješanih PDV
  statusa firmi u grupi PDV tretman kod kupnje objektivno nije poznat čak
  ni za točno definiranu uslugu (ovisi tko će je odraditi) → bez računa i
  PDV-a pri uplati, B2C račun kod izvođača, namira obračunom.
- **Grananje na webu**: "kupi bon / kredit" → MPV tok; "rezerviraj termin
  u salonu X s plaćanjem" → izvođač poznat → **predujam te konkretne
  firme** (§2), web samo naplaćuje u tuđe ime i za tuđi račun (ugovor!).
- **Proizvodi NE mogu kroz bon** — konkretan proizvod s poznatom stopom =
  PDV poznat = obična prodaja na daljinu, PDV odmah. Model: uvoznik
  prodaje u svoje ime (B2C račun + fiskalizacija kod plaćanja), salon je
  samo točka preuzimanja bez prihoda; zaliha u salonu = komisijska roba
  (vlasništvo ostaje uvozniku, ugovor o komisiji).
- Bonom se u salonu može platiti i proizvod ako ga prodaje uvoznik —
  opet samo B2C račun uvoznika s plaćanjem "O".
- **Oprez ako se ikad otvori dostava izvan HR**: EU prodaja na daljinu
  preko 10.000 € godišnje → OSS / PDV zemlje kupca.

## 6. Nabava iz EU za male obveznike — MOŽDA (kasnija faza)

> **Status: ideja, mali volumen.** Firma B (izvan sustava PDV-a) nabavlja
> robu izravno od nepovezanog EU proizvođača i prodaje bez PDV-a.
> Legalno — dobavljač je nepovezan pa transfernih cijena nema; PDV se
> plaća jednom, na nabavnu vrijednost, a B-ova marža je čista.

- **Prag stjecanja 10.000 € neto godišnje**: ispod praga PDV zaračunava
  dobavljač; iznad (ili opcijom) B traži PDV identifikacijski broj i sam
  obračunava hrvatskih 25 % na stjecanje, bez odbitka — ali za prodaju i
  dalje ostaje mali obveznik. Voditi evidenciju stjecanja!
- **Čiji PDV ispod praga ovisi o prijevozu**: talijanski (22 %) samo ako
  prijevoz organizira kupac; ako roba ide na zajedničkoj paleti s
  uvoznikovom, uvoznik B-u **prefakturira udio prijevoza** da uvjet bude
  istinit. Ako dobavljač šalje robu → OSS s hrvatskih 25 %. Ne pristajati
  na netočne klauzule isporuke radi 3 boda razlike.
- **Papiri**: račun glasi na B (ne "dodatne kutije" na uvoznikovom
  računu!), plaćanje s B-ovog računa, otpremnica po firmi na paleti,
  normalna maloprodajna evidencija/zaduženje robe kod B.
- Isplativost: ušteda = PDV na B-ovu maloprodajnu maržu, dok je B ispod
  prodajnog praga od 60.000 €. Za mali volumen skupljih proizvoda ima
  smisla; za velike količine ne (prag i administracija).

### Model "firma C" — prodaja preko webshopa glavne firme

Namjenska mala firma C (izvan sustava PDV-a) nabavlja robu od nepovezanih
EU dobavljača i prodaje je **u svoje ime** preko webshopa glavne firme;
saloni ostalih firmi su samo točke preuzimanja ("čuvaju proizvode").
Brojke se poklapaju: max ~600 kom/god (prag 60k prodaje) × ~10 € nabavne
≈ 6k € stjecanja → trajno ispod praga stjecanja od 10k.

- **C je prodavatelj i izdaje (fiskalizirane!) račune** — mali obveznici
  fiskaliziraju normalno; C treba svoj FINA cert i poslovni prostor.
  Kupac plaća C-u (ili glavna naplaćuje u tuđe ime → pass-through +
  obračun). Preuzimanje u salonu SAMO za unaprijed plaćene narudžbe —
  bez gotovine na pultu tuđe firme.
- **Tri ugovora, svi uz naknadu**: glavna↔C platforma/posredovanje s
  provizijom (eRačun s PDV-om); saloni↔C čuvanje robe uz naknadu +
  otpremnice (roba u tuđem prostoru mora imati papir!); C↔dobavljač
  (C ugovara, plaća, organizira/prefakturira prijevoz).
- **Webshop jasno prikazuje C kao prodavatelja** (naziv, OIB, uvjeti);
  prodaja na daljinu = 14 dana povrata bez razloga → tok povrata kroz
  salon natrag u C-ovu zalihu + C-ov storno. Miješana košarica (MPV bon +
  proizvod) = dva prodavatelja, dva dokumenta na checkoutu.
- **Granice**: jedan C, stvarne funkcije (nabava, zaliha, rizik,
  reklamacije kod C), ispod oba praga; preko 60k → C ulazi u sustav, ne
  otvara se "firma D" (v. §7). Ne seliti u C postojeći PDV promet drugih
  firmi — samo novi mali kanal.

## 7. Što NE raditi (anti-uzorci)

- **Podcijenjena prodaja povezanoj firmi izvan sustava PDV-a** ("prodamo
  za 10 €, B proda za 100 bez PDV-a"): Zakon o PDV-u (čl. 33) za
  povezane osobe s primateljem bez prava odbitka propisuje osnovicu =
  **tržišna vrijednost**; nju Porezna izvodi i unatrag iz maloprodajne
  cijene (metoda preprodajne cijene). "Nabavna + marža" i "ne prodajemo
  drugima" nisu obrana. Carinska deklaracija + eRačun (sa stavkama!) +
  fiskalizirana maloprodaja čine automatski vidljiv trokut.
- **Marža koja ne prati funkcije**: među povezanima zarada pripada onome
  tko nosi funkcije i rizike; polica koja zaradi 900 % dok uvoznik nosi
  sve rizike je nedokaziva alokacija.
- **Umjetna podjela poslovanja**: cijepanje prometa na više malih firmi
  radi ostanka ispod praga od 60.000 € (ili "otvorimo još koju firmu")
  ruši se po gospodarskoj suštini (OPZ) i doktrini zloupotrebe prava —
  grupu mogu preknjižiti kao jednog obveznika unatrag. Jedan B unutar
  pragova = uredno; klonirani B-ovi = crvena zastava.
- **Namira koja ne odgovara obračunu u cent** (v. §3) i **ad-hoc
  honoriranje isteklih bonova** umjesto pisane reaktivacijske procedure.
- Konstrukcija čija je jedina svrha porezna ušteda ne preživljava čak ni
  kad je svaki pojedinačni korak formalno uredan.

## 8. Featuri za Nimbus POS (roadmap)

### 5.1 Predujmovi (per klijent / per uplata)

- Entitet `advance`: veza na avansni račun (invoice id), iznos, saldo,
  opcionalno klijent, termin, status (aktivan / iskorišten / storniran).
- Na kasi: akcija "Odbitak predujma" → odabir aktivnog predujma → minus
  stavka s auto-tekstom `Odbitak predujma po računu X od Y`.
- **Tvrda validacija**: odbitak ≤ min(saldo predujma, iznos košarice) —
  ono što wshp-web nema (tamo je disciplina ručna).
- Podrška i za storno-varijantu (storno avansa + novi puni račun) —
  postojeći storno mehanizam + veza na predujam.
- Izvještaj: otvoreni predujmovi (= konto primljenih predujmova za
  knjigovođu).

### 5.2 Poklon kartice (MPV preko brandova)

- Entitet `gift_card`: UID, brand, saldo, valuta, datum isteka, status
  (aktivna / istekla / reaktivirana / zatvorena); transakcije
  (uplata / trošenje / istek / reaktivacija / povrat).
- Uplata: BEZ računa (samo transakcija salda kod glavne firme članice
  branda označene kao izdavatelj).
- Trošenje: normalan B2C račun kod bilo koje firme branda, način
  plaćanja "O — poklon kartica", atomski dekrement salda.
- Istek: cron koji istekle saldo označava i priprema knjiženje prihoda
  tek NAKON reaktivacijskog roka; reaktivacija jednim klikom unutar roka.

### 5.3 Mjesečni obračun namire

- Generiranje obračuna po firmi-izvođaču: popis B2C računa plaćenih
  karticom (broj, datum, iznos), zbroj, provizija izdavatelja, neto za
  isplatu. PDF + CSV za knjigovođu.
- Obračun se zaključava; uplata se evidentira i mora odgovarati u cent
  (upozorenje na razliku).
- Provizija: automatski nalog za eRačun izdavatelja prema izvođačima.

### 5.4 Izvještaji / kontrole

- Saldo obveza po bonovima (izdavatelj) u svakom trenutku.
- Alarm: račun od 0,00 bez vezanog predujma; odbitak bez pokrića;
  uplata namire ≠ obračun.
- Za nadzor: jedan klik → trokut predujam/bon ↔ računi ↔ obračuni.

## 9. Otvorena pitanja (za knjigovođu)

1. Kontni plan: konto primljenih predujmova, obveza po bonovima, prihoda
   od isteklih bonova, provizija.
2. Visina provizije izdavatelja (transferne cijene — tržišna razina).
3. Rok valjanosti kartica + reaktivacijski rok (prijedlog: 12 mj + 6 mj).
4. Preferira li odbitak ili storno varijantu za predujmove na kasi.
5. Rok izdavanja računa za predujam po primitku uplate na žiro
   (provjeriti aktualni pravilnik — ne tvrditi napamet).

## 10. Referentna implementacija u wshp-web (srpanj 2026.)

Minimalne izmjene, necommitane u trenutku pisanja:

- `PosView.addTemporaryProduct()`: ručna stavka prihvaća negativnu cijenu
  (odbijena samo prazna i 0); `pos.xhtml` polju cijene maknut
  `minValue="0"`. Račun s ukupno 0,00 prolazi cijeli lanac (kasa → PDV
  izračun → fiskalizacija, CIS vraća JIR).
- `PosView.getTotalForTodayNumber()`: računi s načinom plaćanja
  "Transakcijski račun" isključeni iz utrška (cashBalance stranica i oba
  ispisa presjeka).
- Bez zaštite pokrića predujma — disciplina je ručna (zato §8.1 tvrda
  validacija u Nimbusu).
