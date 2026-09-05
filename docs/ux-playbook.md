# UX playbook — findings & verification toolchain

Distilled from the 2026-07 office/operator-switching redesign and the admin
users-card fix. Apply these rules when reworking the remaining pages, and use
the toolchain below to *see* every change before shipping it.

## Design rules (learned the hard way)

1. **Scroll position is sacred.** A classic `<form method="post">` + `Redirect::to("/admin")`
   reloads the page at the top — on a long page every button press loses the
   user's place. Fixes, in order of preference:
   - htmx fragment swap: extract the card into a partial (`templates/partials/…`),
     give it a stable `id`, buttons/forms use `hx-post` + `hx-target="#card-id"`
     + `hx-swap="outerHTML"`, handler returns the re-rendered partial
     (see `users_card_html()` in `src/handlers/admin.rs`).
   - Cheap fallback: keep the redirect but anchor it to the section
     (`Redirect::to("/admin#offices-card")` + `id=` on the card div).

2. **`<dialog>.showModal()` focuses the first focusable element.** If that's the
   close button it gets an ugly focus ring ("X in a weird place"). Pattern:
   - close button positioned absolute top-right, *after* the header in DOM;
   - `<div class="dlg-body" tabindex="-1" autofocus>` so focus lands invisibly;
   - `:focus { outline:none }` + `:focus-visible { outline:… }` on the close
     button so keyboard users still see a ring.
   Reusable classes: `dialog.ctx-dlg`, `.dlg-head`, `.dlg-body`, `.dlg-close`
   in `static/css/app.css`.

3. **Choosers are modal dialogs, not inline inserts.** Inline cards push content
   down and get lost. The htmx pattern: global empty `<div id="ctx-modal">` in
   `shell.html`; trigger button `hx-get` → partial renders `<dialog>` +
   `<script>…showModal()</script>`. Dialogs close on Esc and backdrop tap
   (`dlg-dismiss` class, handler in `app.js`), and become **bottom sheets on
   phones** (`@media (max-width: 600px)` on `.ctx-dlg`).

4. **List rows must look tappable.** Invisible radios / bare labels read as
   static text. Recipe: bordered card rows (`.op-row`), ≥48–52 px min-height,
   name bold with the hint stacked *under* it (side-by-side hints crowd the
   name into a squeezed column), a `›` chevron for act-now rows, a `✓` +
   primary border for the selected row (`.op-row:has(input:checked)`).

5. **Group instead of repeating hints.** Per-row "Studio Marcela · Studio
   Marcela d.o.o." noise → group the list under small-caps headings
   (`.op-group`) and keep rows to the essential name.

6. **Progressive disclosure via CSS `:has()`.** When a step should only appear
   after a prior in-form choice, prefer `.form:has(input:checked) .step2
   { display:block }` over JS state. (The operator-switch PIN step used this
   until PINs were removed; the pattern remains the house style.)

7. **Don't duplicate context the sidebar already shows.** Toolbar buttons that
   wrap onto their own row look like filter chips. Desktop: sidebar only.
   Phone (≤768 px, sidebar context hidden): compact toolbar buttons with
   truncated labels (`.ctx-toolbar-btn`, `.trunc`).

8. **Admin tables need row-level actions.** Edit-by-typing-an-ID is unusable.
   Pattern: per-row "Uredi" button carrying `data-*` attributes that prefill
   the form via JS (`nimbusEditUser` in `app.js`), one-tap state toggles, and
   status badges that tell the user what needs attention (e.g. `⚠ istječe …`
   on an expiring fiscal cert).

