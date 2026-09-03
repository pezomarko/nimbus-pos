# Nimbus POS

Lightweight, multi-company point of sale with Croatian fiscalization.
Rust (Axum) + HTMX + PostgreSQL. Stateless (JWT), installable as a PWA,
sized to serve thousands of clients from a single small server.

## Stack

| Layer | Choice | Why |
|---|---|---|
| HTTP | Axum on tokio | fastest mature Rust framework, ~15 MB RSS |
| DB | PostgreSQL via SQLx (pool of 16) | no ORM overhead, async |
| Templates | Askama (compile-time) + HTMX 2 | zero runtime template cost, no JS build step |
| Auth | JWT in HttpOnly cookie, Argon2id hashes | stateless — restarts and horizontal scaling are free |
| Money | `rust_decimal` end to end | no float money |
| Fiscal crypto | openssl (RSA-SHA1 ZKI, XML-DSig) | FINA PKCS#12 certificates |

## Modules

- **POS (Kasa)** — product grid in **groups** (`product_groups`, the chips
  above the grid; seeded by name heuristics, curated under Proizvodi → Grupe
  za kasu), live search/barcode, camera QR scan of loyalty cards,
  server-rendered cart with a sticky total/payment footer (bottom sheet on
  phones), `?customer=ID` preselect, server-rendered cart
  (state travels in the form — no server sessions), manual % / € discounts,
  loyalty discounts, cash/card/transfer payment, printable 72 mm receipt with
  fiscal QR code.
