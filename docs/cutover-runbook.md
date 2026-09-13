# Prelazak s wshp POS-a na Nimbus — runbook

Stanje 26. 8. 2026. Ovo je operativni postupak za dan prelaska i paralelni
period; tehnička pozadina je u `README.md` (*Migrating data from the legacy
system* i *Parallel rollout*).

**Napravljeno 26. 8. 2026. (commit 239ef13):** nova verzija deployana na prod
(migracije do 26), `.env` dopunjen (PUBLIC_URL, API_KEYS = wshp ključ,
LEGACY_DATABASE_URL, SMTP), partnerske firme + bazen kartica uvezeni, prvi
`--incremental` prošao bez upozorenja (1154 kupaca, 28 095 računa, 911
uuid-a), satni cron aktivan, test-site (marcela.test) preusmjeren na pos2 za
probu.

**Napravljeno u nedjelju 30. 8. 2026. (prod, `pos2`):**

* proba na testu: današnji `silky` dump (`/opt/morningDump.backup`) vraćen u
  `silky_legacy` na test serveru, `--incremental` + `--office X --stock` za
  svih 5 poslovnica prošli (log `/opt/nimbus-pos/golive-rehearsal-20260830.log`);
* prod: `--incremental` (kursor 113451, ništa novo — cron je ažuran) i
  **zaliha prenesena** za PJIG, Ilica, PRE, DUB, DUBR (`golive-stock-20260830.log`,
  runs 102–107; jedino upozorenje: dva wshp reda "Poklon bon 50" → uzet 100).
  Nedjelja je bez wshp računa, pa je snimka zalihe točna za ponedjeljak. Ako
  netko ipak još proda u wshp-u prije prelaska, ponoviti
  `./migrate_legacy --incremental --office <PRE…> --stock` — delta-logika,
  smije se dok u Nimbusu za tu poslovnicu nema prodaje;
* **registri (1.5)**: svaka SM poslovnica (1 Galleria, 3 Ilica, 4 Prečko,
  5 Rixos, 7 Sheraton) ima **Blagajna 5** (uređaj 5, `escpos_service` =
  Android + ESC/POS Print Service kao stari POS), stari uređaj 4 deaktiviran
  (ostaje za povijest i sync);
* **operateri**: wshp blagajnice su bile migrirane kao *neaktivne* (nikad nisu
  imale lozinku, `active = has_password`) pa ih POS "Tko prodaje?" nije nudio.
  Popravljeno u `migrate_legacy` (operater s računom u zadnjih 180 dana =
  aktivan, matična poslovnica = gdje najviše izdaje) i podacima: 20 aktivnih
  zaposlenica po Booking popisu (matična poslovnica iz Bookinga, OIB iz
  platnih lista), 3 dodane iz Bookinga koje nisu bile u wshp-u (Bulum, Prlenda,
  Petrinić — sync ih veže po `user<wshp id>`), Gaši → Prekpalaj (isti OIB),
  admini (Marko, Marcela, Jadranka) bez matične poslovnice = "sve poslovnice",
  partnerski saloni Sigečica/Jaruščica dobili blagajnice. SQL:
  `docs/sql_golive_users_registers_2026-08-30.sql`. **Bez OIB-a nema računa**
  (Pezo, 30. 8.): operater bez 11-znamenkastog OIB-a prikazan je u "Tko
  prodaje?" zasivljen ("nema OIB"), ne može se odabrati, a naplata i storno
  ga odbiju — nema više zamjene OIB-om firme. Postavke → Korisnici pokazuje
  značku *bez OIB-a*; danas su to Kukrika, Jana Tolić i 11 partnerskih
  blagajnica;
* **certifikati (1.6)** učitani za sve 4 firme, `fiscal_env` još **disabled**.
  Gotcha: stari FINA `.p12` (2025) su RC2-40 → OpenSSL 3 ih ne otvara
  ("Certifikat se ne može otvoriti s tom lozinkom") — pretvoriti:
  `{ openssl pkcs12 -in X.p12 -passin pass:… -legacy -nocerts -nodes -passout pass:; openssl pkcs12 -in X.p12 -passin pass:… -legacy -nokeys; } | openssl pkcs12 -export -passout pass:… -out novi.p12`
  (lozinka svih = ona iz `Invoice.java`). Istek: **SM d.o.o. 7. 12. 2026.**,
  Beauty 7. 3. 2029., Elegance 16. 3. 2029., Premium 29. 6. 2031.;