9. **No `viewport-fit=cover`, no `env(safe-area-inset-bottom)` in fixed
   bottom UI.** Android browsers flip that inset between 0 and the system
   nav-bar height as their toolbar hides on scroll — Firefox does it even
   without `cover` — so any env()-based padding inflates the bottom bar with
   a blank strip mid-swipe and shifts tap targets. Chrome could pin it with
   `safe-area-max-inset-bottom`; Firefox cannot, and a JS probe that latches
   the max gets poisoned by transient values (tried, reverted). Fixed bottom
   bars use constant padding, full stop. Dialog bottom sheets may keep env()
   (insets can't change while a modal blocks scrolling).

10. **Bump the service-worker cache on every static-asset change**
   (`const CACHE = 'nimbus-vN'` in `static/sw.js`). Cache-first means stale
   CSS/JS otherwise — this *will* eat a debugging hour (it did: "the CSS rule
   is served but the page ignores it" = old SW).

11. **Feedback on success:** htmx actions that stay on the page should toast
    (`super::toast("Spremljeno.")` header + fragment). Full refresh
    (`HX-Refresh: true`) only when the entire page context changes
    (office/operator switch).

12. **People are avatars, not text rows.** Anywhere an operator is picked or
    shown (POS cart header pill, "Tko prodaje?" dialog, sidebar context, admin
    roster) use the `.avatar` circle: initials + a per-user color tone
    (`users.avatar_tone` → `.av-N`, palette in `app.css`, helpers in
    `src/avatar.rs`). The tone is *stored* and assigned least-used-first among
    the coworkers the user will be listed with (`save_user`) — deriving it
    from the id collides constantly with a 10-color palette. Pickers are
    profile-style tiles (`.op-tile`: avatar + name, ≥ 88×104 px tap target,
    whole tile is the button). On the POS the current operator is a single
    avatar pill in the cart header (`.op-current`) that opens the dialog — a
    strip of all operators was tried and dropped: it ate space and duplicated
    the dialog. Grid columns need `min-width: 0` or wide content widens the
    page instead of scrolling.

## Verification toolchain (how to *see* the UI)

Server + data: see `.claude/skills/verify/SKILL.md` (postgres service, dev DB
`nimbus_pos`, throwaway users via the argon2 `examples/genhash.rs` trick,
curl login with a cookie jar, cleanup).

**Headless Chromium screenshots** (no interactive browser needed):

```bash
S=<scratch dir>
# 1) Log in once so the profile holds the auth cookie: file:// page that
#    auto-submits the login form (cross-origin form POST is allowed, the
#    Set-Cookie persists in the profile).
cat > $S/login.html <<'EOF'
<form id="f" action="http://127.0.0.1:8080/login" method="post">
<input name="username" value="…"><input name="password" value="…">
</form><script>document.getElementById('f').submit()</script>
EOF
chromium --headless=new --no-sandbox --user-data-dir=$S/profile \
  --virtual-time-budget=5000 --window-size=1280,800 \
  --screenshot=$S/page.png file://$S/login.html   # lands on /pos, logged in

# 2) Any full page afterwards:
chromium --headless=new --no-sandbox --user-data-dir=$S/profile \
  --virtual-time-budget=4000 --window-size=1280,800 \
  --screenshot=$S/admin.png http://127.0.0.1:8080/admin

# 3) htmx fragments (dialogs): curl the fragment, wrap it in a stub page that
#    loads the real CSS/JS — the embedded <script>showModal()</script> runs.
curl -s -b cookies.txt http://127.0.0.1:8080/pos/operators > $S/frag.html
cat > $S/dlg.html <<EOF
<!doctype html><meta charset="utf-8">
<link rel="stylesheet" href="http://127.0.0.1:8080/static/css/app.css">
<script src="http://127.0.0.1:8080/static/js/htmx.min.js"></script>
<script src="http://127.0.0.1:8080/static/js/app.js"></script><body>
$(cat $S/frag.html)
EOF
chromium --headless=new … --screenshot=$S/dlg.png file://$S/dlg.html
```

Gotchas:
- **Phone layout:** `--window-size=390,844` — but headless Chromium's layout
  viewport never goes below ~500 px (`innerWidth` stays 500), so a 390-wide
  screenshot is a *crop* of a 500-px layout: things look "clipped at the
  edge" and horizontal scrollers don't overflow. For a faithful phone render
  wrap the page in a stub (`<base href="http://127.0.0.1:8080/">` + the
  curl'ed HTML) with `<style>.shell{max-width:390px}</style>`, or measure
  with `--dump-dom` and a script that prints `getBoundingClientRect()`s.
- **Stale UI in screenshots:** the PWA service worker serves cached CSS/JS —
  use a **fresh `--user-data-dir`** after changing static assets.
- Headless has no emoji font (□ boxes) — ignore, real devices render them.
- Scripted scroll states render blank: with `--virtual-time-budget`, any page
  that calls `window.scrollTo(…)` screenshots as an empty background. Verify
  sticky/overflow layouts at scroll 0 by injecting long content instead.
- To screenshot a *state* (e.g. a prefilled edit form), append a small script
  to the stub page that sets the state and calls the app helper
  (`nimbusEditUser(btn)`).

**Driving flows with curl** (assert behavior, not pixels):

```bash
curl -s -c jar -d "username=…&password=…" http://127.0.0.1:8080/login   # 303
curl -s -b jar -c jar -D - -o /dev/null -d "office_id=4" \
  http://127.0.0.1:8080/context/office | grep -i hx-refresh   # switch works?
curl -s -b jar http://127.0.0.1:8080/pos | grep -o 'ctx-label">[^<]*'   # context shown?
```

422 responses are inline-swapped only into `#switch-error`; everywhere else
`app.js` turns them into toasts (`htmx:beforeSwap` / `htmx:responseError`).

## Status / candidates for the same treatment

Done: POS context switching (operator/office dialogs), admin **Korisnici** card,
**Proizvodi** (row partial `prow-<id>` + modal editor `/products/{id}/edit`,
delete/restore via `HX-Retarget` onto the row; KPD field is a live combobox —
`hx-get /kpd/search` over the embedded KPD 2025 list, suggestion rows on
focus, `.kpd-picker`/`.kpd-results` CSS), **Narudžbe** (suppliers card
fragment + row edit, single optgroup source select, status filter),
**Cjenici** overview (assign toast, row actions, name length guard),
**Izvještaji** (preset chips, stat tiles, in-table bars, amount-ranked
breakdowns, `hx-boost="false"` on CSV downloads — boosted download links swap
CSV text into the page!), admin **Tvrtke** (card fragment
`partials/admin_companies.html`, per-row fiscal-env select with a
no-cert-no-enable server guard, row "Uredi" prefill via `nimbusEditCompany`;
`save_company` no longer touches `fiscal_env` — only the row toggle does).

Still full-page-reload forms (scroll loss beyond the anchor fallback), worth
converting card-by-card when touched: admin **Brendovi / Poslovnice /
Blagajne**; review `register`, `customers`, `inventory`, `docs`, `einbox`
pages and the `pricelist_detail` / `order_detail` action forms against rules
1, 4, 8, 11.


## 2026-09 overhaul — patterns now in place (keep using them)

- **Shell:** grouped sidebar via the `navlinks` macro in `templates/shell.html`
  (Askama macros must sit at the template top level, outside blocks); phones
  get a 5-slot tab bar + "Više" sheet; tablets 769–1100 px start collapsed
  (inline script in `base.html`, localStorage `nimbus-nav` = min|max).
  Icons are an inline SVG sprite (`partials/icons.html`): `<svg class="ic"><use href="#i-name"/></svg>` — no emoji in UI chrome.
- **Page header:** `.page-head` → `<div><h1>…</h1><div class="sub">context</div></div>` + `.actions` on the right; detail pages start with a `.back` link.
- **List pages:** `<form class="card filter-bar" hx-get=… hx-trigger="change, submit, input changed delay:350ms from:input[name='q']" hx-target="#list" hx-select="#list" hx-swap="outerHTML" hx-push-url="true">`; the swapped `#list` wrapper carries the table and `{% include "partials/pager.html" %}` (`page`, `pages`, `qs` fields; `super::invoices::urlenc`). A second `.filter-row.more` folds behind a `.filters-toggle` button on phones.
- **Tables on phones:** either hide columns (`.hide-sm`, show a substitute with `.hide-lg`) or `table.data.stack` with `data-l` cell labels and `order` classes (`.c-num`, `.c-amt`, …). Never let a page scroll horizontally.
- **Empty states:** `<div class="empty"><svg class="ic">…</svg><strong>Naslov</strong>Kratko objašnjenje.</div>` inside the table's last row.
- **POS families (5.9.2026):** `service_families` = booking-style parent services; members are the price variants (`products.family_id` + `variant_label`). The grid folds members into one `.pos-product.fam` tile (price range + count) that opens `GET /pos/family/{id}` into `#ctx-modal`; a family with one variant on offer renders as a plain tile. Retail products collapse into one virtual chip `Proizvodi` (g = -2; -1 = ungrouped services "Ostalo"); "Sve" chip only when there are no groups. Admin: Proizvodi → „Osnovne usluge” card (+ bulk bar „Dodijeli osnovnu uslugu”, edit dialog fields). Booking ids are linked by `deploy/sql/2026-09-05_booking_service_links.sql` (per environment, not a migration).
- **Theme (5.9.2026):** per-device light/dark/auto in localStorage `nimbus-theme`, applied as `<html data-theme>` by the inline head script in `base.html` before paint. Dark tokens live twice in app.css: under `@media (prefers-color-scheme: dark) { :root:not([data-theme="light"]) … }` (auto) and `:root[data-theme="dark"]` (forced) — any new dark rule must go in BOTH, with every selector of a list prefixed. Picker = `partials/theme_seg.html` (Postavke → Izgled tab, and the Operater i poslovnica menu so cashier tablets can set it).
- **Phone CSS gotcha:** the tablet band must be `@media (min-width: 720px) and (max-width: 1100px)` — a bare `max-width` rule placed after the phone rule overrides it (that was the 4.9. "half-width Kasa" bug on S23).
- **POS:** groups = `product_groups` (chips remember the last choice in localStorage `nimbus_pos_g`); tiles are compact (`.pos-product`, `.no-thumb` when no picture/icon); cart = `.cart-body` (scrolls) + `.cart-foot` (sticky); phone sheet = `.pos-cart.open` + `.cart-bar` rendered inside the cart partial so it updates with every swap; JS init runs on `htmx:load` (hx-boost never fires DOMContentLoaded again).
- **Settings:** hash tabs (`#tvrtke`, `#poslovnice`, `#blagajne`, `#korisnici`, `#bonovi`, `#brendovi`; `#users-card`-style anchors are aliased in `nimbusTabsInit`).
- **Verification:** CDP screenshot harness + Gemini review script live in the session scratchpad of 3.9.2026 (see memory `nimbus-pos-ux-overhaul-2026-09`); the flow is: local debug build → `shots.mjs` at 1366/820/390 → look → `gemini_review.py` → fix → Docker release build → rsync test → rsync prod.

Open follow-ups from the reviews (not done): split payment (cash + card on one receipt), per-line stylist attribution for commissions, "predano u banku" marker per day, service `Trajanje` column, CSV import/export of products, vouchers page tab styling, dark-mode pass over the new components.