- **Cash register (Blagajna)** — expected drawer cash and its composition,
  today by payment method, uplata / isplata / predaja utrška, **day close**
  with counted cash (`register_closings`, differences kept), monthly dnevnik
  per office by payment method (rows open that day's invoices).
- **Invoices** — archive with search (number, customer, amount, JIR), date
  presets, payment/status/employee/customer filters, totals, paging and CSV;
  detail with fiscal status + ZKI/JIR, one-click re-fiscalization, storno
  (reversal invoice, restocks goods automatically), post-sale customer
  attach (R1 buyer block on reprints/PDF), native share of the PDF.
- **Reports** — KPIs with deltas vs. the previous period, services vs.
  products split, tips, per employee (usluge / proizvodi / prosjek), top
  services and products, by hour / day / month / office / payment / company;
  office filter.
- **Customers & loyalty** — GDPR consent timestamp, loyalty cards (unique UID),
  permanent 10% base discount on enrollment, birthday discount (±7 days,
  once per year, computed — no pre-generated rows), one-time and permanent
  percentage discounts, purchase history.
- **Products & pricing** — categories, per-product VAT rate, per-office
  assortment with stock and desired stock. Prices live in pricelists;
  the product's base price is the fallback for anything not on the
  office's list.
- **Pricelists** — the pricing workbench: any number of offices share one
  list (change once, applies everywhere), inline per-product editing with
  search, bulk ±% adjustment, copy-from-list, fill-from-base, rename.
- **Ordering** — office restocking orders (draft → ordered → approved →
  delivered), auto-fill from below-desired-stock. External supplier orders
  produce a **primka** (goods receipt with net purchase costs; the latest cost
  updates the product's nabavna cijena). Internal orders draw from another
  office/warehouse: the source is decremented, the destination incremented,
  and the movement is documented as a **međuskladišnica** (same company) or an
  **otpremnica + automatic B2B invoice** (different company — fiscalized as
  an eRačun, never through CIS).
- **Warehouse & documents** — offices can be flagged as warehouses (sources
  for internal restocking, hidden from POS). Every goods movement produces a
  numbered document (PRI/OTP/MSK/INV-n/yyyy, atomic per company/kind/year)
  printable as **HTML, PDF A4 (server-side, bundled Liberation fonts) and
  80 mm thermal** (including CloudPRNT). Inventura (stock count) books
  differences and archives the count; **knjiga popisa robe** (retail goods
  ledger per Zakon o trgovini) is generated from documents + sales.
- **Brands** — several legal entities operate as one business: products,
  pricelists, employees and customers are shared at brand level, while
  invoices are always issued by the office's own company (OIB, fiscal cert).
  Pricelist printouts are stamped with a chosen company's legal data.
  Admin can merge brands (true-duplicate products are consolidated with all
  references re-pointed; effective prices provably unchanged).
- **Poklon bonovi (gift vouchers)** — višenamjenski vrijednosni kuponi
  (čl. 7.c ZPDV): every company of the brand issues the vouchers sold at its
  own registers, every salon of the brand accepts any of them. Selling is
  not a sale (no invoice, no VAT, no CIS — the customer gets a non-fiscal
  *Potvrda o kupnji* and the voucher with a bearer code, QR + Code128,
  thermal / PDF / e-mail); redeeming is the salon's normal fiscal receipt
  with the voucher as payment (NacinPlac `O`, partial use + cash/card
  remainder, storno restores the balance). Same-company redemption is
  internal; cross-company redemption is settled monthly per (issuer,
  redeemer) pair under **Bonovi → Namire**: draft → lock (numbered
  `NAM-n/yyyy`, issuer's commission invoice sent as eRačun) → prijeboj →
  paid to the cent (dashboard alarms otherwise). Expiry (12 + 6 months,
  reactivation +3) and the income booking run in a daily sweeper. Reports:
  monthly per-issuer CSV, open vouchers on a date, drawer/report rows net of
  vouchers. **Loyalty cards are an entity** (`loyalty_cards`: every printed
  UID, imported in Postavke from the QR batch) and a voucher can be loaded
  onto a card whether or not it is registered to a person yet (several per
  card; one sale may draw from several) — the till accepts a voucher code
  or the card UID, and **Bonovi → Promet** lists every
  cross-company redemption with card/customer and the per-pair open /
  locked / paid balances. Plan, bookkeeping and contract:
  `docs/poklon-bon-plan.md`, `../knowledge-base/poklon-bon/`.
- **Operator switching** — the device stays logged in; cashiers switch with
  a single tap on their name, so each receipt carries the right operator
  and OIB. Any active user of the brand is available.
- **Printer page** (`/printer`, 🖨️ Pisač in the nav) — everything for the
  register this device is logged into: prefilled settings (mode, IP/MAC,
  width, charset, cut, drawer), **Testni ispis** (slip with Croatian chars,
  width ruler, bold/double, QR, cut — sent over the exact path receipts
  use), **Otvori ladicu**, **Provjeri vezu** (TCP probe, network mode) and
  the Star CloudPRNT status (online/offline from the printer's polls, server
  URL to type into the printer, job queue). Anyone can test; manager+ edits;
  owners/admins reach any register via `?register=` from Postavke →
  Blagajne. Modes: browser / network (server → host:9100) / Epson ePOS
  (browser → printer on the salon LAN) / Star CloudPRNT (printer polls us) /
  WebUSB / RawBT (Android Bluetooth). Delivery code: `handlers/print.rs`,
  `escpos_service` — Android + LoopedLabs *ESC/POS Print Service*, the legacy
  wshp way: the button opens `print://escpos.org/escpos/bt/print?…&src='<PUBLIC_URL>/print/invoice/{id}/{sig}'`,
  the app fetches that signed, session-free HTML page and prints it on its
  paired Bluetooth printer (also `/print/register/…`, `/print/test/…`). Needs
  `PUBLIC_URL` reachable from the phone. Every office can keep its phone +
  printer on cutover day.
  bytes: `escpos.rs`.
- **Administration** — brands, companies (OIB, VAT status, fiscal env,
  certificate upload), offices (premises code), registers (device code —
  printer config lives on the Printer page), users (5 roles: admin / owner
  / manager / cashier / accountant).

- **Website price list API** (`GET /rest/api/office/pricelist/{office_id}`,
  `X-API-Key`) — the legacy `OfficePricelistResource` shape (productId,
  productUuid = booking service uuid, productName, listPrice, priority,
  productCategoryId/Name = POS group) for products flagged *prikaži na web
  cjeniku* (`products.web_visible`).
- **Loyalty API** (`/rest/api/loyalty/…`, `src/handlers/api.rs`) — the
  contract the legacy wshp app exposed, on Nimbus: discounts by card /
  customer id, customer by `userUuid`, `lookup-sync` (uuid → e-mail → phone,
  writes back non-empty fields, mints a `user_uuid`), card registration.
  Auth `X-API-Key` (or `?apiKey=`) against `API_KEYS`; no session. Consumers:
  studiomarcela.hr `/loyalty` (`LOYALTY_API_URL`) and Nimbus Booking
  (`erp.loyalty.base.url`) — they switch by changing the base URL.

## Fiscalization (Fiskalizacija, CIS f73)

- ZKI computed locally (MD5 of RSA-SHA1 signature per spec) **inside the sale
  transaction** — the receipt is legal even when CIS is down.
- Signed `RacunZahtjev` (enveloped XML-DSig, exclusive C14N, RSA-SHA1) sent to
  CIS; JIR stored on success.
- A background sweeper retries unfiscalized invoices every 2 minutes with
  `NakDost=true` (late delivery), as the 48h rule requires.
- Test (`cistest.apis-it.hr`) and production endpoints switchable per company.
- Receipt QR: `https://porezna.gov.hr/rn?jir=…&datv=…&izn=<cents>` (falls back
  to `zki=` while the JIR is pending).
- **Napojnice (tips)**: entered at checkout, reported through the f73
  `Napojnica` element, printed on the receipt and shown separately from the
  drawer totals (a tip is never part of the invoice total or the ZKI).
- **B2B invoices** (`is_b2b`, e.g. inter-company deliveries) skip CIS —
  they are fiscalized through the eRačun channel instead.
- Certificate expiry is parsed at upload; admin + dashboard warn 30 days
  ahead. The dashboard also flags invoices stuck without a JIR (> 6 h),
  rejected eRačuni and drawer cash above the blagajnički maksimum.
- Checkout carries a one-time idempotency token — a double tap or a retry
  after a timeout returns the already-created invoice instead of a duplicate.
- Accountant exports: **I-RA CSV** (per-rate VAT recap, JIR/ZKI) and
  **naplata B2B CSV** (paid-invoice report for eIzvještavanje, due the 20th
  for the previous month) under Izvještaji.

Deliberate fixes vs. the legacy system: ZKI amount uses the spec's 2-decimal
format (legacy leaked Java `Double.toString`), invoice numbers come from an
atomic per-register-per-year counter (legacy `count(*)+1` races), device and
premises codes are data (legacy hardcoded `"4"`/`"ODV1"`), certificates and
passwords live per company in the DB (legacy shared one hardcoded password),
and failed fiscalization is queued instead of silently dropped.

### Certificate setup

Upload the FINA PKCS#12 (.p12/.pfx) per company on the **Postavke** page. If you
only have the legacy JKS keystore, convert it yourself first:

```sh
keytool -importkeystore -srckeystore FISKAL_X.jks -deststoretype PKCS12 \
        -destkeystore fiskal.p12
```

If CIS TLS fails with an unknown-CA error, point `FISCAL_CA_PEM` at a PEM
bundle with the FINA CA chain.

Set the company's fiscal environment to `test` first, make a sale, and confirm
a JIR arrives before switching to `production`.

## eRačun — Fiskalizacija 2.0 (ePoslovanje.hr)

Plain invoices and storno, as UBL 2.1 per CIUS-2025
(`Invoice` 380 / `CreditNote` 381 with a reference to the original).
The intermediary validates, signs, fiscalizes and delivers the document.

- Every line carries the product's **KPD 2025 šifra** (mandatory from
  1.1.2026) — set it per product under Proizvodi; lines without one omit the
  element. Units map to UN/ECE unit codes (kom→H87, kg→KGM…).
- **B2B invoices are sent automatically** on issue (per-company toggle), and a
  background sweeper refreshes delivery statuses every 15 minutes.
- **Ulazni eRačuni**: the eRačuni page pulls received documents from each
  company's ePoslovanje account into a local inbox (obligation to receive
  applies to everyone since 1.1.2026). If the incoming endpoint path differs
  from `GET /api/v2/document/incoming`, adjust `einvoice::fetch_incoming`
  against doc.eposlovanje.hr.
- Mark B2B invoices paid on the invoice page — the date feeds the monthly
  naplata CSV (eIzvještavanje).

Setup:
1. Register at https://test.eposlovanje.hr/client/register (test) or
   https://eracun.eposlovanje.hr/client/register (production) and copy the
   API key into `.env` → `EPOSLOVANJE_API_KEY`. `EPOSLOVANJE_ENV` picks the
   server (`test`/`production`).
2. Multiple legal entities with separate ePoslovanje accounts: put each
   company's key into `companies.eposlovanje_api_key` (overrides the .env
   default per company).