* **TLS prema CIS-u**: sustavni CA ne poznaje *Fina RDC 2020* (poslužitelj
  ne šalje lanac) → `FISCAL_CA_PEM=/home/debian/nimbus-pos/fina-ca.pem`
  (Fina Root CA + Fina RDC 2020 iz `/opt/mgms/AutootpadKarambol/fiskal/*.cer`)
  u `.env`, servis restartan; `curl --cacert fina-ca.pem https://cis.porezna-uprava.hr:8449/FiskalizacijaService` → 405 (dosegnut).

**Napravljeno u noći 12./13. 9. 2026. (prelazak):**

* wshp prod dump 12. 9. 21:58 vraćen u lokalni wshp (test) i u `silky_legacy` na testu; Nimbus prod
  sync ažuran (kursor 117188), **snimka zalihe ponovljena za svih 8 poslovnica** (11 redova),
  backup `~/db-backups/nimbus_pos-pre-stock-20260912.dump`;
* usporedba što vide obični korisnici (frizerka / Autootpad / računovođa):
  https://claude.ai/code/artifact/c4ef08c5-be72-4deb-8d06-0407872738d5 — nijedna stavka izbornika se ne
  gubi; wshp ne štiti admin stranice od upisa URL-a, Nimbus vraća 403; Autootpad (brend 6) ne može do
  podataka Studio Marcele (promjena poslovnice 422, računi/kupci/artikli 404, liste prazne);
* **site studiomarcela.hr → Nimbus** (`.env`: `LOYALTY_API_URL`, `PRICELIST_API_URL` → pos2 office 1,
  `VOUCHER_API_URL` → `/rest/api/shop/vouchers/check`; backup `.env.bak-20260913-cutover`);
* Booking `start-production.sh`: default `ERP_LOYALTY_BASE_URL` → pos2 + `-Dpricelist.api.url`;
* 14 „MARCELA HAIR / PODIZANJE EKSTENZIJA – paket” usluga koje sync prijavljuje kao nepoznate su u wshp-u
  **isključene** od 6. 9. (Nimbus ima redove po pramenu) → `deploy/sql/2026-09-13_cutover_catalog.sql`
  ih dodaje kao neaktivne; Deco 9 Tones / Never Yellow prašak = EAN-ovi već na artiklima 301/112;
* 3 stara wshp računa sa ZKI bez JIR-a (622/PRE/4 2023, 469/PJIG/4 2024, 378/DUB/4 2024) obrisani iz
  Nimbusa (nikad fiskalizirani ni u wshp-u) da ne pale upozorenje i sweeper;
* ESC/POS Print Service deep link: isti format kao wshp, potpisana stranica `/print/invoice/{id}/{sig}`
  javno vraća 200 (potpis = prvih 16 bajtova HMAC-SHA256 kao hex);
* **13. 9. 09:45 — fiskalizacija `production` uključena** za SM d.o.o., Beauty, Premium, Elegance i
  AUTOOTPAD KARAMBOL (Autootpadov `.p12` ima drugu lozinku; certifikat je izvezen iz wshp-ova
  `FISKAL_1.jks` keytoolom u `~/cutover-2026-09-13/autootpad-aes.p12`, istek 15. 12. 2030.);
* Booking deployan (blue :8080, `erp.loyalty.base.url` + `pricelist.api.url` → pos2; stari green
  ostavljen upaljen, ugasiti: `APP_PORT=8081 PID_FILE=/opt/green/booking-app.pid /opt/blue/stop-production.sh`);
* bundle na POS serveru `~/cutover-2026-09-13/`: RUN.sh (odrađeno), **RUN2.sh = nginx + PUBLIC_URL**
  (treba sudo lozinku: `ssh -t debian@silkycolorshop.click 'bash ~/cutover-2026-09-13/RUN2.sh'`),
  `silkycolorshop.click.nginx` = cijeli novi server blok (`/` → Nimbus :8081, `/wshp/app/POS` → 302 `/pos`,
  `/wshp/` ostaje Payara).

**Ostaje (sam prelazak — samo na Pezinu riječ):**

