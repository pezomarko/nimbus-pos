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
| Auth | JWT in HttpOnly cookie (10-year, per-request active/epoch check, sliding refresh in `auth::refresh_cookie` when under half the lifetime remains), Argon2id hashes | no server sessions; a password change signs every device of that account out |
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
  per office by payment method (rows open that day's invoices). Automatic-mode
  drawers never carry cash over (polog + today's cash only); a day nobody
  closed by hand is closed at 00:05 Zagreb by `register::auto_close_sweeper`
  with counted = expected (note "Automatski zaključeno…", dnevnik shows *auto*;
  also runs at start-up to catch up; days before 14.9.2026 are never touched).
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
  percentage discounts, purchase history. Unused discount rows can be edited
  (percent) or deleted on the customer page — a favoured customer gets 20 %
  by changing the Loyalty row, not by adding a second one (percentages add
  up). Discount management is Admin/Owner/Manager only; salon tablets sign in
  as cashiers, so it happens from an admin login (22.9.2026).
- **Products & pricing** — categories, per-product VAT rate, per-office
  assortment with stock and desired stock. Prices live in pricelists;
  the product's base price is the fallback for anything not on the
  office's list.
- **Pricelists** — the pricing workbench: any number of offices share one
  list (change once, applies everywhere), inline per-product editing with
  search, bulk ±% adjustment, copy-from-list, fill-from-base, rename.
  **Layered lists (21.9.2026, migration 0038):** an office has a base list
  and optionally an *extra* list on top (`offices.extra_price_list_id`);
  the offer is the union, and on overlap the extra list's price wins. Every
  price lookup goes through the `office_price_items` view. Live setup:
  all seven salons share list 1 „Cjenik Studio Marcela (svi saloni)” (= the
  website prices), Rixos + Sheraton add „Dubrovnik – MODERNI i hotelski
  dodaci” (the MODERNI tier + PAKET USLUGA 1, Eslabondexx rows, fade 18,
  Rixos retail overrides). The KLASIČNI twins were retired (inactive) —
  the plain base rows are the classic tier. Data script:
  `deploy/sql/2026-09-21_single_pricelist.sql` (+ rollback); analysis in
  `knowledge-base/cjenik-dubrovnik/`.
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
- **Invoice PDF A4** (`/invoices/{id}/pdf`, also the e-mail attachment) follows the
  wshp faktura: company logo top-left (`static/logos/<OIB>.png`, optional —
  no file = text header), „Račun broj …" + issuer block right, ZTD čl. 21 small
  print between rules, meta (izdavanje / plaćanje / izdao / isporuka /
  dospijeće +30 d for transfers) left and Kupac right, items table with
  `Cijena / Vrijednost / Popust / Iznos` (suffixed „bez PDV" for VAT-liable
  companies: POS gross lines are shown net), totals „Ukupno bez PDV-a / PDV /
  Ukupno" (or the čl. 90 note for non-VAT firms). Transfer invoices always get
  the **HUB3 PDF417 code pinned to the page bottom** with the „Molimo da ukupni
  iznos uplatite na IBAN … Model HR00 · Poziv na broj" line; the full HUB3A
  slip replaces it when `companies.pdf_payment_slip` is on. Long item lists
  paginate (running header „— nastavak, stranica n", totals kept on one page).
  „Datum isporuke" = `invoices.delivery_date` (set in the checkout dialog for
  transfer payments, editable later on the invoice page; NULL = issue date; also
  `cac:Delivery/ActualDeliveryDate` in the eRačun), „Datum dospijeća" = issue +
  `einvoice::TRANSFER_TERM_DAYS` (30, same as the eRačun DueDate).
  Cart lines take a typed quantity (tap the number, op `set_qty`) besides ±.
  Legacy wshp fakture whose lines are net (total ≈ Σ × 1,25) are detected by
  a > 10 % gap and labelled accordingly. Visual samples:
  `cargo test --bin nimbus-pos invoice_layout_tests` → `target/invoice-sample-*.pdf`
  (`ROWS=n` probes pagination).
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
  card; one sale may draw from several). **Till flow (14.9.2026):** the
  *Poklon bon* tile sits first in the Kasa grid (and the toolbar button) →
  amount chips → scan a loyalty card (new pool card or registered — auto-picked
  on an exact scan; skipping it = bearer voucher) → Gotovina/Kartica; recipient,
  message, e-mail live under "Više". Paying: the cart's customer search
  recognises unregistered cards carrying a bon, a customer with balance gets a
  one-tap **Plati bonom** above cash/card, and the **Bon** button next to
  "Ostalo" accepts a scanned voucher code or card at any time. A card scanned
  into the cart (registered or not) **auto-deducts** its bon: the cart shows
  "Poklon bon −X" and a bold "Za platiti", a checkbox opts out, a fully covered
  sale gets one "Izdaj račun · plaćeno bonom" button, otherwise Gotovina/Kartica
  carry the bon legs. The checkout preview always ends with a bold charge box
  (receipt − bon + tip) so the terminal amount is never computed by hand. **Bonovi →
  Promet** lists every
  cross-company redemption with card/customer and the per-pair open /
  locked / paid balances. Plan, bookkeeping and contract:
  `docs/poklon-bon-plan.md`, `../knowledge-base/poklon-bon/`.
- **Predujmovi (deposits / avansi, 13.10.2026, migration 0046)** — money
  taken before a service (100 € at an extensions consultation). An advance
  is VAT-able when received (Zakon o PDV-u čl. 30), so it is the opposite
  of a poklon bon: the till issues a normal fiscal **račun za predujam**
  (kasa button/tile „Predujam": amount, purpose, note; customer REQUIRED —
  the cart's customer, or a new one typed as name + phone, phone-matched
  against existing customers) and stores a `deposits` row (open). On the
  day of the service, selecting/scanning that customer shows the open
  deposit as a checked toggle (like the bon) and checkout writes the
  service lines in full plus a negative line „Predujam po rač. N od D"
  (`invoice_items.deposit_id`) — the receipt shows full price, deduction
  and remainder; ZKI/CIS total is the remainder; a remainder of 0 is
  issued with NacinPlac O. Only the issuing company's registers deduct it
  (other companies' tills show a note). A deposit larger than the service
  splits: the used part closes, the rest becomes a new open row
  (`parent_id`). Storno rules (`deposits::on_storno_in_tx`): storno of the
  service receipt reopens the deposit; storno of the deposit receipt =
  refund, refused while the deposit is used. Never „use" a deposit by
  storno or by shrinking the quantity. `/predujmovi` lists open deposits
  (stale ones flagged after 180 days) with **Zadrži** (no-show: the deposit
  receipt stands as revenue, row → forfeited; reopen for managers) and a
  link to the receipt for **Vrati** (= storno). Customer page: Predujam
  stat tile + Predujmovi table. Reports keep both deposit legs out of
  usluge/proizvodi and show „predujmovi: primljeno · odbijeno" under
  Usluge. Deposit receipts carry no discount, bon or partner.
  **Booking integration:** `GET /rest/api/loyalty/deposits?userUuid=&phone=`
  (API key) returns the customer's open deposits for the booking appointment
  popup, and `GET /pos/kupac?uuid=&phone=&name=` (till session) finds or
  creates the customer and redirects to `/pos?customer=ID` — the popup's
  „Naplati na kasi" link, so loyalty, bonovi and the predujam apply on their own.
  **Framed in the booking app (23.10.2026):** booking's `kasa.html` embeds the
  till in an iframe (tabs Kasa = `/pos`, Stanje blagajne = `/register`; the
  popup link is `kasa.html?go=/pos/kupac?…`), so the salon tablets never
  switch apps. When framed the shell drops its sidebar + tab bar: client-side
  `window.self !== window.top` → `html.embedded` (base.html; the service
  worker re-fetches navigations without `Sec-Fetch-Dest`, so this is the one
  that always works) plus server-side `Session.embedded` (`Sec-Fetch-Dest:
  iframe` or `?embed=1`) for the first load. The POS must be **same-site**
  with the booking app, its cookie is `SameSite=Lax`: test = pos.test ↔
  booking.test; prod = **kasa.nimbus-development.hr** (DNS A → 128.140.10.139
  created 23.10.2026; nginx `server_name` + certificate expand done 25.10.2026 on the POS box
  via `deploy/kasa-hostname.sh`, run with sudo by Pezo). That hostname is a
  separate browser origin: the frame needs one salon login of its own.
- **Operator switching** — the device stays logged in; cashiers switch with
  a single tap on their name, so each receipt carries the right operator
  and OIB. Any active user of the brand is available.
- **Printer page** (`/printer`, 🖨️ Pisač in the nav) — everything for the
  register this device is logged into: prefilled settings (mode, IP/MAC,
  width, charset, cut, drawer), **Testni ispis** (slip with Croatian chars,
  width ruler, bold/double, QR, cut — sent over the exact path receipts
  use), **Otvori ladicu**, **Provjeri vezu** (TCP probe, network mode) and
  the Star CloudPRNT status (online/offline from the printer's polls, server
  URL to type into the printer, job queue). Anyone signed in on the device
  can test and edit its settings (58 mm = 32 columns, 80 mm = 48; the total
  line drops to double-height when double-width would not fit);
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

- **Web shop (studiomarcela.hr/shop)** — products flagged *prodaj u web shopu*
  (`products.shop_visible`, one-line benefit `shop_blurb`, order by `sort_key`)
  are sold online with **live stock per salon**: sellable = `office_products.stock −
  reserved`. A paid pickup order arrives through the shop API as a `web_orders`
  row and reserves the units at the pickup office (also when the office has none —
  then `transfer_needed`). **The fiscal receipt is issued automatically at
  payment** (`web_orders::issue_invoice`, called from the API's `create_order`):
  card payment, lines as frozen on the order, issued by the brand's online seller
  on its web register (`brands.webshop_register_id` — its own business premises
  for internet sales, e.g. `N/WSHP/1`) by the system operator
  `brands.webshop_user_id` ("Web shop", cannot log in, no OIB → fiscalization
  reports the company OIB as OibOper), ZKI before commit, CIS at once (sweeper
  retries), PDF e-mailed to the buyer, R1 business (sent by the site as
  `company`) put on the receipt as the customer. Failures land in
  `web_orders.invoice_error` and show on Web narudžbe as „nije izdan” with an
  „Izdaj račun” retry (a repeat API POST retries too). The salon hands over on
  **Web narudžbe** ("Preuzeto" books the `sale` stock movement against that
  receipt at the pickup office; "Otkaži" releases the reservation and issues the
  storno from the web register — the web office's own stock is never moved; the
  refund is done in Stripe; a storno straight from the receipt page is refused
  while the order is open). The dashboard flags open web orders of the office. Web **gift
  vouchers** are issued by the API (channel `web`, issuer =
  `brands.voucher_online_issuer_company_id`, active at once, holder = the buyer
  found or created by e-mail/phone, PDF with QR e-mailed) and listed per holder
  for the site's *Moj profil*. **Holder choice (11.9.2026):** people often have
  several customer rows (legacy imports, phone/e-mail spellings), so every key
  (userUuid, e-mail, phone) is tried and the row carrying the buyer's **loyalty
  card** wins, then a loyalty member, then the first match; the voucher also gets
  that card as `card_uid`. At the till (`vouchers::lookup`, cart hint, profile
  API) vouchers are found for the whole **person** = every active row with the
  same name and the same e-mail or national phone number (`vouchers::person_ids`;
  "+385 98 804 023" = "098804023"), so scanning the loyalty card, scanning the
  voucher QR, or picking any of the person's rows by name all reach the same
  vouchers — a different person sharing the phone does not. The pay dialog also
  accepts the loyalty QR URL (`…/loyalty/<UID>`) server-side. Verified on test
  11.9.2026: web vouchers PB-1/PB-2 redeemed on receipt 1161/Ilica/4. Seed for an environment:
  `deploy/sql/webshop_images.sql` FIRST (packshots for till rows that had no photo —
  Hydro Herb Shampoo, Conditioning Bath, Lak čvrsti, Paket Sprej i Maska 02, Restructing
  Lotion [AI-illustrative], and a proper Trilogy/Bi-Phase image; generated by
  `studio-marcela-silky/knjiga-proizvoda/make_shop_packshots.py --sql`), then
  `deploy/sql/webshop_seed.sql` (flags Njega/Styling products with a photo, never
  Zaštitno ulje; blurbs + order per Silky line, online issuer = STUDIO MARCELA d.o.o.),
  then `deploy/sql/webshop_assortment.sql` (every shop product gets an `office_products`
  row in every salon, stock 0 where missing — Sigečica/Jaruščica had none, so the till
  could not sell retail there; the legacy "Webshop" office 2 becomes `is_warehouse`).
  The catalog API also returns `sku` (12.9.2026) — the site maps rows to product-page
  content by SKU, else by exact name — and `warehouse` (units at warehouse offices,
  never a pickup point but sellable via transfer; `stock` holds salons only).
- **Shop API** (`/rest/api/shop/…`, `src/handlers/shop_api.rs`, `X-API-Key`):
  `GET catalog` (offices + products with price, group, image version, stock per
  office), `GET products/{id}/image?size=thumb|large`, `POST orders`
  (idempotent on `orderRef`; 409 when not sellable), `POST orders/{ref}/cancel`,
  `POST vouchers` (idempotent on `token` UUID), `GET vouchers?phone=&email=&userUuid=&cardUid=`
  (holder's usable vouchers, plus the ones on a scanned card — bare UID or `…/loyalty/<UID>` —
  each row `cardUid`/`onScannedCard`, response `card:{uid,known,registered}`), `GET vouchers/check/{code}` (legacy wshp
  `voucher/{code}` JSON shape for the site's `/bon/{kod}` page).
- **Website price list API** (`GET /rest/api/office/pricelist/{office_id}`,
  `X-API-Key`) — the legacy `OfficePricelistResource` shape (productId,
  productUuid = booking service uuid, productName, listPrice, priority,
  productCategoryId/Name = POS group) for products flagged *prikaži na web
  cjeniku* (`products.web_visible`).
- **Loyalty API** (`/rest/api/loyalty/…`, `src/handlers/api.rs`) — the
  contract the legacy wshp app exposed, on Nimbus: discounts by card /
  customer id, customer by `userUuid`, `lookup-sync` (uuid → e-mail → phone —
  since 13.10.2026 a uuid that matches no row falls through to e-mail/phone;
  writes back non-empty fields, mints a `user_uuid`), card registration.
  **Cards (13.10.2026):** `GET /cards/{uid}` (registry facts: known / registered /
  source / retired, no owner data) and `POST /cards/link` (a signed-in website
  customer scanned a printed card: attach it to her — found by uuid → e-mail →
  phone, or created; `replace: true` retires her current *printed* card as lost
  and moves its vouchers onto the new one; a `generated` online card is
  superseded without confirmation). Error bodies start with a code:
  `card_unknown`, `card_retired` (410), `card_taken` (409), `has_card` (409),
  `name_required`. Auth `X-API-Key` (or `?apiKey=`) against `API_KEYS`; no session. Consumers:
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
- **Napojnice (tips)**: entered at checkout or added later from the invoice
  page ("Dodaj napojnicu", one per receipt, cashier role). Reported to CIS
  with the dedicated `napojnica` method (`NapojnicaZahtjev`, spec v2.5+ §2.3)
  **after** the receipt's JIR — never inside the receipt message — and only
  within 2 calendar days of the receipt date (s009 beyond). `tip_fiscalized_at`
  / `tip_error` / `tip_attempts` track the CIS confirmation (p002); the fiscal
  sweeper retries unconfirmed tips inside the window, the dashboard flags
  retrying and expired ones. The receipt prints "Napojnica (nije u računu)"
  plus "Za naplatu karticom/gotovinom" = total + tip (the amount keyed into
  the terminal); a tip added afterwards gets its own "Potvrda o napojnici"
  slip (ESC/POS, print-service link, browser) and is charged on the terminal
  as a separate transaction. A tip is never part of the invoice total or
  the ZKI. Verified against cistest 13.9.2026 (both flows return p002).
- **B2B invoices** (`is_b2b`, e.g. inter-company deliveries) skip CIS —
  they are fiscalized through the eRačun channel instead.
- Certificate expiry is parsed at upload; admin + dashboard warn 30 days
  ahead. The dashboard also flags invoices stuck without a JIR (> 6 h),
  rejected eRačuni and drawer cash above the blagajnički maksimum.
- Checkout carries a one-time idempotency token — a double tap or a retry
  after a timeout returns the already-created invoice instead of a duplicate.
- Accountant exports under Izvještaji: **Mjesečni izvještaj PDF**
  (`/reports/mjesecni.pdf?month=`, one section per company of the brand —
  active office or receipts in the month; `&company=` limits to one) and the
  same as **ZIP with one PDF per company** (`/reports/mjesecni.zip`): promet
  per office × payment method, VAT per rate (or "nije u sustavu PDV-a"),
  napojnice per operator with OIB — rendered by `pdf::render_report`
  (multi-section A4, `zip` crate for the archive). **I-RA CSV** (per-rate VAT
  recap, JIR/ZKI), monthly **promet po poslovnici CSV** (cash / card / transfer /
  voucher split, VAT bases per rate, receipt + storno + B2B counts, one row
  per office), monthly **napojnice po djelatniku CSV** (cash / card tips per
  operator with OIB — JOPPD payout basis; tips are outside turnover and
  VAT) and **naplata B2B CSV** (paid-invoice report for eIzvještavanje, due
  the 20th for the previous month). The page also shows tips per operator.
- **Paket za knjigovođu (ZIP)** — `/reports/paket.zip?month=` (handler
  `handlers/paket.rs`): the month for the accountant in one archive, PDFs
  only (Pezo 20.10.2026: no CSVs, no invoice lists; 21.10.: no README, no
  "ostali poslodavci" šihterice — "only real ones, no bloat").
  `knjigovodstvo_YYYY-MM/` = one folder per company with `01_promet` (promet
  po poslovnici i načinu plaćanja, promet po vrsti = services / products /
  deposits / voucher-paid part / vouchers sold / web shop / tips per office,
  PDV po stopama), `02_napojnice` (every operator tipped on that company's
  receipts, incl. lent workers, with OIB and the booking employer — JOPPD 74
  basis), `03_poklon-bonovi[-i-webshop]` (issuer summary: sold = liability,
  redeemed = income, liability at month end; the month's voucher ledger as
  issuer or redeemer; on the brand's online company
  `brands.voucher_online_issuer_company_id` also the Stripe web shop list),
  `04_sihterice` (only the company's own contract holders, employer matched
  by OIB). Files with nothing to show are skipped, companies with no activity
  get no folder; workers whose booking employer is not a POS company are not
  in the package at all. **Šihterice** come from the booking
  app: set `BOOKING_URL` (e.g. `https://nimbus-development.hr/resources`)
  and a full-scope `BOOKING_API_KEY` in `.env`; `sihterica.rs` pulls
  `/statistics/work-hours` and aggregates it exactly like booking's own
  "Šihterice (PDF)" export (row per worker, page per legal employer, employer
  matched to the POS company by OIB; landscape via `pdf::render_report_landscape`).
  Without the two variables (or when booking is unreachable) the package is
  built without šihterice and the reason is logged. The monthly PDF (also the single export)
  gained the "Promet po vrsti" table.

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

**Salon logins.** Each salon tablet signs in with its own account (Postavke →
Korisnici: role *Blagajnik*, home office = the salon, no OIB). A cashier with a
home office gets an **office-locked** session: it can never switch office, and
whoever is picked under "Tko prodaje?" — even an admin — sells with cashier
rights only, so a receipt rung on salon A's tablet is always salon A's. The
account itself has no OIB, so an operator must be chosen before the first
receipt. "Tko prodaje?" never goes **up**: it offers only roles at or below
the account that logged in (`Role::switchable_roles`), so from a salon login
only cashiers are selectable and an admin is reachable solely through the
admin's own login. Sessions do not expire; changing the account's password signs all its
devices out (`users.session_epoch`), deactivating it does so instantly.
`deploy/sql/2026-09-13_salon_logins.sql` created the seven SM accounts.

**Inventura (13.9.2026)** — `/inventory/count` is the picture-based stock count for salon staff
(cashier role is enough): thumbs with tap-to-zoom, group chips, search, −/+ stepper, draft kept in
localStorage per office, review dialog (book / counted / difference, optional "empty = 0"), then one
`stock_docs` Inventura + a `stock_movements` row (`inventory`, note "Inventura INV-n/yyyy", user =
operator) per difference. `deploy/sql/2026-09-13_inventory_reset.sql` (applied prod+test) turned
PAKET PRAMENOVI / DJEČJE ŠIŠANJE - ŽENSKO into services, zeroed every salon retail stock with
ledger rows, pushed the whole warehouse (office 2) assortment + base-price pricelist rows to all
seven salons; `2026-09-13_product_group_order.sql` puts retail groups before colours on the till; `2026-09-13_professional_products.sql` marks everything the printed magazine does not price (colour tubes, hidrogen, blajh, every 1000 ml size — `2026-09-13_professional_1000ml.sql`) as `purpose = salon` — countable, never sellable.

**Brzi unos (27.9.2026)** — keyboard/scanner count mode on the same page (button *Brzi unos*, on by
default on mouse/keyboard devices, remembered in localStorage `nimbus_inv_quick`): one code field
(shade `7.13` / `713` / SKU / barcode / name fragment + Enter → article; ambiguous → arrow-key picker)
and one big quantity field (number + Enter → stored, the next article in list order becomes current
and keeps focus, so a shelf is `12 Enter 3 Enter …`; empty Enter skips, ↑/↓ move, Esc returns to the
code field, Ctrl+Enter opens the review whose *Zaključi inventuru* button is focused). A code typed in
the qty field jumps (letters, `7.13`, `7.` for whole shades, 8+ digit scans); bare integers are always
quantities. Panel shows the shade as display type, book/entered qty, previous/next neighbours and the
last entries as chips (click = revisit). Rows carry `data-code` (Silky Color shade, `InvRow.code`),
`data-sku`, `data-bc`; the current article id is kept in `nimbus_inv_<office>_cur`. Built for the
central warehouse count (office 2 Webshop, 178 articles, admin → *Promijeni poslovnicu* → Webshop). On phones the
tabs, search, chips and progress pill fold away while counting, the code field opens the numeric keypad (Abc/123
switch), and the header/panel carry `min-width: 0` — `.inv` is a flex column, so without it the sticky header grew
to the panel's min-content width and the page scrolled sideways (S23, 27.9.2026). A **+kutija** button adds one supplier carton (`products.box_qty`, migration 0040; 36 tubes, 60 developers, 24 bleach, 12 care, 8 fast toners — *Kutija (kom)* in the product form) to the quantity **field** without booking, so `15 → 51 → 87` then Enter; disabled (`+?`) when the box size is unknown. The
quantity field takes sums (`36+36+5`; a leading `+5` adds to what is already counted). **Warehouse order (27.9.2026):** for `is_warehouse` offices the list is flat in `products.sort_key` order (no group-first ordering) and the count list of office 2 was reconciled with *SILKY OFFICIAL PO FORM 2026*: `sort_key` = line on the PO form, `sku` = PO item code for all 354 lines (old Dressing `TDR*` + marketing material created, 40 unorderable articles deactivated in office 2 only — backups `backup_20260927_products` / `backup_20260927_office_products` in the prod DB). Pezo 27.9.: the Dressing line (old `TDR*` and new `TDRN*`, plus its two colour charts) is never bought (poor grey coverage) → deactivated in office 2 too, list = 249 rows. A new PO form = new SKU rows + sort keys, nothing else. On touch screens a tap on a list row or its ± only makes it current — focus never jumps into
the panel. **Skener / Učenje (28.9.2026, migration 0041 `product_codes`)** — a Bluetooth scanner paired
with the phone types like a keyboard, so the panel has three modes (`nimbus_inv_quick_mode`): *Unos* (the flow
above), *Skener* and *Učenje*. In the scan modes nothing on the panel holds focus (the phone keyboard stays down)
and a document-level burst detector turns keys <160 ms apart + Enter into a scan (slower keys are a person
typing on a physical keyboard and go to the on-screen numpad). Codes ride on the rows: `data-bc` = the product
barcode, `data-ux` = learned piece codes, `data-bx` = learned carton codes (`InvRow.units` / `boxes`).
*Skener*: a carton code adds `products.box_qty` to the counted quantity (`36 → 72 → 108`, one scan per box,
any order); a piece code opens the article with a numpad (digits, `+kutija`, `+` = add to what is counted, OK
or simply the next scan books it). Every scan is a chip under the panel (`nimbus_inv_<office>_scans`, kept
across reloads) — its ✕ or *Poništi zadnje* reverts exactly that entry; an unknown code flashes red with a
*Nauči kod* shortcut. *Učenje*: a known code shows what it is (carton +N → article / piece, *Odveži* forgets a
learned code — the product's own barcode is edited in Proizvodi); a new code asks for the article (type the
shade/SKU in the code field or scan a piece from the box), then *Kutija* / *Komad* stores it via
`POST /inventory/code` (`/inventory/code/unlink` removes; re-teaching a code moves it — last teach wins). A
carton link on a product without `box_qty` asks for the carton size and stores it. Learned piece codes also
resolve at the till, in Zalihe and in price-list search (`product_codes.kind = 'unit'`), carton codes only
in the count. Verified with the CDP driver `scan-test.mjs` (session scratchpad): 28 checks incl. reload + undo.
**Static assets are versioned**: `templates/base.html` links `app.css?v=N` etc. and `static/sw.js` lists the
same URLs — bump `N` and `CACHE` together whenever CSS/JS changes, then rebuild (base.html is compiled in).

### Reklamacije / servis (1.10.2026)

`/reklamacije` (nav „Reklamacije”, migration 0042 `service_tickets`, `src/handlers/service.rs`):
a salon takes in a device a customer bought in ANY salon of the brand (Valera dryer /
straightener), numbered per receiving company (`REK-n/yyyy`, `document_counters` kind
`reklamacija`). Saving prints „Potvrda o primitku reklamacije” — one thermal job with two
slips (kupac + salon, signature lines) — and offers a PDF A4. „Kupcu je odmah izdan novi
uređaj” closes the ticket at once; otherwise it stays open until an outcome is entered
(list flags tickets open ≥ 15 days = ZZP answer deadline). No stock movement is booked.

## Deployment

The app is a single binary plus the `static/` directory (`migrations/` and the
KPD dataset are compiled in; SQLx speaks the Postgres wire protocol directly,
so no libpq). Put nginx with TLS in front — the PWA service worker requires
HTTPS.

### ePOS printer certificate + browser print log (21.9.2026, server-issued 23.10.2026)

Epson ePOS printing is browser → printer over `https://<printer-ip>`; the
factory certificate is self-signed and Chrome / Samsung Internet keep the
"proceed" exception for **7 days per browser profile** (installed PWA,
Chrome tab and Samsung Internet each count separately). That was the
"printer stops every few days" — see the Pisač page, card *Certifikat pisača*:

- **Server-issued since 23.10.2026** (`src/printer_cert.rs`, migration
  0048): the private CA lives in `PRINTER_CERT_DIR` (default
  `printer-cert/` next to the binary: `ca.key`, `ca.pem`, `ca.crt`,
  `password.txt`; the key was copied there once from
  `~/studio-marcela-printer-ca/`, a missing key makes the server create a
  new CA and log a warning). Whenever the Pisač page opens in ePOS mode the
  server compares the set of `registers.printer_addr` hosts of all ePOS
  registers with the latest `printer_certs` row and, if it differs, issues
  `printers-v<N>.pfx` (10 y, SAN = every host, SHA1/3DES PKCS#12 for the
  Epson firmware) via the `openssl` CLI and records the version + IP list.
  Served to signed-in users at `/printer/cert/ca.crt` and
  `/printer/cert/printers-v<N>.pfx` (`printers.pfx` = current). The old
  hand-run `deploy/printer-cert/make_printer_cert.sh` is superseded.
- Install once per tablet (Settings → Security → Install from storage → CA
  certificate → `ca.crt`) and once per printer (Web Config → SSL/TLS →
  Certificate Import, PKCS#12 → Server Certificate = CA-signed → Reboot
  Network). A printer whose IP changes needs the new version imported
  again — give the printers static IPs.
- Pisač card **„Što napraviti u ovom salonu”**: a 4-step checklist per
  register — stable IP (hops seen in `print_log.printer` over 60 d),
  certificate on the printer (mark button stores `printer_cert_version`
  + who/when; the page says whether that version covers the current IP),
  CA on the tablet (`tablet_ca_at/by`), and what the browser reports (no
  `tls` refusal in 10 d). Company admins also get **„Svi ePOS pisači”**, the
  same verdict for every salon, to plan a visit from home. Marks are
  manual (`POST /printer/cert/mark`, undo button) — the server cannot see
  what certificate a LAN printer serves.
- `print_log` (migration 0037): `static/js/print.js` reports every ePOS
  attempt and certificate probe to `POST /printer/log` (stage `tls` =
  refused fast, `unreachable` = slow failure, `timeout`, `printer` = ePOS
  error code, `server`), with browser label ("Chrome (aplikacija)") and
  timing. Pisač page shows the last 15 rows; failures also hit the journal
  (`journalctl -u nimbus-pos | grep "ePOS failed"`). Kasa page probes the
  printer at most every 30 min per browser and shows a sticky banner with
  an "open printer and accept" link when the probe fails.

### Print queue — remote slips pulled by the salon tablet (22.9.2026)

The Epson TM-T20IV has no Server Direct Print (that exists only on the TM-i /
TM-DT / TM-T88VI series — checked in the SDP manual and the T20IV tech ref), so
the server can never push to a salon printer. Instead `print_queue` (migration
0039) holds a job per office and the signed-in tablet pulls it
(`static/js/print.js` → `nimbusQueuePoll`: every 60 s, on `visibilitychange`,
`pageshow`, `focus` and right after every boosted navigation — so an order
placed at night prints when the tablet wakes in the morning):

- `GET /printer/queue` → open jobs for my office. `epos` registers claim
  (`POST …/{id}/claim`, 2-minute lock = one tablet prints), fetch
  `…/{id}/escpos`, print from the browser and `POST …/{id}/ack {ok, stage,
  error}`. `network`/`cloudprnt` registers are delivered by the server inside
  the poll. Everything else (`escpos_service`, `browser`, a job past 5 failed
  attempts or older than 48 h) lands in the sticky `#wo-banner` on every page:
  *Otvori narudžbu* / *Ispiši listić* (deep link, or the slip page with
  `?print=1`) / *Gotovo* (`POST …/{id}/done {how: manual|dismissed}`).
- Jobs: `web_order` = **Rezervacija web narudžbe** (queued by
  `shop_api::create_order`; `escpos::web_order_slip_bytes` + HTML twin
  `partials/web_order_slip.html`): order code double-size, customer + phone,
  lines with "NIJE NA ZALIHI OVDJE — prijenos", amount paid online, pickup rule
  (code from the confirmation OR ID card in the buyer's name) and a QR with
  `{PUBLIC_URL}/web-narudzbe?ref=SM…`. `web_order_cancel` is queued only when a
  reservation slip was already printed (`print_queue::on_order_cancelled`).
- Web narudžbe page: `?ref=` (typed code or the scanned QR URL — *📷 Skeniraj*
  reuses the loyalty scanner) searches all offices + 60 days of history and
  highlights the row; each open row shows the slip state (ispisan / čeka ispis
  na tabletu / nije uspio), the register's print buttons (`/web-narudzbe/{id}/
  escpos|print`) and a *Listić* link (`/web-narudzbe/{id}/slip`). Signed
  session-free page for the Bluetooth print app: `/print/weborder/{id}/{0|1}/{sig}`.
- Diagnose: `select id, kind, label, attempts, last_error, printed_how from
  print_queue where printed_at is null` on the server; ePOS failures also go to
  `print_log` like any receipt.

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

**Refresh TEST from PROD** — `deploy/replicate-prod-to-test.sh` (since 11.9.2026): pg_dump of
prod (read-only, creds from the prod `.env`) → drop/recreate `nimbus_pos` on test → restart
(migrations apply) → test safety (`fiscal_env='disabled'`, FINA certs and passwords NULLed,
`einvoice_auto=false`) → `sql/webshop_images.sql` + `sql/webshop_seed.sql` +
`sql/webshop_assortment.sql` + `sql/webshop_test_valera.sql` (test-only
Valera hairdryer with packshot and stock). The previous test DB is kept as
`/root/db-backups/nimbus_pos-test-<stamp>.dump` on the test box (last 5). Data flows prod → test
only; the test DB then contains real customer e-mails, so voucher/receipt e-mails triggered on
test reach real people — test with your own customer record.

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
   Booking are pointed at this instance (see `docs/cutover-runbook.md`),
   `BOOKING_URL` + `BOOKING_API_KEY` (full-scope booking API key, created on
   the booking *API ključevi* page) for the šihterice in the accountant
   package. Leave `EPOSLOVANJE_API_KEY` and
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

### Gift voucher PDF + links via the brand site (28.9.2026)

The customer's poklon bon is a **branded gift card PDF** (`pdf::render_gift_card`,
fonts `static/fonts/Brand*`): dark card with a double gold frame, amount, optional
"Za <ime>" + message, QR on a white panel with the formatted code, then "Kako
iskoristiti bon" and the small print. The e-mail (`vouchers::voucher_email_html`)
shows the same card inline (HTML) with the PDF attached; sender display name is
the brand. **`VOUCHER_PUBLIC_URL`** (env, default = `PUBLIC_URL`) is the base of every
customer-facing check link — QR on the PDF and the thermal slip, e-mail, shop API
`verifyUrl` — so it points at `https://studiomarcela.hr` (its `/bon/{kod}` page reads
this POS) instead of the POS host; the till scanner only needs the `/bon/` segment.
Visual check without a server: `cargo test --bin nimbus-pos gift_card` writes
`target/gift-card-sample.pdf`.

### Loyalty card registry and vouchers (15.9.2026)

`loyalty_cards.source`: `pool` = printed batch (imported in Postavke, registered
or not), `generated` = cards auto-generated for online/e-mail registrations in
the legacy system (migration 0036 relabelled every card the 0024 import took
from `customers.loyalty_card_uid`), `customer` = UID typed into the customer
editor / unknown card sent by the loyalty API, `manual`. A poklon bon can be
sold onto, assigned to or transferred to a `pool` or `generated` card only
(`vouchers::brand_card`, `holder_voucher_card`); any other UID is refused with a
422 the till shows as a toast. Discounts still work on every registry card.
`retired_at` / `retired_reason` (migration 0045, 13.10.2026): a card the holder
replaced from *Moj profil* (reported lost/stolen, or a `generated` card superseded
by a printed one). A retired card cannot be registered (`POST /loyalty/customers`
→ 410), linked, or carry a voucher (`brand_card` refuses it); `discounts/card/{uid}`
answers 410 `card_retired` so the website shows "kartica je poništena" instead of
the registration form. Its vouchers were moved to the replacement card.

## Cjenik 25.10.2026 — flat šišanje/fen stavke

`deploy/sql/2026-10-25_sisanje_flat_items.sql` dodaje uz postojeće stavke po duljini (koje ostaju radi kompatibilnosti) četiri fiksne: ŽENSKO ŠIŠANJE - na suho 20 €, ŽENSKO ŠIŠANJE - bez frizure 30 €, ŠIŠANJE I FEN FRIZURA - sve duljine 40 €, FEN FRIZURA - sve duljine 20 € (iste obitelji 6/14/7, cjenik 1, uredi kao stavka 322). Primijenjeno na TEST 25.10.2026 i na PROD 25.10.2026 08:25 (prod id 1219–1222, cjenici 1/3/4 + webshop NULL, uredi 1/3/4/9/10; Dubrovnik ne, jer stavka 322 nije na cjeniku 5). Rollback: `_rollback.sql` (soft delete).