3. On an invoice's detail page the **eRačun** panel sends the document:
   customers with an OIB go as standard B2B eRačun; customers with only an
   e-mail go with `sendAsEmail` (B2C download link). Status (Poslan /
   Isporučen / Odbijen / Plaćen…) refreshes from the intermediary on demand.

Generated documents validate against the official UBL 2.1 XSD; regenerate
samples for external validation with
`EINVOICE_DUMP_DIR=/tmp cargo test dump_ubl`.

## Running

```sh
# 1. PostgreSQL database
createdb nimbus_pos

# 2. Configure
cp .env.example .env    # set DATABASE_URL and a strong JWT_SECRET

# 3. Build & run (migrations apply automatically on start)
cargo run --release
```

First start creates `admin` / `admin` and a starter company/office/register —
**change the password immediately** (Postavke → Korisnici).

## Deployment

The app is a single binary plus the `static/` directory (`migrations/` and the
KPD dataset are compiled in; SQLx speaks the Postgres wire protocol directly,
so no libpq). Put nginx with TLS in front — the PWA service worker requires
HTTPS.

### Build for Debian servers

Rolling-release glibc is newer than the servers', so always build in Docker
(bookworm's glibc 2.36 runs on Debian 12 and 13):

```sh
docker run --rm -v "$PWD":/src \
  -v nimbus-cargo-cache:/usr/local/cargo/registry \
  -w /src -e CARGO_TARGET_DIR=/src/target-deploy \
  rust:1-bookworm cargo build --release --bin nimbus-pos --bin migrate_legacy
```

The cargo cache volume makes incremental rebuilds take ~2 min.

### Servers

| | production (parallel with legacy) | test |
|---|---|---|
| URL | https://pos2.silkycolorshop.click | https://pos.test.nimbus-development.hr |
| SSH | `debian@silkycolorshop.click` | `root@silky.testapp.nimbus-development.hr` (pezo key not accepted) |
| Dir | `/home/debian/nimbus-pos` | `/opt/nimbus-pos` |
| Bind | 127.0.0.1:8081 (Payara owns 8080) | 127.0.0.1:8084 |
| DB | `nimbus_pos`, owner `app`, PG 15 | `nimbus_pos`, role `nimbus`, PG 17 |
| DNS | Route 53 (A + AAAA) | Hetzner Cloud API, token in `~/nimbus-dns-token` |

**Redeploy** — `deploy/deploy.sh test` or `deploy/deploy.sh prod` (rsync of the
two binaries + `static/`, then a service restart; migrations apply on start).
Manually, either server (substitute SSH host and dir):

```sh
rsync -az target-deploy/release/nimbus-pos target-deploy/release/migrate_legacy \
      debian@silkycolorshop.click:nimbus-pos/
rsync -az --delete static debian@silkycolorshop.click:nimbus-pos/
ssh debian@silkycolorshop.click sudo systemctl restart nimbus-pos
```

On the production box the `debian` user has passwordless sudo for
`systemctl start/stop/restart nimbus-pos` only; everything else needs root.
Helper scripts live in the deploy dir: `start.sh` / `stop.sh` (pre-systemd
fallbacks) and `reset-remigrate.sh` (see below).

### First-time server setup

1. `createdb`-equivalent as the postgres superuser: database `nimbus_pos`
   owned by the app role.
2. Deploy dir with the two binaries, `static/`, and a `.env` (chmod 600):
   `DATABASE_URL`, `BIND_ADDR=127.0.0.1:<port>`,
   `JWT_SECRET=$(openssl rand -hex 32)`, `PUBLIC_URL=https://<host>` (QR
   verification links on vouchers), `API_KEYS=<key>` once the website /
   Booking are pointed at this instance (see `docs/cutover-runbook.md`). Leave `EPOSLOVANJE_API_KEY` and
   `SMTP_*` unset until go-live — with them unset, eRačun and invoice email
   are inert, and fiscalization is additionally off while companies have
   `fiscal_env='disabled'` / no certificate.
3. systemd unit (`nimbus-pos.service`: `User=`, `WorkingDirectory=` and
   `ExecStart=` pointing at the deploy dir, `Restart=on-failure`), enable +
   start.
4. nginx vhost proxying to the bind port (`proxy_set_header Host $host;` +
   `X-Forwarded-For`/`-Proto`, `client_max_body_size 20m`), then
   `certbot --nginx -d <domain> --redirect -n` — DNS must resolve first;
   renewal rides the existing certbot timer.

On the production box all of this is captured as a re-runnable script:
`/home/debian/nimbus-pos/root-install.sh` (systemd unit + sudoers rule +
nginx vhost + certbot).

## Tests

```sh
cargo test   # ZKI known-answer, XML-DSig verification, VAT split, formats, QR
```

## Migrating data from the legacy system

`migrate_legacy` (in `src/bin/`) has two modes.

**Full migration** — imports a complete wshp-web (`silky`) database into an
**empty, freshly-migrated** `nimbus_pos` (applies the schema migrations
itself, one transaction, refuses to run if the target already contains
invoices):

```sh
./migrate_legacy --legacy postgres://…/silky --target postgres://…/nimbus_pos \
                 [--hrk-rate 7.5345]
```

What it does:

| Legacy | Nimbus |
|---|---|
| `company` | `companies` — always `fiscal_env='disabled'`, no cert (re-arm per company at go-live) |
| `office` | `offices.premises_code` + one `registers` row per fiscal device seen in invoice numbers (`652/PRE/4` → device 4; dash-format legacy docs land on a per-office "Arhiva" register, device 99) |
| `customer` (staff role + password) | `users` — plaintext legacy passwords are Argon2-hashed, logins keep working |
| `customer` (everyone) | `customers` (staff can also be buyers); `user_uuid` copied |
| `customerdiscount` | `customer_discounts` (BIRTHDAY rows dropped — computed now) |
| `product` / `office_product` | `products` / `office_products`; per-office prices become overrides only where they differ from base |
| `invoice`/`invoiceitem` (RACUN) | `invoices`/`invoice_items` — pre-2023 HRK amounts converted to EUR at `--hrk-rate`; ZKI/JIR copied verbatim |
| `invoice` (NARUDZBA) | `orders`/`order_items` |

Skipped by design: PONUDA/OTPREMNICA documents, webshop, contracts,
categories, recipes/calculations. Every created row is remembered in
`legacy_map` (legacy id → Nimbus id), which the incremental mode builds on.

**Incremental sync** — against a *live* Nimbus database, for the cutover
window in which legacy tills still write for offices that haven't moved:

```sh
./migrate_legacy --incremental [--dry-run] [--office PRE]… [--stock]
# LEGACY_DATABASE_URL / DATABASE_URL from .env, or --legacy / --target
```

It never deletes and never overwrites a value Nimbus already has:

* links legacy rows to existing Nimbus rows (companies by OIB, offices by
  premises code, users by username, customers by card → e-mail → phone →
  name + entry date, products by barcode → name, invoices by company + year +
  number) and stores the links in `legacy_map` — so every run is idempotent;
* upserts customers (fills blanks: card, `user_uuid`, e-mail, phone, birthday,
  address) and loyalty discounts (a discount used at a legacy till becomes
  `used` here; a Nimbus-used one never reverts);
* appends legacy invoices issued since the last run (cursor = legacy invoice
  id, stored in `legacy_sync_runs`); `--office` narrows to those offices;
* `--stock --office X` copies that office's legacy stock in as adjustment
  movements — run once at the office's go-live, before its first Nimbus sale;
* never touches the catalog or prices; legacy products with no Nimbus match
  are listed at the end (add them by hand first).

`--dry-run` does all of it inside a transaction and rolls back, printing the
same summary. Each committed run leaves a row in `legacy_sync_runs`
(counts as JSON, warnings count, cursor). Systemd units for the hourly run are
in `deploy/`. The step-by-step procedure is in **`docs/cutover-runbook.md`**.

### Parallel rollout (office-by-office cutover)

Both schemas are table-disjoint, so legacy and Nimbus coexist in one Postgres
cluster (separate databases) — that is exactly the production setup: Payara
(legacy) and nimbus-pos run side by side on the same box.

**Testing phase.** Fiscalization, eRačun and email stay disabled (see
first-time setup). Iterate freely and reset at will —
`reset-remigrate.sh` on the server stops the app, drops the `public`
schema, re-runs `migrate_legacy` from live `silky`, and restarts. Takes
seconds. **Never run it again once the catalog has been curated or any
office is live** — it destroys everything created in Nimbus; from then on
the incremental sync is the only way to bring legacy data across.

**Go-live per office.** Fiscal numbering is per *naplatni uređaj* and a new
device legally starts a fresh sequence at 1. So instead of continuing the
legacy sequences, give the office a **new register** with the next free
`device_code` (Postavke → Registri; legacy used 1–4, so e.g. device 5 →
invoices `1/PRE/5`) and deactivate the legacy-device register. Then, per
company: upload the FINA .p12, set `fiscal_env` to `test`, confirm a JIR
arrives, switch to `production` — and stop issuing from the legacy app in
that office. The old and new app can fiscalize in parallel during a short
transition (different devices, no number collisions — the sync warns if the
same device code is used on both sides); the hourly sync keeps Nimbus'
customers, discounts and reports complete while both write.