1. Postavke → Firme → `fiscal_env = production` za sve 4 firme (test okolina
   traži FINA *demo* certifikate, s produkcijskim nema smisla);
2. preusmjeriti site + Booking na pos2 (točka 2.2);
3. pisači: na svakom telefonu Pisač → "Testni ispis" (mod je već ESC/POS
   Print Service); Galleria po želji Epson ePOS na /printer (owner/admin).

## 0. Model u jednoj rečenici

Od dana 0 **Nimbus je izvor istine za kupce, loyalty kartice, popuste i poklon
bonove**; wshp blagajne u poslovnicama koje još nisu prešle i dalje izdaju
račune, a Nimbus ih **satno povlači** iz `silky` baze (`migrate_legacy
--incremental`, jednosmjerno, nikad natrag). Web (studiomarcela.hr `/loyalty`)
i Nimbus Booking od dana 0 razgovaraju s Nimbusom — isti API, isti ključ, samo
drugi bazni URL. Paralelni period traje **dane, ne tjedne**; poklon bonovi
kreću tek kad je zadnja poslovnica na Nimbusu.

Što tko vidi u paralelnom periodu:

| Podatak | wshp blagajna (stara poslovnica) | Nimbus |
|---|---|---|
| Kupci i kartice registrirani **prije** dana 0 | da | da |
| Kupci registrirani na webu / u Nimbusu **nakon** dana 0 | **ne** | da |
| Kupci koje stara blagajna doda nakon dana 0 | da | da (do 1 h kasnije) |
| Popust iskorišten na staroj blagajni | da | da (do 1 h; Nimbus ga označi *iskorišten*) |
| Popust iskorišten u Nimbusu | **ne** (može se iskoristiti dvaput) | da |
| Računi stare blagajne | da | da (do 1 h; izvještaji Nimbusa su potpuni) |
| Zaliha | svaka strana svoju | prenosi se jednom, na dan prelaska poslovnice |

Zato: kratak period, i osoblje stare poslovnice kod sumnje provjeri kupca u
Nimbus webu (telefon).

## 1. Tjedan prije

1. **Deploy nove verzije Nimbusa na prod** (`debian@silkycolorshop.click`,
   `/home/debian/nimbus-pos`): binarke `nimbus-pos` + `migrate_legacy`,
   `static/`, restart. Prod je na migraciji 20; 21–26 (avatar, poklon bonovi,
   kartice, `customers.user_uuid` + `legacy_map` + `legacy_sync_runs`, način
   ispisa) primijene se same pri startu — sve su aditivne, ne diraju postojeće
   podatke. Ručno nakon toga: `docs/sql_partner_companies_2026-08.sql`
   (partnerski saloni Sigečica/Jaruščica) i uvoz bazena kartica (točka 1.7).
2. **`.env` na produ** — dodati:
   ```
   API_KEYS=<ključ koji wshp već prihvaća>          # PRICELIST_API_KEY sa sitea / erp.loyalty.api.key iz Bookinga
   LOYALTY_BRAND_ID=1
   LEGACY_DATABASE_URL=postgres://app:app@localhost/silky
   ```
   Isti ključ kao u wshp-u znači da site i Booking mijenjaju **samo URL**
   (site istim ključem i dalje zove wshp cjenik-API). Po želji dodati i novi
   ključ (`openssl rand -base64 32`), odvojen zarezom.
3. **Provjera API-ja izvana** (bez ključa mora vratiti 401):
   ```sh
   curl -s https://pos2.silkycolorshop.click/rest/api/loyalty/health
   curl -s -H "X-API-Key: $KEY" https://pos2.silkycolorshop.click/rest/api/loyalty/health
   curl -s -H "X-API-Key: $KEY" https://pos2.silkycolorshop.click/rest/api/loyalty/discounts/card/<poznata kartica>
   ```
   Odgovor mora imati isti oblik kao wshp (`customerId`, `customerName`,
   `loyaltyCardUID`, `userUuid`, `discounts[]`…).
