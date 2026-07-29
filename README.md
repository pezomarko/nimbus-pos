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

- **POS (Kasa)** — product grid with live search/barcode, server-rendered cart
  (state travels in the form — no server sessions), manual % / € discounts,
  loyalty discounts, cash/card/transfer payment, printable 72 mm receipt with
  fiscal QR code.
- **Cash register (Blagajna)** — drawer state (float + movements + cash sales
  since last payout), opening float / cash in / cash out / daily payout,
  movement log; per-payment-type daily totals.
- **Invoices** — archive with date/office filters, detail with ZKI/JIR, one-click
  re-fiscalization, storno (reversal invoice, restocks goods automatically).
- **Reports** — by day, month, office, payment method, employee for any period.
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
- **Operator switching** — the device stays logged in; cashiers switch with
  a single tap on their name, so each receipt carries the right operator
  and OIB. Any active user of the brand is available.
- **Administration** — brands, companies (OIB, VAT status, fiscal env,
  certificate upload), offices (premises code), registers (device code),
  users (5 roles: admin / owner / manager / cashier / accountant).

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

For production put nginx/caddy with TLS in front (the PWA service worker
requires HTTPS) and run the binary as a systemd service:

```ini
[Service]
WorkingDirectory=/opt/nimbus-pos
ExecStart=/opt/nimbus-pos/nimbus-pos
EnvironmentFile=/opt/nimbus-pos/.env
Restart=always
```

The only runtime dependencies are the binary, the `static/` + `migrations/`
directories, and libpq-free access to PostgreSQL (SQLx speaks the wire
protocol directly).

## Tests

```sh
cargo test   # ZKI known-answer, XML-DSig verification, VAT split, formats, QR
```

## Migrating data from the legacy system

Legacy (wshp-web) → Nimbus mapping, if you want to carry data over:

| Legacy | Nimbus |
|---|---|
| `company` | `companies` (set `fiscal_env`, upload cert) |
| `office` (`invoicesignature`) | `offices.premises_code` + one `registers` row per device |
| `product` / `office_product` | `products` / `office_products` (stock is numeric now) |
| `customer` (role ≤ 3, has password) | `users` (issue new passwords — legacy stored plaintext) |
| `customer` (buyers/loyalty) | `customers` |
| `customerdiscount` | `customer_discounts` (BIRTHDAY rows are obsolete — computed now) |
| `invoice`/`invoiceitem` (RACUN) | `invoices`/`invoice_items` |
| `invoice` (NARUDZBA) | `orders`/`order_items` |

Not carried over by design: webshop, contracts, warehouse documents,
declarations, scanning, document generation — out of scope per the rewrite.
