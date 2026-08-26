# Studio Marcela — pregled poslovanja i sustava

Živi dokument: visoka razina cijelog poslovanja, da svaka buduća odluka i
featur ima jedno mjesto gdje se vidi cjelina. Detalji po temama idu u
zasebne dokumente (v. dno).

## 1. Tko smo

Lanac frizerskih salona **Studio Marcela**. Matična firma:
**studio marcela d.o.o.** Dio salona posluje kao zasebne pravne osobe —
u Nimbusu modelirano kao **brand**: zajednički artikli, cjenici,
djelatnici i kupci, a račune uvijek izdaje firma ureda (vlastiti OIB,
fiskalni cert).

Uz salone, matična firma je **ekskluzivni distributer za Hrvatsku**
proizvoda **Silky technobasic** (Italija): centralno skladište kod
matične firme, distribucija u vlastite salone.

## 2. Digitalni ekosustav

| Sustav | Što radi | Veze |
|---|---|---|
| **studiomarcela-rs** | javni web (Rust + HTMX) | šalje online rezervacije u booking |
| **booking** (`/home/pezo/booking`) | djelatnici, smjene, godišnji/bolovanja, termini, statistika | prima rezervacije s weba |
| **nimbus-pos** (ovaj repo) | POS/kasa, fiskalizacija 1.0 + 2.0, skladište i distribucija | budućnost: veza na booking (predujam za termin) |
| **Loyalty program** | kartice s trajnim 10 % popustom, rođendanski popusti | živi u nimbus-pos |

## 3. Tokovi robe (Silky)

```
Silky (Italija)
      │  uvoz (nabava, EU stjecanje)
      ▼
Centralno skladište — studio marcela d.o.o.
      │  narudžba salona → otpremnica/isporuka
      ├────────────────────────────┬─────────────────────────────┐
      ▼                            ▼                             ▼
Salon (ista firma)          Salon (druga firma)           Budući web kanal
  interna izdatnica           B2B račun/eRačun               (v. predujmovi-i-
      │                            │                          poklon-kartice.md §5)
      ├─ salonska potrošnja        ├─ salonska potrošnja
      │  (razduženje bez           │
      │   praćenja po komadu)      │
      └─ maloprodaja               └─ maloprodaja
         (zaliha se vodi!)            (zaliha se vodi!)
```

Dva režima potrošnje, **strogo odvojena**:

- **Salonska upotreba** — potrošni materijal u radu; potrošnju po komadu
  je nemoguće pratiti. Vodi se samo zaduženje salona (što je isporučeno).
- **Maloprodaja** — consumer proizvodi koje salon preprodaje krajnjim
  kupcima; zaliha se vodi po komadu, prodaja skida zalihu, storno vraća.

Svaki tok robe mora imati **dokument**: narudžba, otpremnica, primka,
(među)skladišnica, inventura. Svaki dokument mora imati tri izlaza:
**PDF A4**, **termalni 80 mm** i **HTML** prikaz.

## 4. Tokovi novca

- **B2C**: saloni fiskaliziraju svaki račun (gotovina/kartica/virman —
  od 1.1.2026. fiskalizira se i virman). Fiskalizacija 1.0 (CIS/JIR) +
  eRačun po potrebi.
- **B2B unutar grupe**: isporuke matične → saloni drugih firmi idu s
  eRačunom (obveza od 1.1.2026. za PDV obveznike). Transferne cijene
  među povezenima moraju biti tržišne (v. `../predujmovi-i-poklon-kartice.md` §7).
- **Budućnost**: predujmovi za termine, poklon/vrijednosne kartice preko
  svih firmi branda, mjesečne namire s provizijom izdavatelja —
  kompletna pravna analiza i roadmap u `../predujmovi-i-poklon-kartice.md`.

## 5. Načela

1. **POS mora biti trivijalan za korištenje** — tablet-first, frizerka
   usred smjene naplaćuje u par dodira; sve ostalo je sekundarno.
2. **Svaki promet robe i novca ima ispravu** — ništa se ne seli "na
   riječ"; nadzor mora moći zatvoriti trokut dokument ↔ račun ↔ izvod.
3. **Potpuna usklađenost**: fiskalizacija 1.0 + 2.0, PDV po stopama,
   pravila za predujmove/bonove, transferne cijene među povezenima.
4. **Jedna istina po podatku**: artikli/cjenici/kupci na razini branda,
   računi i zalihe na razini firme/ureda.

## 6. Dokumenti

- `odluke.md` — registar poslovnih odluka (otvorene i donesene)
- `../predujmovi-i-poklon-kartice.md` — predujmovi, poklon kartice, namire (pravni okvir + roadmap)
- `../poklon-bon-plan.md` — poklon bon (v2, svaka firma izdaje, sve prihvaćaju): plan implementacije, knjiženja, višestrani ugovor, mjesečne namire, isprave B2C/B2B (26. 8. 2026.)
- `../gap-analiza-2026-07.md` — analiza UX-a i praznina u usklađenosti (srpanj 2026.)