4. **Suhi prolaz sinkronizacije** (ništa ne piše):
   ```sh
   cd /home/debian/nimbus-pos && ./migrate_legacy --incremental --dry-run
   ```
   Pogledati sažetak:
   * `legacy products with no Nimbus match` → te artikle/usluge dodati u
     Nimbus katalog (isti naziv ili EAN) ili svjesno ignorirati (stavke
     računa ostaju kao tekst, zaliha za njih se ne prenosi);
   * `warnings` → konflikti kartica/uuid-a (rijetko; riješiti ručno u
     Kupcima), poslovnice/firme bez para;
   * `customers created` → provjeriti da su to stvarno novi kupci, ne
     duplikati postojećih (imenjaci se sparuju pozicijski).
   Prvi pravi prolaz (`bootstrap`) povezuje ~27 500 migriranih računa po
   broju; kasniji prolazi gledaju samo nove račune (kursor).
5. **Registri** (Postavke → Registri): za svaku poslovnicu **novi naplatni
   uređaj** (npr. `5`, računi `1/PRE/5`); stari "Blagajna 4" ostaje samo za
   povijest i deaktivira se na dan prelaska. Nimbus i wshp **nikad** ne smiju
   dijeliti oznaku uređaja — sync to javi kao `collision` i taj račun preskoči.
6. **Fiskalizacija po firmi**: u Nimbusu na produ nijedna firma još nema
   certifikat (`fiscal_env=disabled`). Isti FINA certifikati koje koristi wshp
   su na istom serveru: `/opt/mgms/<Firma>/fiskal/FISKAL_n.p12` (lozinka je
   ona iz wshp-a, `Invoice.java`). Za svaku od 4 firme: Postavke → Firme →
   certifikat (.p12 + lozinka; Nimbus provjeri i upiše datum isteka) →
   `fiscal_env=test` → probni račun dobije JIR → `production`. Bez toga Nimbus
   izdaje račune bez JIR-a (retry queue ih šalje kad se certifikat doda —
   zakonski rok 2 dana).
7. **Poklon bonovi**: uvoz tiskanih kartica u registar (Postavke → Poklon bonovi
   → Uvezi kartice, `/opt/mgms/UIDs/uid.csv`) ako još nije napravljen na
   produ; `PUBLIC_URL=https://pos2.silkycolorshop.click`.
8. **Pisači — bez novog hardvera.** Svaka poslovnica može zadržati telefon
   s aplikacijom „ESC/POS Print Service” i uparenim Bluetooth pisačem, točno
   kao na starom POS-u: Postavke → Pisač → *Bluetooth — Android + ESC/POS
   Print Service (kao stari POS)*, „Testni ispis” otvara aplikaciju. Uvjet:
   `PUBLIC_URL=https://pos2.silkycolorshop.click` u `.env` (aplikacija sama
   dohvaća račun s te adrese). Ladica se tim putem ne otvara; nove pisače
   (Epson ePOS / Star CloudPRNT) uvoditi poslije, poslovnicu po poslovnicu.
9. **Satni sync** — na produ radi kao cron korisnika `debian` (nema sudo):
   `17 * * * * cd /home/debian/nimbus-pos && ./migrate_legacy --incremental >> legacy-sync.log`
   (`crontab -l`, log u `/home/debian/nimbus-pos/legacy-sync.log`). Systemd
   varijanta je u `deploy/` ako netko s rootom želi timer umjesto crona.

## 2. Dan 0 (ujutro, prije otvaranja)

1. Pravi sync — Nimbus dobiva sve što se u wshp-u dogodilo od migracije
   (kupci, `user_uuid`, popusti, računi):
   ```sh
   ./migrate_legacy --incremental
   ```
   Sažetak bez `collision` i bez neočekivanih `warnings`.
2. **Preusmjeriti potrošače API-ja** — od ovog trenutka Nimbus je izvor istine
   za kupce/kartice/popuste:
   * **site** (`pezo@studiomarcela.hr`, `/opt/studiomarcelahr/rs/.env`):
     `LOYALTY_API_URL=https://pos2.silkycolorshop.click/rest/api/loyalty`,
     restart (`studiomarcela-rs/deploy/deploy-prod.sh` ili samo restart
     servisa). `PRICELIST_API_KEY` ostaje.
   * **Booking** (`pezo@46.225.184.161`, `start-production.sh`):
     `-Derp.loyalty.base.url=https://pos2.silkycolorshop.click` (bez
     `/wshp`), `erp.loyalty.api.key` nepromijenjen, restart. Napomena:
     `LoyaltyResource` ima *hard-coded fallback* na wshp ako property nije
     postavljen — mora biti eksplicitno postavljen.
3. **Provjera**: `https://studiomarcela.hr/loyalty?cardId=<poznata kartica>`
   prikazuje kupca; u Bookingu "Kupci → loyalty lookup" radi; registracija
   nove kartice iz bazena preko sitea → kupac se pojavi u Nimbusu (Kupci) s
   trajnim 10 % popustom.
4. **Satni sync** već radi (cron, točka 1.9) — samo provjeriti
   `tail -3 /home/debian/nimbus-pos/legacy-sync.log`.
5. **Prve poslovnice prelaze** — za svaku, neposredno prije prve prodaje u
   Nimbusu:
   ```sh
   ./migrate_legacy --incremental --office PRE --stock --dry-run   # pogledati "stock rows / changed"
   ./migrate_legacy --incremental --office PRE --stock
   ```
   (`--office` = oznaka poslovnog prostora iz wshp-a: `PJIG`, `Ilica`, `PRE`,
   `DUB`, `DUBR`, `WSHP`). Zatim u Nimbusu: novi registar aktivan, stari
   deaktiviran; osoblje prestaje izdavati iz wshp-a u toj poslovnici. Zaliha
   se prenosi kao knjiženje "Prijenos zalihe iz starog sustava (wshp)" i
   vidljiva je u Knjizi zaliha; usluge se preskaču.

### 2a. Varijanta: sve poslovnice preko noći

Kad pisači ne traže novi hardver (točka 1.8), paralelni period može biti
nula: navečer zadnji wshp računi → ujutro prije otvaranja:

```sh
./migrate_legacy --incremental                       # sve od zadnjeg prolaza
for o in PJIG Ilica PRE DUB DUBR; do ./migrate_legacy --incremental --office $o --stock; done
```

zatim registri (novi uređaj po poslovnici, stari deaktiviran), preusmjeriti
site + Booking (točka 2.2), i sve blagajne rade u Nimbusu. Timer nije nužan;
jedan ručni `--incremental` prolaz sutradan hvata eventualne zaostale wshp
račune (npr. netko je ipak izdao iz starog). Rizik je manji nego kod
postupnog prelaska (nema dvostrukog stanja kupaca/popusta), cijena je da
sve poslovnice isti dan uče novu kasu — ostaviti jednu osobu na telefonu.

## 3. Paralelni period (dani)

* **Jedan pisac po poslovnici**: ili wshp ili Nimbus, nikad oba.
* Satni sync radi sam; provjera jednom dnevno:
  ```sh
  grep -E "collision|warnings|✔" /home/debian/nimbus-pos/legacy-sync.log | tail -5
  psql -U app -h localhost -d nimbus_pos -c "SELECT id, started_at, ok, invoice_cursor, stats->>'invoices_created' AS inv, stats->>'customers_created' AS cust, stats->>'warnings' AS warn FROM legacy_sync_runs ORDER BY id DESC LIMIT 5"
  ```
  `collision` > 0 znači da netko u Nimbusu izdaje na starom uređaju → popraviti
  registre (točka 1.5); račun iz wshp-a se povuče u sljedećem prolazu kad se
  broj oslobodi — ako ne, ručno.
* Katalog/cijene se u ovom periodu i dalje održavaju **u oba sustava** (sync ih
  ne dira); nakon zadnje poslovnice samo u Nimbusu.
* Sync se smije pokrenuti i ručno bilo kad (idempotentan; `--dry-run` za pregled).

## 4. Zadnja poslovnica

1. `./migrate_legacy --incremental --office <zadnja> --stock` + registri kao gore.
2. `crontab -e` → maknuti red s `migrate_legacy` (ili ga ostaviti još tjedan
   dana — bezopasan je), zatim još jedan ručni `./migrate_legacy --incremental`
   (posljednji računi).
3. wshp: POS više ne izdaje račune (webshop na silkycolorshop.click ostaje dok
   se ne preseli; `silky` baza ostaje kao arhiva). `legacy_map` ostaje u
   Nimbusu — povijest računa i kupaca zna svoj wshp id.
4. **Poklon bonovi kreću** (svi saloni na Nimbusu → svaki bon prihvatljiv
   svugdje).

## 5. Povratak (ako mora)

Site i Booking vratiti na wshp URL-ove (`https://silkycolorshop.click/wshp/rest/api/loyalty`
odnosno `https://silkycolorshop.click/wshp`) i restartati — to je sve što je
promijenjeno. Kupci registrirani u Nimbusu nakon dana 0 ne postoje u wshp-u:
`SELECT name, loyalty_card_uid, email, phone FROM customers WHERE created_at > '<dan 0>' AND id NOT IN (SELECT nimbus_id FROM legacy_map WHERE kind='customer')`
i unijeti ih ručno ako se povratak oduži. Nimbus podatke ne treba dirati.

## 6. Referenca

```
migrate_legacy --incremental [--dry-run] [--office CODE]... [--stock] [--legacy URL] [--target URL]
```
* `.env` na produ danas ima samo `DATABASE_URL`, `BIND_ADDR`, `JWT_SECRET` —
  dodati `PUBLIC_URL`, `API_KEYS`, `LOYALTY_BRAND_ID`, `LEGACY_DATABASE_URL`,
  a za e-mail računa `SMTP_*` (isti relay kao `/opt/mgms/email.properties`).
* povezuje: firme (OIB), poslovnice (oznaka prostora), operatere (username),
  kupce (kartica → e-mail → telefon → ime + datum upisa → imenjaci pozicijski),
  artikle (naziv → jedinstveni EAN), račune (bootstrap: firma + godina + broj);
* puni praznine, nikad ne prepisuje; popust iskorišten u wshp-u → *iskorišten*;
* `--office` sužava račune i zalihu; kursor računa napreduje samo bez `--office`;
* `--stock` samo uz `--office`, jednom po poslovnici;
* svaki prolaz zapisuje red u `legacy_sync_runs` (`stats` JSON, kursor).

API (`src/handlers/api.rs`): `GET /rest/api/loyalty/health`,
`GET …/discounts/card/{uid}`, `GET …/discounts/customer/{id}`,
`GET …/customers/uuid/{uuid}`, `POST …/customers/lookup-sync`,
`POST …/customers` — zaglavlje `X-API-Key` ili `?apiKey=`.

**Provjera 13. 9. 2026. 18:10 (nedjelja, nakon prelaska):** u oba sustava 0 računa danas; wshp max id
117188 = kursor satnog synca (sync i dalje radi, no-op). Brojači: svaka SM poslovnica prodaje na
**Blagajni 5**, prvi Nimbus račun u ponedjeljak = `1/<prostor>/5` (uređaj 4 ostaje u arhivi: PJIG 1946,
Ilica 1170, PRE 1038, DUB 2036, DUBR 844) — namjerno, novi naplatni uređaj smije krenuti od 1; dopisati
uređaj 5 u interni akt. Prijava: JWT kolačić traje 13 h (nema „zapamti me“) → svako jutro prijava;
lozinku imaju samo 3 admina + Irena, Iva, Sanja, Dražen (iste lozinke kao u wshp-u), blagajnice se biraju
kroz „Tko prodaje?“. Payara se NE gasi cijela — služi i otkup-svih-vozila.eu; wshp se gasi micanjem
`wshp.war` iz autodeploya + `/wshp/` lokacije u nginxu (Pezo). Nesinkronizirano: narudžbe 17-2026-1 i
18-2026-1 (wshp NARUDZBA, Ilica) — inkrementalni sync nosi samo račune. Booking green (:8081) je bio
još upaljen → oba su poslala 10:00 podsjetnike; green ugašen 18:10.

**13. 9. 2026. 18:45 — prijave po salonu + trajne sesije (deployano TEST + PROD):** sesija traje 10 godina
(provjera po zahtjevu: račun i operater aktivni, `users.session_epoch` nepromijenjen — promjena lozinke
odjavljuje sve uređaje tog računa, deaktivacija odmah). Sedam salonskih računa (`galleria`, `ilica`,
`precko`, `rixos`, `sheraton`, `sigecica`, `jaruscica`; uloga Blagajnik, matična poslovnica, bez OIB-a;
`deploy/sql/2026-09-13_salon_logins.sql`, lozinke kod Peze u `~/nimbus-salon-logins-2026-09-13.txt`).
Blagajnik s matičnom poslovnicom = **zaključana sesija**: promjena poslovnice 403, izbor operatera (i
admina) daje samo blagajnička prava, admin stranice 403 → račun s tableta salona A uvijek je salona A.
Prijava: https://silkycolorshop.click/login → „Tko prodaje?“ → prodaja. Admini i dalje koriste svoje
e-mail račune za postavke i promjenu poslovnice.
Dopuna 19:05: „Tko prodaje?“ nikad ne ide **prema gore** — nudi samo uloge jednake ili niže od
prijavljenog računa (`login_role` u sesiji), pa salonska prijava vidi samo blagajnice; Marko/Jadranka/
Marcela dostupni su isključivo vlastitom prijavom (deployano TEST + PROD, provjereno na produkciji).
Dopuna 20:00: **klizno produženje kolačića** (`auth::refresh_cookie`, middleware) — svaki zahtjev s
valjanim kolačićem kojemu je ostalo manje od pola trajanja dobiva novi 10-godišnji kolačić, pa se
stari 13-satni kolačići sami pretvaraju u trajne sesije bez ponovne prijave (osim ako su već istekli
ili opozvani — tada /login). Deployano TEST + PROD, provjereno na testu s ručno potpisanim kolačićima.
Dopuna 20:40 (TEST + PROD): **Pisač** — svatko prijavljen na uređaju (i salonska prijava) smije mijenjati
postavke svog pisača (širina 58 mm = 32 znaka za stari Bluetooth pisač, 80 mm = 48); tuđe blagajne i
dalje samo admin/vlasnik. **Za knjigovođu** (Izvještaji): mjesečni `Promet po poslovnici (CSV)` — gotovina /
kartica / transakcijski / poklon bon, osnovice i PDV po stopama, broj računa/storna/B2B — i
`Napojnice po djelatniku (CSV)` (gotovina / kartica po operateru s OIB-om, podloga za JOPPD); na
stranici i tablica napojnica po djelatnicima. Napojnice se prijavljuju CIS-u zasebnom porukom `NapojnicaZahtjev` (metoda `napojnica`) NAKON JIR-a računa,
u roku 2 dana od datuma računa — unose se na blagajni prije izdavanja ILI naknadno s računa („Dodaj napojnicu“).
Na terminal se upisuje račun + napojnica (linija „Za naplatu karticom“ na računu); naknadna napojnica ide kao
zasebna transakcija na terminalu uz „Potvrdu o napojnici“. Napojnica nikad nije u IznosUkupno/PDV-u/ZKI-ju. (13.9.2026)
Dopuna 20:55 (TEST + PROD): **Mjesečni izvještaj (PDF)** na Izvještaji → Za knjigovođu — sve tvrtke branda
u jednom PDF-u (po tvrtki: promet po poslovnici i načinu plaćanja, PDV po stopama ili napomena „nije u
sustavu PDV-a“, napojnice po djelatniku s OIB-om) ili **PDF po tvrtki (ZIP)**. Tvrtka ulazi ako ima aktivnu
poslovnicu ili račune u mjesecu (Professional/Sigečica i Ruža Stil/Jaruščica dobiju stranicu i bez računa).
Dopuna 21:15 (TEST + PROD, `deploy/sql/2026-09-13_back_to_blagajna_4.sql`): **povratak na Blagajnu 4 s nastavkom
numeracije** (Pezo: „leave at register 4 and continue sequence“). Nijedan račun nije bio izdan na Blagajni 5, pa su
Blagajne 4 ponovno aktivne (postavke pisača prenesene s Blagajne 5, Galleria 58 mm), Blagajne 5 deaktivirane
(„nekorištena“), brojači 2026 = zadnji wshp broj: PJIG 1946, Ilica 1170, PRE 1038, DUB 2036, DUBR 844 → prvi
Nimbus račun je 1947/PJIG/4 itd. Interni akt ostaje nepromijenjen (isti naplatni uređaj 4). Sesija se sama
prebacuje na aktivnu blagajnu poslovnice (ekstraktor sesije), pa već prijavljeni tableti ne trebaju novu prijavu —
provjereno na testu: kolačić s Blagajnom 5 → račun 2037/DUB/4.
