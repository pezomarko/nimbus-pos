use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::Html;
// axum_extra's Form deserializes repeated fields (loyalty checkboxes) into Vec.
use axum_extra::extract::Form;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::{decode_cart, encode_cart, eur, round2, CartLine, PaymentMethod};
use crate::error::{AppError, AppResult};
use crate::AppState;

/// Virtual chip ids: -1 = ungrouped services ("Ostalo"), -2 = every retail
/// product ("Proizvodi" — one chip on the till, groups stay as sub-headers).
pub const G_OTHER: i64 = -1;
pub const G_PRODUCTS: i64 = -2;

/// Effective price: the office's pricelist → base price. `$4` = group filter
/// (0 = all groups, -1 = ungrouped services, -2 = all products); a search
/// (`$2`) always spans everything. Family members come out with their family
/// so `load_grid` can fold them into one tile.
const GRID_SQL: &str = "
    SELECT p.id, p.name, p.vat_rate, p.is_service,
           COALESCE(pli.price, p.price) AS price,
           op.stock,
           extract(epoch FROM pi.updated_at)::bigint AS img_v, p.icon,
           COALESCE(g.color, 'slate') AS color, COALESCE(g.name, 'Ostalo') AS grp,
           p.family_id, COALESCE(f.name, '') AS family_name
    FROM office_products op
    JOIN products p ON p.id = op.product_id
    JOIN offices o ON o.id = op.office_id
    LEFT JOIN office_price_items pli ON pli.office_id = o.id AND pli.product_id = p.id
    LEFT JOIN product_images pi ON pi.product_id = p.id
    LEFT JOIN product_groups g ON g.id = p.group_id
    LEFT JOIN service_families f ON f.id = p.family_id
    WHERE op.office_id = $1 AND op.active AND p.active
      AND (o.price_list_id IS NULL OR pli.product_id IS NOT NULL)
      -- no stock gate: a sale must always be possible, stock may go negative
      AND p.purpose <> 'salon' -- salonski potrošni materijal se ne prodaje na kasi (D-003)
      AND ($2 = '' OR p.name ILIKE '%' || $2 || '%' OR f.name ILIKE '%' || $2 || '%' OR p.barcode = $2 OR EXISTS (SELECT 1 FROM product_codes pc WHERE pc.product_id = p.id AND pc.kind = 'unit' AND pc.code = $2) OR p.sku ILIKE $2 || '%')
      AND ($3 = '' OR ($3 = 'services') = p.is_service)
      AND ($2 <> '' OR $4::bigint = 0
           OR ($4::bigint = -1 AND p.group_id IS NULL AND p.is_service)
           OR ($4::bigint = -2 AND NOT p.is_service)
           OR p.group_id = $4::bigint)
    ORDER BY CASE WHEN $2 = '' AND $4::bigint IN (0, -2) THEN COALESCE(g.sort_key, 999) ELSE 0 END,
             CASE WHEN o.pos_sort_alpha THEN 0 ELSE op.stock END,
             COALESCE(f.sort_key, 100), COALESCE(f.name, p.name), p.sort_key, p.name
    LIMIT 400";

/// Group chips above the grid: every service group with at least one
/// sellable item in this office, split by is_service so ungrouped services
/// become "Ostalo" and all retail products fold into one "Proizvodi" chip.
const GROUPS_SQL: &str = "
    SELECT COALESCE(g.id, -1) AS id, COALESCE(g.name, 'Ostalo') AS name, COALESCE(g.color, 'slate') AS color,
           COALESCE(g.kind, 'service') AS kind, COALESCE(g.sort_key, 999) AS sort_key, p.is_service, COUNT(*) AS n
    FROM office_products op
    JOIN products p ON p.id = op.product_id
    JOIN offices o ON o.id = op.office_id
    LEFT JOIN office_price_items pli ON pli.office_id = o.id AND pli.product_id = p.id
    LEFT JOIN product_groups g ON g.id = p.group_id
    WHERE op.office_id = $1 AND op.active AND p.active
      AND (o.price_list_id IS NULL OR pli.product_id IS NOT NULL)
      AND p.purpose <> 'salon'
    GROUP BY 1, 2, 3, 4, 5, 6
    ORDER BY 5, 2";

/// Variants of one family, as offered in this office (same pricing rules as
/// the grid). Hair-length labels sort short → long; anything else by price.
const FAMILY_SQL: &str = "
    SELECT p.id, p.name, p.variant_label, COALESCE(pli.price, p.price) AS price,
           f.name AS family_name, COALESCE(g.color, 'slate') AS color
    FROM office_products op
    JOIN products p ON p.id = op.product_id
    JOIN offices o ON o.id = op.office_id
    JOIN service_families f ON f.id = p.family_id
    LEFT JOIN office_price_items pli ON pli.office_id = o.id AND pli.product_id = p.id
    LEFT JOIN product_groups g ON g.id = p.group_id
    WHERE op.office_id = $1 AND op.active AND p.active AND p.family_id = $2
      AND (o.price_list_id IS NULL OR pli.product_id IS NOT NULL)
      AND p.purpose <> 'salon'
    ORDER BY CASE WHEN position(' · ' IN p.variant_label) > 0 THEN split_part(p.variant_label, ' · ', 1) ELSE '' END,
             CASE lower(CASE WHEN position(' · ' IN p.variant_label) > 0 THEN split_part(p.variant_label, ' · ', 2) ELSE p.variant_label END)
                  WHEN 'kratka' THEN 1 WHEN 'poluduga' THEN 2 WHEN 'duga' THEN 3
                  WHEN 'extra duga' THEN 4 WHEN 'ekstenzije' THEN 5 ELSE 9 END,
             COALESCE(pli.price, p.price), p.sort_key, p.name";

pub struct GroupChip {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub kind: String,
    pub count: i64,
}

async fn load_groups(state: &AppState, office_id: i64) -> AppResult<Vec<GroupChip>> {
    let rows: Vec<(i64, String, String, String, i32, bool, i64)> =
        sqlx::query_as(GROUPS_SQL).bind(office_id).fetch_all(&state.pool).await?;
    let mut chips: Vec<GroupChip> = Vec::new();
    let mut products = 0;
    for (id, name, color, kind, _sort, is_service, count) in rows {
        if !is_service {
            products += count;
            continue;
        }
        // A group can hold a service and (misfiled) products — merge on id.
        if let Some(c) = chips.iter_mut().find(|c| c.id == id) {
            c.count += count;
        } else {
            chips.push(GroupChip { id, name, color, kind, count });
        }
    }
    // "Ostalo" (ungrouped services) goes last among services, products after it.
    if let Some(i) = chips.iter().position(|c| c.id == G_OTHER) {
        let other = chips.remove(i);
        chips.push(other);
    }
    if products > 0 {
        chips.push(GroupChip { id: G_PRODUCTS, name: "Proizvodi".into(), color: "green".into(), kind: "product".into(), count: products });
    }
    Ok(chips)
}

pub struct GridItem {
    pub id: i64,
    pub name: String,
    pub price_fmt: String,
    pub stock_fmt: String,
    pub stock_neg: bool,
    pub is_service: bool,
    /// Image cache-buster (epoch of last upload); None = no picture.
    pub img_v: Option<i64>,
    /// Icon slug (static/icons/*.svg) shown when there is no photo.
    pub icon: String,
    /// Group colour token (tile accent) and name.
    pub color: String,
    pub group: String,
    /// Non-empty on the first tile of a new group when the grid shows all
    /// groups — the template prints it as a section header.
    pub header: String,
    /// Set when the tile stands for a family with 2+ variants in this office:
    /// tapping opens the variant popup instead of adding to the cart.
    pub family_id: Option<i64>,
    pub variants: usize,
    /// Highest variant price when it differs from `price_fmt` (shown as a range).
    pub price_to: String,
}

async fn load_grid(state: &AppState, office_id: i64, q: &str, f: &str, g: i64) -> AppResult<Vec<GridItem>> {
    let f = match f {
        "services" | "products" => f,
        _ => "",
    };
    let q = q.trim();
    #[allow(clippy::type_complexity)]
    let rows: Vec<(i64, String, Decimal, bool, Decimal, Decimal, Option<i64>, String, String, String, Option<i64>, String)> =
        sqlx::query_as(GRID_SQL).bind(office_id).bind(q).bind(f).bind(g).fetch_all(&state.pool).await?;
    let show_headers = q.is_empty() && (g == 0 || g == G_PRODUCTS);
    let mut prev = String::new();
    let mut items: Vec<GridItem> = Vec::with_capacity(rows.len());
    // family id → (index in `items`, min price, max price)
    let mut fams: std::collections::HashMap<i64, (usize, Decimal, Decimal)> = std::collections::HashMap::new();
    for (id, name, _vat, is_service, price, stock, img_v, icon, color, group, family_id, family_name) in rows {
        if let Some(fid) = family_id {
            if let Some((i, lo, hi)) = fams.get_mut(&fid) {
                let t = &mut items[*i];
                t.variants += 1;
                if price < *lo {
                    *lo = price;
                    t.price_fmt = eur(price);
                }
                if price > *hi {
                    *hi = price;
                }
                t.price_to = if *hi > *lo { eur(*hi) } else { String::new() };
                continue;
            }
            fams.insert(fid, (items.len(), price, price));
        }
        let header = if show_headers && group != prev { group.clone() } else { String::new() };
        prev = group.clone();
        items.push(GridItem {
            id,
            // First member names the tile; a lone member keeps its own name (see below).
            name: if family_id.is_some() { family_name } else { name },
            price_fmt: eur(price),
            stock_fmt: if is_service { String::new() } else { stock.normalize().to_string() },
            stock_neg: !is_service && stock <= Decimal::ZERO,
            is_service,
            img_v,
            icon,
            color,
            group,
            header,
            family_id,
            variants: if family_id.is_some() { 1 } else { 0 },
            price_to: String::new(),
        });
    }
    // A family with a single variant on offer here behaves like a plain tile
    // (no popup) but keeps the family's name, which is the till-facing label.
    for t in items.iter_mut() {
        if t.variants == 1 {
            t.family_id = None;
        }
    }
    Ok(items)
}

pub struct VariantTile {
    pub id: i64,
    pub label: String,
    pub price_fmt: String,
    /// Non-empty on the first card of a tier section ("klasično" / "moderno"):
    /// a variant label of the form "tier · length" splits into section + label.
    pub section: String,
}

#[derive(Template)]
#[template(path = "partials/pos_family.html")]
struct FamilyDialog {
    name: String,
    color: String,
    variants: Vec<VariantTile>,
}

/// Variant picker for a family tile (`GET /pos/family/{id}` → `#ctx-modal`).
pub async fn family(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let rows: Vec<(i64, String, String, Decimal, String, String)> =
        sqlx::query_as(FAMILY_SQL).bind(s.office_id).bind(id).fetch_all(&state.pool).await?;
    let (name, color) = rows.first().map(|r| (r.4.clone(), r.5.clone())).ok_or(AppError::NotFound)?;
    let tiered = rows.iter().any(|r| r.2.contains(" · "));
    let mut prev_section: Option<String> = None;
    let variants = rows
        .into_iter()
        .map(|(id, pname, label, price, fname, _)| {
            // "tier · length" → section + label; plain labels sit in a "standard" section when tiers exist.
            let (tier, label) = match label.split_once(" · ") {
                Some((t, l)) => (t.trim().to_string(), l.trim().to_string()),
                None => (String::new(), label.trim().to_string()),
            };
            // Explicit label, else whatever the product name adds to the family name.
            let label = if !label.is_empty() {
                label
            } else {
                let rest = pname.trim().strip_prefix(fname.trim()).unwrap_or(pname.trim());
                let rest = rest.trim().trim_start_matches('-').trim();
                if rest.is_empty() { "standard".to_string() } else { rest.to_string() }
            };
            let section_name = if tiered && tier.is_empty() { "standard".to_string() } else { tier };
            let section = if tiered && prev_section.as_deref() != Some(section_name.as_str()) {
                section_name.clone()
            } else {
                String::new()
            };
            prev_section = Some(section_name);
            VariantTile { id, label, price_fmt: eur(price), section }
        })
        .collect();
    super::html(FamilyDialog { name, color, variants })
}

#[derive(Template)]
#[template(path = "pages/pos.html")]
struct PosPage {
    s: Session,
    active: &'static str,
    items: Vec<GridItem>,
    cart_html: String,
    /// Group chips and the pre-selected group (0 = all, -1 = ungrouped).
    groups: Vec<GroupChip>,
    g: i64,
    /// Poklon bon sale dialog: idempotency token + brand code prefix (scanner detection).
    voucher_token: String,
    voucher_prefix: String,
    /// Show the "Poklon bon" tile first in the grid.
    voucher_tile: bool,
    /// Printer address when this register prints via Epson ePOS ("" otherwise):
    /// print.js probes the printer certificate from this browser on load.
    epos_addr: String,
}

#[derive(Template)]
#[template(path = "partials/pos_grid.html")]
struct GridPartial {
    items: Vec<GridItem>,
    voucher_tile: bool,
}

/// The poklon bon tile sits first in every browse view and in searches that
/// look for it; a search for something else hides it.
fn voucher_tile_for(q: &str) -> bool {
    let q = q.trim().to_lowercase();
    q.is_empty() || "poklon bon".contains(q.as_str())
}

#[derive(Template)]
#[template(path = "partials/pos_cart.html")]
pub struct CartView {
    pub cart_json: String,
    pub lines: Vec<CartLineView>,
    pub subtotal: String,
    pub discount_desc: Vec<String>,
    pub total: String,
    pub total_raw: String,
    pub customer_id: Option<i64>,
    pub customer_name: Option<String>,
    pub loyalty: Vec<LoyaltyOption>,
    pub disc_pct: String,
    pub disc_amt: String,
    pub tip: String,
    pub empty: bool,
    /// Platform partners (GoCierge model): each renders as a checkout path
    /// that issues an immediate B2B eRačun instead of a fiscal receipt.
    pub partners: Vec<(i64, String)>,
    /// Fresh idempotency token for the next checkout attempt.
    pub token: String,
    /// Active poklon bon balance on the selected customer's card ("" = none).
    pub customer_vouchers: String,
    /// Unregistered card held by the cart ("" = none); shown in place of a customer.
    pub card_uid: String,
    /// Poklon bon auto-deduction: vouchers found for the customer/card.
    pub voucher_available: bool,
    pub voucher_ids: String,
    pub voucher_labels: String,
    pub voucher_balance: String,
    /// Amount the vouchers cover on this cart (min(balance, total)), raw + formatted.
    pub voucher_cover_raw: String,
    pub voucher_cover: String,
    /// Cashier kept the deduction on (default) — the pay buttons carry the voucher legs.
    pub voucher_on: bool,
    /// What is left to pay after the bon: raw + formatted; `fully_by_voucher` = 0 due.
    pub due_raw: String,
    pub due: String,
    pub fully_by_voucher: bool,
    /// Predujam (deposit) of the customer, deducted automatically on this
    /// company's receipt: the toggle, the deduction lines (name, −amount) and
    /// the cart total before the deduction. `deposit_other` names deposits
    /// paid at another company of the brand (not deductible here).
    pub deposit_available: bool,
    pub deposit_on: bool,
    pub deposit_lines: Vec<(String, String)>,
    pub deposit_cover: String,
    pub pre_deposit: String,
    pub deposit_other: String,
    pub fully_by_deposit: bool,
    /// The cart is taking a deposit (Predujam line present) — needs a customer.
    pub has_deposit_sale: bool,
    pub deposit_needs_customer: bool,
    /// Discount / tip panel starts open when any of its fields carries a value.
    pub adj_open: bool,
    pub adj_summary: String,
    pub line_count: usize,
    /// Operator avatar for the phone cart bar.
    pub s_tone: u8,
    pub s_initials: String,
}

pub struct CartLineView {
    pub product_id: i64,
    pub name: String,
    pub qty: String,
    pub amount: String,
    /// Predujam line: no quantity controls, "predujam" badge.
    pub deposit: bool,
}

pub struct LoyaltyOption {
    pub id: i64, // -1 = virtual birthday discount
    pub label: String,
    pub checked: bool,
}

#[derive(Deserialize, Default)]
pub struct CartForm {
    #[serde(default)]
    pub cart: String,
    #[serde(default)]
    pub op: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub product_id: Option<i64>,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub customer_id: Option<i64>,
    /// A scanned loyalty card that is not (yet) registered to a person — the
    /// cart holds it so the poklon bon on it can pay.
    #[serde(default)]
    pub card_uid: String,
    /// "0" = the cashier switched the automatic poklon bon deduction off.
    #[serde(default)]
    pub use_voucher: String,
    /// "0" = the cashier switched the automatic predujam deduction off.
    #[serde(default)]
    pub use_deposit: String,
    // "Predujam" dialog fields (op = add_deposit): amount, purpose (+ free
    // note), and a new customer typed on the spot when none is in the cart.
    #[serde(default)]
    pub dep_amount: String,
    #[serde(default)]
    pub dep_purpose: String,
    #[serde(default)]
    pub dep_note: String,
    #[serde(default)]
    pub new_name: String,
    #[serde(default)]
    pub new_phone: String,
    #[serde(default)]
    pub disc_pct: String,
    #[serde(default)]
    pub disc_amt: String,
    /// Selected loyalty discount ids, comma separated (checkbox group serialized by htmx).
    #[serde(default)]
    pub loyalty: Vec<i64>,
    #[serde(default)]
    pub payment: String,
    #[serde(default)]
    pub q: String,
    // "Nova stavka" dialog fields (op = add_custom).
    #[serde(default)]
    pub item_name: String,
    #[serde(default)]
    pub item_price: String,
    #[serde(default)]
    pub item_qty: String,
    /// Typed quantity for one line (op = set_qty) — 100 kom without 100 taps.
    #[serde(default)]
    pub qty: String,
    #[serde(default)]
    pub item_unit: String,
    #[serde(default)]
    pub item_vat: String,
    #[serde(default)]
    pub item_save: bool,
    #[serde(default)]
    pub item_service: bool,
    /// Napojnica (optional, checkout only).
    #[serde(default)]
    pub tip: String,
    /// Cash tender (uplaćeno) — checkout with payment=cash only, informational.
    #[serde(default)]
    pub tendered: String,
    /// Partner (platform) checkout: customer id of the partner — the sale is
    /// invoiced to the partner as B2B + immediate eRačun, no CIS receipt.
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub partner_id: Option<i64>,
    /// Partner's booking/order number for the eRačun (BuyerReference).
    #[serde(default)]
    pub buyer_ref: String,
    /// Datum isporuke (ISO) for transfer invoices; empty = issue date.
    #[serde(default)]
    pub delivery_date: String,
    /// One-time idempotency token minted with the cart render; a duplicate
    /// submit re-renders the already-created invoice instead of a new sale.
    #[serde(default)]
    pub token: String,
    /// Poklon bonovi used as (part of the) payment: comma-separated voucher
    /// ids (validated by the lookup) + amount to draw ("" = as much as they
    /// cover). Set by the pay dialog just before checkout.
    #[serde(default)]
    pub voucher_ids: String,
    #[serde(default)]
    pub voucher_amount: String,
}

#[derive(Deserialize)]
pub struct GridQuery {
    #[serde(default)]
    pub q: String,
    /// "" = all, "services", "products".
    #[serde(default)]
    pub f: String,
    /// Product group id; 0 = all (grouped), -1 = ungrouped.
    #[serde(default)]
    pub g: i64,
}

#[derive(Deserialize, Default)]
pub struct ScreenQuery {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub customer: Option<i64>,
}

pub async fn screen(
    State(state): State<AppState>,
    s: Session,
    Query(sq): Query<ScreenQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let groups = load_groups(&state, s.office_id).await?;
    // Open on the first service group (Šišanje…); the browser remembers the
    // cashier's last chip and switches on load. Offices without groups
    // (or without services) show everything, grouped.
    let g = groups.iter().find(|c| c.kind == "service" && c.id > 0).map(|c| c.id).unwrap_or(0);
    let items = load_grid(&state, s.office_id, "", "", g).await?;
    let cart = build_cart_view(&state, &s, &CartForm { customer_id: sq.customer, ..CartForm::default() }, vec![]).await?;
    let cart_html = cart.render().map_err(|e| AppError::Bad(e.to_string()))?;
    let voucher_prefix = super::vouchers::brand_cfg(&state.pool, s.brand_id).await?.prefix;
    let printer = super::print::load_printer_row(&state.pool, s.register_id).await?;
    let epos_addr = if printer.mode == "epos" { printer.addr.trim().to_string() } else { String::new() };
    super::html(PosPage {
        s,
        active: "pos",
        items,
        cart_html,
        groups,
        g,
        voucher_token: uuid::Uuid::new_v4().to_string(),
        voucher_prefix,
        voucher_tile: true,
        epos_addr,
    })
}

pub async fn grid(
    State(state): State<AppState>,
    s: Session,
    Query(query): Query<GridQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let items = load_grid(&state, s.office_id, &query.q, &query.f, query.g).await?;
    super::html(GridPartial { items, voucher_tile: voucher_tile_for(&query.q) })
}

/// All cart mutations: add/inc/dec/remove/clear/set_customer/clear_customer/recalc.
pub async fn cart(
    State(state): State<AppState>,
    s: Session,
    Form(mut form): Form<CartForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let mut lines = decode_cart(&form.cart);

    match form.op.as_str() {
        "add_deposit" => {
            // Predujam: money taken now for a later service. One per receipt,
            // always bound to a customer — that is what makes the deduction
            // automatic on the day of the service.
            if lines.iter().any(|l| l.deposit) {
                return Err(AppError::Bad("Predujam je već u košarici.".into()));
            }
            let amount = form
                .dep_amount
                .trim()
                .replace(',', ".")
                .parse::<Decimal>()
                .ok()
                .map(round2)
                .filter(|a| *a >= Decimal::ONE && *a <= Decimal::from(5000))
                .ok_or(AppError::Bad("Iznos predujma: 1,00 – 5.000,00 €.".into()))?;
            let purpose = {
                let p = form.dep_purpose.trim();
                let n = form.dep_note.trim();
                match (p.is_empty() || p == "Ostalo", n.is_empty()) {
                    (true, true) => String::new(),
                    (true, false) => n.to_string(),
                    (false, true) => p.to_string(),
                    (false, false) => format!("{p} – {n}"),
                }
            };
            if form.customer_id.is_none() {
                // New customer typed in the dialog (name + phone); an existing
                // phone number reuses that customer instead of duplicating.
                let name = form.new_name.trim().to_string();
                let phone = form.new_phone.trim().to_string();
                if name.is_empty() {
                    return Err(AppError::Bad(
                        "Za predujam odaberi kupca u košarici ili upiši ime i telefon novog kupca.".into(),
                    ));
                }
                let existing: Option<(i64,)> = if phone.len() >= 6 {
                    sqlx::query_as(
                        "SELECT id FROM customers WHERE brand_id = $1 AND active
                           AND regexp_replace(COALESCE(phone, ''), '[^0-9]', '', 'g') = regexp_replace($2, '[^0-9]', '', 'g')
                         ORDER BY id LIMIT 1",
                    )
                    .bind(s.brand_id)
                    .bind(&phone)
                    .fetch_optional(&state.pool)
                    .await?
                } else {
                    None
                };
                let id = match existing {
                    Some((id,)) => id,
                    None => {
                        let (id,): (i64,) = sqlx::query_as(
                            "INSERT INTO customers (brand_id, name, phone, user_uuid)
                             VALUES ($1, $2, NULLIF($3, ''), gen_random_uuid()::text) RETURNING id",
                        )
                        .bind(s.brand_id)
                        .bind(&name)
                        .bind(&phone)
                        .fetch_one(&state.pool)
                        .await?;
                        id
                    }
                };
                form.customer_id = Some(id);
            }
            let tmp_id = lines.iter().map(|l| l.product_id).min().unwrap_or(0).min(0) - 1;
            lines.push(CartLine {
                product_id: tmp_id,
                name: super::deposits::sale_line_name(&purpose),
                unit_price: amount,
                vat_rate: Decimal::from(25),
                qty: Decimal::ONE,
                is_service: true,
                deposit: true,
            });
        }
        "add" => {
            let pid = form.product_id.ok_or(AppError::Bad("nedostaje proizvod".into()))?;
            if let Some(line) = lines.iter_mut().find(|l| l.product_id == pid) {
                line.qty += Decimal::ONE;
            } else {
                let row: Option<(String, Decimal, Decimal, bool)> = sqlx::query_as(
                    "SELECT p.name, COALESCE(pli.price, p.price), p.vat_rate, p.is_service
                     FROM office_products op
                     JOIN products p ON p.id = op.product_id
                     JOIN offices o ON o.id = op.office_id
                     LEFT JOIN office_price_items pli ON pli.office_id = o.id AND pli.product_id = p.id
                     WHERE op.office_id = $1 AND op.product_id = $2 AND op.active AND p.active
                       AND (o.price_list_id IS NULL OR pli.product_id IS NOT NULL)",
                )
                .bind(s.office_id)
                .bind(pid)
                .fetch_optional(&state.pool)
                .await?;
                let (name, price, vat_rate, is_service) =
                    row.ok_or(AppError::Bad("proizvod nije dostupan".into()))?;
                lines.push(CartLine {
                    product_id: pid,
                    name,
                    unit_price: price,
                    vat_rate,
                    qty: Decimal::ONE,
                    is_service,
                    deposit: false,
                });
            }
        }
        "add_custom" => {
            let mut name = form.item_name.trim().to_string();
            if name.is_empty() {
                return Err(AppError::Bad("Naziv stavke je obavezan.".into()));
            }
            let unit = form.item_unit.trim();
            if !unit.is_empty() {
                name = format!("{name} ({unit})");
            }
            // Negative price is allowed (e.g. odbitak predujma), only zero is rejected.
            let price = form
                .item_price
                .trim()
                .replace(',', ".")
                .parse::<Decimal>()
                .ok()
                .map(round2)
                .filter(|p| !p.is_zero())
                .ok_or(AppError::Bad("Cijena mora biti različita od 0.".into()))?;
            let qty = match form.item_qty.trim() {
                "" => Decimal::ONE,
                v => v
                    .replace(',', ".")
                    .parse::<Decimal>()
                    .ok()
                    .filter(|q| *q > Decimal::ZERO)
                    .ok_or(AppError::Bad("Količina mora biti veća od 0.".into()))?,
            };
            let vat_rate = match form.item_vat.trim() {
                "" => Decimal::from(25),
                v => v
                    .replace(',', ".")
                    .parse::<Decimal>()
                    .ok()
                    .filter(|r| *r >= Decimal::ZERO && *r <= Decimal::from(100))
                    .ok_or(AppError::Bad("Neispravna stopa PDV-a.".into()))?,
            };

            if form.item_save {
                // Permanent: create the product and put it on this office's
                // assortment + pricelist, then sell it like any catalog item.
                s.require(s.role.can_manage_catalog())?;
                let mut tx = state.pool.begin().await?;
                let (pid,): (i64,) = sqlx::query_as(
                    "INSERT INTO products (brand_id, name, price, vat_rate, is_service)
                     VALUES ($1,$2,$3,$4,$5) RETURNING id",
                )
                .bind(s.brand_id)
                .bind(&name)
                .bind(price)
                .bind(vat_rate)
                .bind(form.item_service)
                .fetch_one(&mut *tx)
                .await?;
                sqlx::query(
                    "INSERT INTO office_products (office_id, product_id, stock)
                     VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
                )
                .bind(s.office_id)
                .bind(pid)
                .bind(if form.item_service { Decimal::from(99_999_999) } else { Decimal::ZERO })
                .execute(&mut *tx)
                .await?;
                // Pricelists gate the offer, so join every brand list (at base
                // price) — otherwise the new product would exist only in
                // offices without a pricelist.
                sqlx::query(
                    "INSERT INTO price_list_items (price_list_id, product_id, price)
                     SELECT id, $2, NULL FROM price_lists WHERE brand_id = $1
                     ON CONFLICT (price_list_id, product_id) DO NOTHING",
                )
                .bind(s.brand_id)
                .bind(pid)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                lines.push(CartLine {
                    product_id: pid,
                    name,
                    unit_price: price,
                    vat_rate,
                    qty,
                    is_service: form.item_service,
                    deposit: false,
                });
            } else {
                // Temporary: negative id, lives only in the cart JSON; stored on
                // the invoice with product_id NULL and never touches stock.
                let tmp_id = lines.iter().map(|l| l.product_id).min().unwrap_or(0).min(0) - 1;
                lines.push(CartLine {
                    product_id: tmp_id,
                    name,
                    unit_price: price,
                    vat_rate,
                    qty,
                    is_service: true,
                    deposit: false,
                });
            }
        }
        "set_qty" => {
            let pid = form.product_id.ok_or(AppError::Bad("nedostaje proizvod".into()))?;
            let qty = form.qty.trim().replace(',', ".").parse::<Decimal>().ok();
            if let Some(pos) = lines.iter().position(|l| l.product_id == pid) {
                match qty {
                    Some(q) if q > Decimal::ZERO => lines[pos].qty = q.round_dp(3),
                    Some(_) => {
                        lines.remove(pos);
                    }
                    None => {} // garbage typed — keep the line as it was
                }
            }
        }
        "inc" | "dec" => {
            let pid = form.product_id.ok_or(AppError::Bad("nedostaje proizvod".into()))?;
            if let Some(pos) = lines.iter().position(|l| l.product_id == pid) {
                if form.op == "inc" {
                    lines[pos].qty += Decimal::ONE;
                } else {
                    lines[pos].qty -= Decimal::ONE;
                    if lines[pos].qty <= Decimal::ZERO {
                        lines.remove(pos);
                    }
                }
            }
        }
        "remove" => {
            if let Some(pid) = form.product_id {
                lines.retain(|l| l.product_id != pid);
            }
        }
        "clear" => {
            lines.clear();
        }
        _ => {} // recalc / customer changes: just re-render
    }

    let view = build_cart_view(&state, &s, &form, lines).await?;
    super::html(view)
}

#[derive(Template)]
#[template(path = "partials/pos_customers.html")]
struct CustomerResults {
    /// (customer id or 0 for an unregistered card, name, hint, card uid)
    results: Vec<(i64, String, String, String)>,
}

#[derive(Deserialize)]
pub struct CustomerSearch {
    #[serde(default)]
    pub customer_q: String,
}

pub async fn customer_search(
    State(state): State<AppState>,
    s: Session,
    Form(form): Form<CustomerSearch>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let q = form.customer_q.trim();
    if q.is_empty() {
        return super::html(CustomerResults { results: vec![] });
    }
    let rows: Vec<(i64, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT id, name, loyalty_card_uid, loyalty_member FROM customers
         WHERE brand_id = $1 AND active
           AND (lower(loyalty_card_uid) = lower($2) OR name ILIKE '%' || $2 || '%')
         ORDER BY (lower(loyalty_card_uid) = lower($2)) DESC, name
         LIMIT 8",
    )
    .bind(s.brand_id)
    .bind(q)
    .fetch_all(&state.pool)
    .await?;
    let mut results: Vec<(i64, String, String, String)> = Vec::with_capacity(rows.len());
    for (id, name, uid, member) in rows {
        let mut hint = match (&uid, member) {
            (Some(u), _) => format!("kartica {u}"),
            (None, true) => "loyalty član".to_string(),
            _ => String::new(),
        };
        // Poklon bon balance on the person/card — the cashier sees it before picking.
        let (sum, n) = super::vouchers::customer_balance(&state.pool, s.brand_id, id).await?;
        if n > 0 {
            if !hint.is_empty() {
                hint.push_str(" · ");
            }
            hint.push_str(&format!("bon {} €", eur(sum)));
        }
        results.push((id, name, hint, uid.unwrap_or_default()));
    }
    // A printed loyalty card nobody has registered yet: it can still carry a
    // poklon bon (sold onto the card at a till) — offer to pay with it.
    if results.is_empty() {
        let uid = super::vouchers::norm_card(q);
        if let Some((sum, n)) = super::vouchers::card_balance(&state.pool, s.brand_id, &uid).await? {
            let hint = if n > 0 { format!("neregistrirana · bon {} €", eur(sum)) } else { "neregistrirana kartica · nema bona".to_string() };
            results.push((0, format!("Kartica {uid}"), hint, uid));
        }
    }
    super::html(CustomerResults { results })
}

/// Discount math shared by cart preview and checkout:
/// additive loyalty/manual percentages, then fixed amounts, capped at subtotal.
struct Pricing {
    subtotal: Decimal,
    total: Decimal,
    desc: Vec<String>,
    /// Loyalty discount rows consumed at checkout: (id, label, percent).
    consumed: Vec<(i64, String, Decimal)>,
}

async fn price_cart(
    state: &AppState,
    _s: &Session,
    form: &CartForm,
    lines: &[CartLine],
) -> AppResult<(Pricing, Vec<LoyaltyOption>)> {
    let subtotal: Decimal = lines.iter().map(|l| l.line_total()).sum();
    let mut desc = vec![];
    let mut consumed = vec![];
    let mut pct = Decimal::ZERO;
    let mut amt = Decimal::ZERO;

    // Manual discount, entered by the cashier.
    if let Ok(p) = form.disc_pct.trim().replace(',', ".").parse::<Decimal>() {
        if p > Decimal::ZERO {
            pct += p;
            desc.push(format!("Ručni popust {p}%"));
        }
    }
    if let Ok(a) = form.disc_amt.trim().replace(',', ".").parse::<Decimal>() {
        if a > Decimal::ZERO {
            amt += a;
            desc.push(format!("Popust {} €", eur(a)));
        }
    }

    // Loyalty options for the selected customer.
    let mut options = vec![];
    if let Some(cid) = form.customer_id {
        let rows: Vec<(i64, String, Decimal, String)> = sqlx::query_as(
            "SELECT id, description, percent, status::text FROM customer_discounts
             WHERE customer_id = $1 AND status IN ('available', 'permanent')
               AND (expires_at IS NULL OR expires_at > now())
               AND earned_at <= now()
             ORDER BY percent DESC",
        )
        .bind(cid)
        .fetch_all(&state.pool)
        .await?;
        for (id, description, percent, status) in rows {
            let checked = form.loyalty.contains(&id);
            if checked {
                pct += percent;
                desc.push(format!("{description} {percent}%"));
                if status == "available" {
                    consumed.push((id, description.clone(), percent));
                }
            }
            options.push(LoyaltyOption {
                id,
                label: format!("{description} — {}%", percent.normalize()),
                checked,
            });
        }
        // Virtual birthday discount: ±7 days around the birthday, once per year.
        let birthday_ok: Option<(bool,)> = sqlx::query_as(
            "SELECT true FROM customers c WHERE c.id = $1 AND c.birthday IS NOT NULL
               AND abs((to_char(now(), 'MMDD')::int) - (to_char(c.birthday, 'MMDD')::int)) <= 7
               AND NOT EXISTS (
                   SELECT 1 FROM customer_discounts d
                   WHERE d.customer_id = c.id AND d.description = 'Rođendanski popust'
                     AND d.status = 'used'
                     AND date_part('year', d.used_at) = date_part('year', now()))",
        )
        .bind(cid)
        .fetch_optional(&state.pool)
        .await?;
        if birthday_ok.is_some() {
            let checked = form.loyalty.contains(&-1);
            if checked {
                pct += Decimal::from(10);
                desc.push("Rođendanski popust 10%".into());
                consumed.push((-1, "Rođendanski popust".into(), Decimal::from(10)));
            }
            options.push(LoyaltyOption { id: -1, label: "🎂 Rođendanski popust — 10%".into(), checked });
        }
    }

    if pct > Decimal::from(100) {
        pct = Decimal::from(100);
    }
    let after_pct = round2(subtotal * (Decimal::ONE - pct / Decimal::from(100)));
    let total = (after_pct - amt).max(Decimal::ZERO);
    Ok((Pricing { subtotal, total, desc, consumed }, options))
}

async fn build_cart_view(
    state: &AppState,
    s: &Session,
    form: &CartForm,
    lines: Vec<CartLine>,
) -> AppResult<CartView> {
    let (pricing, loyalty) = price_cart(state, s, form, &lines).await?;
    // Partner checkout paths — only partners with an OIB can receive a B2B eRačun.
    let partners: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, name FROM customers
         WHERE brand_id = $1 AND is_partner AND active
           AND length(trim(coalesce(oib, ''))) = 11
         ORDER BY name",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    let customer_name = match form.customer_id {
        Some(cid) => sqlx::query_as::<_, (String,)>(
            "SELECT name FROM customers WHERE id = $1 AND brand_id = $2",
        )
        .bind(cid)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?
        .map(|(n,)| n),
        None => None,
    };
    let customer_id = if customer_name.is_some() { form.customer_id } else { None };
    // A scanned, unregistered card only matters when it is a known card or carries a bon.
    let mut card_uid = String::new();
    if customer_id.is_none() {
        let uid = super::vouchers::norm_card(&form.card_uid);
        if !uid.is_empty() && super::vouchers::card_balance(&state.pool, s.brand_id, &uid).await?.is_some() {
            card_uid = uid;
        }
    }
    let holder = super::vouchers::holder_vouchers(
        &state.pool,
        s.brand_id,
        customer_id,
        if card_uid.is_empty() { None } else { Some(card_uid.as_str()) },
    )
    .await?;
    let voucher_balance: Decimal = holder.iter().map(|v| v.1).sum();
    let customer_vouchers = if customer_id.is_some() && !holder.is_empty() {
        format!("{} € ({})", eur(voucher_balance), holder.len())
    } else {
        String::new()
    };
    // Predujam of the customer: deducted first (it is part of the receipt —
    // a negative line), the poklon bon then pays what is left.
    let has_deposit_sale = lines.iter().any(|l| l.deposit);
    let deposits = match customer_id {
        Some(cid) if !has_deposit_sale => super::deposits::open_for_customer(&state.pool, s.brand_id, cid).await?,
        _ => vec![],
    };
    let deposit_available = deposits.iter().any(|d| d.company_id == s.company_id);
    let deposit_on = deposit_available && form.use_deposit.trim() != "0";
    let deposit_plan = if deposit_on { super::deposits::plan(&deposits, s.company_id, pricing.total) } else { vec![] };
    let deposit_cover: Decimal = deposit_plan.iter().map(|(_, a)| *a).sum();
    let invoice_total = round2(pricing.total - deposit_cover);
    let deposit_other = deposits
        .iter()
        .filter(|d| d.company_id != s.company_id)
        .map(|d| format!("Predujam {} uplaćen je kod {} — odbija se samo na njihovoj blagajni.", d.label(), d.company_name))
        .collect::<Vec<_>>()
        .join(" ");
    let voucher_available = !holder.is_empty();
    let voucher_on = voucher_available && form.use_voucher.trim() != "0";
    let voucher_cover = round2(voucher_balance.min(invoice_total));
    let due = if voucher_on { round2(invoice_total - voucher_cover) } else { invoice_total };
    let nonzero = |v: &str| v.trim().replace(',', ".").parse::<Decimal>().map(|d| !d.is_zero()).unwrap_or(false);
    let mut adj = vec![];
    if nonzero(&form.disc_pct) { adj.push(format!("−{} %", form.disc_pct.trim())); }
    if nonzero(&form.disc_amt) { adj.push(format!("−{} €", form.disc_amt.trim())); }
    if nonzero(&form.tip) { adj.push(format!("napojnica {} €", form.tip.trim())); }
    Ok(CartView {
        s_tone: s.avatar_tone,
        s_initials: s.initials(),
        adj_open: !adj.is_empty(),
        adj_summary: adj.join(" · "),
        line_count: lines.len(),
        customer_vouchers,
        card_uid,
        voucher_available,
        voucher_ids: holder.iter().map(|v| v.0.to_string()).collect::<Vec<_>>().join(","),
        voucher_labels: holder.iter().map(|v| v.2.clone()).collect::<Vec<_>>().join(", "),
        voucher_balance: eur(voucher_balance),
        voucher_cover_raw: format!("{voucher_cover:.2}"),
        voucher_cover: eur(voucher_cover),
        voucher_on,
        due_raw: format!("{due:.2}"),
        due: eur(due),
        fully_by_voucher: voucher_on && !lines.is_empty() && due.is_zero() && voucher_cover > Decimal::ZERO,
        deposit_available,
        deposit_on,
        deposit_lines: deposit_plan.iter().map(|(d, a)| (d.deduction_name(), eur(*a))).collect(),
        deposit_cover: eur(deposit_cover),
        pre_deposit: eur(pricing.total),
        deposit_other,
        fully_by_deposit: deposit_on && !lines.is_empty() && invoice_total.is_zero() && deposit_cover > Decimal::ZERO,
        has_deposit_sale,
        deposit_needs_customer: has_deposit_sale && customer_id.is_none(),
        cart_json: encode_cart(&lines),
        lines: lines
            .iter()
            .map(|l| CartLineView {
                product_id: l.product_id,
                name: l.name.clone(),
                qty: l.qty.normalize().to_string(),
                amount: eur(l.line_total()),
                deposit: l.deposit,
            })
            .collect(),
        subtotal: eur(pricing.subtotal),
        discount_desc: pricing.desc,
        total: eur(invoice_total),
        total_raw: format!("{invoice_total:.2}"),
        customer_id,
        customer_name,
        loyalty,
        disc_pct: form.disc_pct.clone(),
        disc_amt: form.disc_amt.clone(),
        tip: form.tip.clone(),
        empty: lines.is_empty(),
        partners,
        token: uuid::Uuid::new_v4().to_string(),
    })
}

#[derive(Template)]
#[template(path = "partials/checkout_done.html")]
struct CheckoutDone {
    invoice_id: i64,
    display_number: String,
    total: String,
    tip: String,      // "" = none
    /// Amount to key into the card terminal / take in cash when a tip rides
    /// along: total (minus voucher) + tip. "" when there is no tip.
    charge_label: String,
    charge: String,
    change: String,   // "" = no tender recorded
    jir_state: String, // "ok" | "pending" | "off"
    /// Partner (B2B eRačun) sale: partner name, else "".
    partner_name: String,
    buyer_ref: String,
    einvoice_sent: bool,
    einvoice_error: String,
    receipt_html: String,
    print_html: String,
}

async fn render_done(
    state: &AppState,
    s: &Session,
    invoice_id: i64,
    auto_print: bool,
) -> AppResult<Html<String>> {
    let (display_number, total, tip, tip_method, tendered, jir, zki, is_b2b, buyer_ref, einvoice_id, einvoice_error, cust_name, voucher_amount): (
        String, Decimal, Decimal, Option<PaymentMethod>, Option<Decimal>, Option<String>, Option<String>,
        bool, Option<String>, Option<i64>, Option<String>, Option<String>, Decimal,
    ) = sqlx::query_as(
        "SELECT i.display_number, i.total, i.tip_amount, i.tip_method, i.tendered, i.jir, i.zki,
                i.is_b2b, i.buyer_ref, i.einvoice_id, i.einvoice_error, c.name, i.voucher_amount
         FROM invoices i LEFT JOIN customers c ON c.id = i.customer_id
         WHERE i.id = $1",
    )
    .bind(invoice_id)
    .fetch_one(&state.pool)
    .await?;
    let jir_state = if jir.is_some() {
        "ok"
    } else if zki.is_some() {
        "pending"
    } else {
        "off"
    };
    // A partner sale has no fiscal receipt to show or print — the customer's
    // invoice comes from the partner; ours is the eRačun on the invoice page.
    let (receipt_html, print_html) = if is_b2b {
        (String::new(), String::new())
    } else {
        (
            super::invoices::render_receipt(state, invoice_id).await?,
            super::print::buttons_for_invoice(state, s, invoice_id, auto_print).await?,
        )
    };
    // The tip follows the remainder's method, so cash due grows by a cash tip
    // and the card amount by a card tip.
    let due = total - voucher_amount + tip;
    let (charge_label, charge) = super::invoices::charge_line(tip, tip_method, due);
    super::html(CheckoutDone {
        invoice_id,
        display_number,
        total: eur(total),
        tip: if tip.is_zero() { String::new() } else { eur(tip) },
        charge_label,
        charge,
        change: tendered
            .filter(|t| *t >= due)
            .map(|t| eur(t - due))
            .unwrap_or_default(),
        jir_state: jir_state.to_string(),
        partner_name: if is_b2b { cust_name.unwrap_or_default() } else { String::new() },
        buyer_ref: buyer_ref.unwrap_or_default(),
        einvoice_sent: einvoice_id.is_some(),
        einvoice_error: einvoice_error.unwrap_or_default(),
        receipt_html,
        print_html,
    })
}

pub async fn checkout(
    State(state): State<AppState>,
    s: Session,
    Form(form): Form<CartForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    // Fiskalizacija needs the operator's own OIB on every receipt — refuse
    // before touching the cart, never substitute the company OIB.
    let operator_oib = s.require_fiscal_oib()?;

    // Idempotency: the same cart render can produce at most one invoice. A
    // double tap (or a retry after a timeout) lands here and gets the receipt
    // of the sale that already happened instead of a duplicate.
    let token: Option<uuid::Uuid> = form.token.trim().parse().ok();
    if let Some(t) = token {
        let existing: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM invoices WHERE checkout_token = $1")
                .bind(t)
                .fetch_optional(&state.pool)
                .await?;
        if let Some((id,)) = existing {
            return render_done(&state, &s, id, false).await;
        }
    }

    let lines = decode_cart(&form.cart);
    if lines.is_empty() {
        return Err(AppError::Bad("Košarica je prazna.".into()));
    }
    let mut payment = PaymentMethod::parse(&form.payment)
        .ok_or(AppError::Bad("Nepoznat način plaćanja.".into()))?;

    // Partner (platform) checkout: the sale goes to the partner as a B2B
    // invoice + immediate eRačun (GoCierge model — the partner invoices the
    // end customer; our customer is the partner). Always a transfer payment.
    let partner: Option<(i64, String)> = match form.partner_id {
        Some(pid) => {
            let row: Option<(i64, String)> = sqlx::query_as(
                "SELECT id, name FROM customers
                 WHERE id = $1 AND brand_id = $2 AND is_partner AND active
                   AND length(trim(coalesce(oib, ''))) = 11",
            )
            .bind(pid)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
            Some(row.ok_or(AppError::Bad("Partner nije pronađen ili nema OIB.".into()))?)
        }
        None => None,
    };
    let buyer_ref = form.buyer_ref.trim().to_string();
    if partner.is_some() {
        if buyer_ref.is_empty() {
            return Err(AppError::Bad("Unesi broj narudžbe partnera.".into()));
        }
        payment = PaymentMethod::Transfer;
    }

    // Napojnica: optional, non-negative, outside the invoice total.
    let tip = match form.tip.trim() {
        "" => Decimal::ZERO,
        v => v
            .replace(',', ".")
            .parse::<Decimal>()
            .ok()
            .map(round2)
            .filter(|t| *t >= Decimal::ZERO)
            .ok_or(AppError::Bad("Neispravan iznos napojnice.".into()))?,
    };
    // No tips on a B2B partner invoice.
    let tip = if partner.is_some() { Decimal::ZERO } else { tip };

    // Re-read authoritative prices; the cart JSON is client-round-tripped.
    // Temporary "Nova stavka" lines (negative id) have no product row — the
    // cashier-entered price is authoritative for them.
    let ids: Vec<i64> = lines.iter().map(|l| l.product_id).filter(|id| *id > 0).collect();
    let rows: Vec<(i64, String, Decimal, Decimal, bool)> = sqlx::query_as(
        "SELECT p.id, p.name, COALESCE(pli.price, p.price), p.vat_rate, p.is_service
         FROM office_products op
         JOIN products p ON p.id = op.product_id
         JOIN offices o ON o.id = op.office_id
         LEFT JOIN office_price_items pli ON pli.office_id = o.id AND pli.product_id = p.id
         WHERE op.office_id = $1 AND op.product_id = ANY($2)
           AND (o.price_list_id IS NULL OR pli.product_id IS NOT NULL)",
    )
    .bind(s.office_id)
    .bind(&ids)
    .fetch_all(&state.pool)
    .await?;
    let mut lines: Vec<CartLine> = lines
        .into_iter()
        .filter_map(|l| {
            if l.product_id < 0 {
                let unit_price = round2(l.unit_price);
                return Some(CartLine { unit_price, is_service: true, ..l });
            }
            rows.iter().find(|r| r.0 == l.product_id).map(|(id, name, price, vat, svc)| CartLine {
                product_id: *id,
                name: name.clone(),
                unit_price: *price,
                vat_rate: *vat,
                qty: l.qty,
                is_service: *svc,
                deposit: false,
            })
        })
        .collect();
    lines.retain(|l| l.qty > Decimal::ZERO);
    if lines.is_empty() {
        return Err(AppError::Bad("Proizvodi više nisu dostupni.".into()));
    }

    let (pricing, _) = price_cart(&state, &s, &form, &lines).await?;
    let discount_total = round2(pricing.subtotal - pricing.total);

    // Predujam being taken: a plain fiscal receipt (VAT is due on receipt of
    // an advance), bound to a customer so the deduction later is automatic.
    // Nothing else may bend its amount: no discount, no bon, no partner.
    let has_deposit_sale = lines.iter().any(|l| l.deposit);
    if has_deposit_sale {
        if partner.is_some() {
            return Err(AppError::Bad("Predujam se ne može naplatiti preko partnera.".into()));
        }
        if form.customer_id.is_none() {
            return Err(AppError::Bad("Za predujam odaberi kupca (pretraga ili kartica u košarici).".into()));
        }
        if !discount_total.is_zero() {
            return Err(AppError::Bad("Predujam se ne može kombinirati s popustom.".into()));
        }
        if !form.voucher_ids.trim().is_empty() {
            return Err(AppError::Bad("Predujam se ne može platiti poklon bonom.".into()));
        }
        if lines.iter().any(|l| l.deposit && (l.qty != Decimal::ONE || l.unit_price <= Decimal::ZERO)) {
            return Err(AppError::Bad("Predujam: količina mora biti 1 i iznos veći od 0.".into()));
        }
    }
    // Predujam of this customer, paid earlier to this company: deducted as a
    // negative line referencing the advance receipt (the cart showed it the
    // same way; "0" = cashier switched it off).
    let deposit_plan = match form.customer_id {
        Some(cid) if !has_deposit_sale && partner.is_none() && form.use_deposit.trim() != "0" => {
            let open = super::deposits::open_for_customer(&state.pool, s.brand_id, cid).await?;
            super::deposits::plan(&open, s.company_id, pricing.total)
        }
        _ => vec![],
    };
    let deposit_cover: Decimal = deposit_plan.iter().map(|(_, a)| *a).sum();
    // The receipt total: lines − discount − deposit deduction.
    let invoice_total = round2(pricing.total - deposit_cover);

    // Poklon bon as (part of the) payment: validated here, drawn inside the
    // transaction below. Fully covered → the fiscal method is "O"; a
    // remainder keeps the cashier's method for the drawer.
    let voucher = if form.voucher_ids.trim().is_empty() {
        None
    } else {
        if partner.is_some() {
            return Err(AppError::Bad("Poklon bon se ne može kombinirati s partnerskom naplatom.".into()));
        }
        super::vouchers::resolve_for_checkout(&state.pool, &s, &form.voucher_ids, &form.voucher_amount, invoice_total).await?
    };
    if let Some(v) = &voucher {
        if v.remainder.is_zero() {
            payment = PaymentMethod::Other;
        } else if payment == PaymentMethod::Other {
            return Err(AppError::Bad("Odaberite način plaćanja ostatka (gotovina/kartica).".into()));
        }
    } else if invoice_total.is_zero() && !deposit_cover.is_zero() {
        // Fully covered by the advance: nothing changes hands today.
        payment = PaymentMethod::Other;
    } else if payment == PaymentMethod::Other {
        return Err(AppError::Bad("Odaberite način plaćanja (gotovina/kartica).".into()));
    }
    let voucher_amount = voucher.as_ref().map(|v| v.amount).unwrap_or_default();
    // A tip is never paid by voucher: it follows the remainder's method, cash by default.
    let tip_method = if payment == PaymentMethod::Other { PaymentMethod::Cash } else { payment };
    // Uplaćeno (cash tender): informational, prints Povrat on the receipt —
    // only when cash actually changes hands (a fully voucher-paid sale has no tender).
    let tendered = match (payment, form.tendered.trim()) {
        (PaymentMethod::Cash, v) if !v.is_empty() => {
            v.replace(',', ".").parse::<Decimal>().ok().map(round2)
        }
        _ => None,
    };

    let mut tx = state.pool.begin().await?;

    // Atomic per-register-per-year sequence.
    let year = chrono::Utc::now()
        .with_timezone(&chrono_tz::Europe::Zagreb)
        .format("%Y")
        .to_string()
        .parse::<i32>()
        .unwrap_or(2026);
    let (number,): (i32,) = sqlx::query_as(
        "INSERT INTO invoice_counters (register_id, year, last_number) VALUES ($1, $2, 1)
         ON CONFLICT (register_id, year)
         DO UPDATE SET last_number = invoice_counters.last_number + 1
         RETURNING last_number",
    )
    .bind(s.register_id)
    .bind(year)
    .fetch_one(&mut *tx)
    .await?;

    let (premises, device): (String, i32) = sqlx::query_as(
        "SELECT o.premises_code, r.device_code FROM registers r
         JOIN offices o ON o.id = r.office_id WHERE r.id = $1",
    )
    .bind(s.register_id)
    .fetch_one(&mut *tx)
    .await?;
    let display_number = format!("{number}/{premises}/{device}");

    let delivery_date = match (payment, form.delivery_date.trim()) {
        (PaymentMethod::Transfer, v) if !v.is_empty() => Some(
            chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d")
                .map_err(|_| AppError::Bad("Neispravan datum isporuke.".into()))?,
        ),
        _ => None,
    };
    let (invoice_id,): (i64,) = sqlx::query_as(
        "INSERT INTO invoices (company_id, office_id, register_id, user_id, customer_id,
                               number, year, display_number, payment_method, total, discount_total,
                               tip_amount, tip_method, tendered, checkout_token, is_b2b, buyer_ref,
                               voucher_amount, delivery_date)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19) RETURNING id",
    )
    .bind(s.company_id)
    .bind(s.office_id)
    .bind(s.register_id)
    .bind(s.sub)
    .bind(partner.as_ref().map(|(pid, _)| *pid).or(form.customer_id))
    .bind(number)
    .bind(year)
    .bind(&display_number)
    .bind(payment)
    .bind(invoice_total)
    .bind(discount_total)
    .bind(tip)
    .bind((!tip.is_zero()).then_some(tip_method))
    .bind(tendered)
    .bind(token)
    .bind(partner.is_some())
    .bind((!buyer_ref.is_empty()).then_some(buyer_ref.as_str()))
    .bind(voucher_amount)
    .bind(delivery_date)
    .fetch_one(&mut *tx)
    .await?;

    // Draw the vouchers atomically with the sale (double-spend guard inside).
    if let Some(plan) = &voucher {
        super::vouchers::redeem_in_tx(&mut tx, &s, plan, invoice_id).await?;
    }

    for l in &lines {
        // A Predujam line gets its deposits row first so the line can point at it.
        let deposit_id = if l.deposit {
            let purpose = l.name.strip_prefix("Predujam – ").unwrap_or("").to_string();
            Some(
                super::deposits::create_in_tx(
                    &mut tx,
                    &s,
                    form.customer_id.expect("checked above"),
                    invoice_id,
                    l.line_total(),
                    l.vat_rate,
                    &purpose,
                )
                .await?,
            )
        } else {
            None
        };
        sqlx::query(
            "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total, deposit_id)
             VALUES ($1,$2,$3,$4,$5,0,$6,$7,$8)",
        )
        .bind(invoice_id)
        .bind(if l.product_id > 0 { Some(l.product_id) } else { None })
        .bind(&l.name)
        .bind(l.qty)
        .bind(l.unit_price)
        .bind(l.vat_rate)
        .bind(l.line_total())
        .bind(deposit_id)
        .execute(&mut *tx)
        .await?;
        // Every catalog line (services included — they burn down from a huge
        // starting stock) hits the ledger; only temporary lines (no product
        // row) are skipped.
        if l.product_id > 0 {
            let (stock_after,): (Decimal,) = sqlx::query_as(
                "UPDATE office_products SET stock = stock - $3
                 WHERE office_id = $1 AND product_id = $2 RETURNING stock",
            )
            .bind(s.office_id)
            .bind(l.product_id)
            .bind(l.qty)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, invoice_id)
                 VALUES ($1, $2, $3, 'sale', $4, $5, $6)",
            )
            .bind(s.office_id)
            .bind(l.product_id)
            .bind(s.sub)
            .bind(-l.qty)
            .bind(stock_after)
            .bind(invoice_id)
            .execute(&mut *tx)
            .await?;
        }
    }

    // Deduct the customer's earlier predujam: negative line(s) + the deposit
    // rows flip to "used" (row lock inside — no double spend across tills).
    for (d, use_amt) in &deposit_plan {
        super::deposits::apply_in_tx(&mut tx, &s, d, *use_amt, invoice_id).await?;
    }

    // Consume loyalty discounts (atomically with the sale). Partner sales
    // don't burn loyalty — the invoice's customer is the partner, not a member.
    for (id, label, percent) in pricing.consumed.iter().filter(|_| partner.is_none()) {
        if *id == -1 {
            sqlx::query(
                "INSERT INTO customer_discounts (customer_id, description, percent, status, used_at, used_invoice_id)
                 VALUES ($1, $2, $3, 'used', now(), $4)",
            )
            .bind(form.customer_id)
            .bind(label)
            .bind(percent)
            .bind(invoice_id)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE customer_discounts SET status = 'used', used_at = now(), used_invoice_id = $2
                 WHERE id = $1 AND status = 'available'",
            )
            .bind(id)
            .bind(invoice_id)
            .execute(&mut *tx)
            .await?;
        }
    }

    // ZKI before commit: the receipt must carry it even if CIS is down.
    // Partner (B2B) sales never touch CIS — their fiscalization is the eRačun.
    let fiscal_ctx = if partner.is_some() {
        Ok(None)
    } else {
        crate::fiscal::FiscalContext::load(&state.pool, s.company_id).await
    };
    let mut has_zki = false;
    if let Ok(Some(ctx)) = &fiscal_ctx {
        let issued_at: (chrono::DateTime<chrono::Utc>,) =
            sqlx::query_as("SELECT issued_at FROM invoices WHERE id = $1")
                .bind(invoice_id)
                .fetch_one(&mut *tx)
                .await?;
        let inv = crate::fiscal::FiscalInvoice {
            issued_at: issued_at.0,
            number,
            premises_code: premises.clone(),
            device_code: device,
            total: invoice_total,
            vat_lines: vec![],
            payment,
            operator_oib: operator_oib.clone(),
            late_delivery: false,
        };
        let zki = crate::fiscal::compute_zki(ctx, &inv)?;
        sqlx::query("UPDATE invoices SET zki = $2 WHERE id = $1")
            .bind(invoice_id)
            .bind(&zki)
            .execute(&mut *tx)
            .await?;
        has_zki = true;
    }

    tx.commit().await?;

    if partner.is_some() {
        // The eRačun IS the fiscalization (Fiskalizacija 2.0) — send it now,
        // while the customer is still at the counter. Failure lands in
        // einvoice_error; the done screen offers a manual resend.
        if let Err(e) = super::invoices::send_einvoice_core(&state, invoice_id).await {
            tracing::warn!(invoice = invoice_id, error = %e, "partner eRačun failed at checkout");
        }
    } else if has_zki {
        // Try CIS right away; failure is fine — the sweeper retries with NakDost.
        if let Err(e) =
            crate::fiscal::fiscalize_stored_invoice(&state.pool, &state.http, invoice_id, false).await
        {
            tracing::warn!(invoice = invoice_id, error = %e, "immediate fiscalization failed");
        }
    }

    render_done(&state, &s, invoice_id, partner.is_none()).await
}

// ---------- kasa opened from booking ----------

#[derive(Deserialize, Default)]
pub struct KupacQuery {
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub name: String,
}

/// `GET /pos/kupac?uuid=…&phone=…&name=…` — the „Naplati” link in the booking
/// appointment popup: find the customer (booking user uuid, then phone),
/// create them when unknown but named, and open the till with them selected
/// so loyalty, bonovi and an open predujam apply by themselves.
pub async fn kupac(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<KupacQuery>,
) -> AppResult<axum::response::Redirect> {
    s.require(s.role.can_sell())?;
    let uuid = q.uuid.trim();
    let phone = q.phone.trim();
    let name = q.name.trim();
    let mut id: Option<i64> = None;
    if !uuid.is_empty() {
        id = sqlx::query_as::<_, (i64,)>("SELECT id FROM customers WHERE brand_id = $1 AND active AND user_uuid = $2 LIMIT 1")
            .bind(s.brand_id)
            .bind(uuid)
            .fetch_optional(&state.pool)
            .await?
            .map(|(i,)| i);
    }
    if id.is_none() && phone.len() >= 6 {
        id = sqlx::query_as::<_, (i64,)>(
            "SELECT id FROM customers WHERE brand_id = $1 AND active
               AND regexp_replace(COALESCE(phone, ''), '[^0-9]', '', 'g') = regexp_replace($2, '[^0-9]', '', 'g')
             ORDER BY loyalty_member DESC, id LIMIT 1",
        )
        .bind(s.brand_id)
        .bind(phone)
        .fetch_optional(&state.pool)
        .await?
        .map(|(i,)| i);
    }
    if id.is_none() && !name.is_empty() {
        let (new_id,): (i64,) = sqlx::query_as(
            "INSERT INTO customers (brand_id, name, phone, user_uuid)
             VALUES ($1, $2, NULLIF($3, ''), COALESCE(NULLIF($4, ''), gen_random_uuid()::text)) RETURNING id",
        )
        .bind(s.brand_id)
        .bind(name)
        .bind(phone)
        .bind(uuid)
        .fetch_one(&state.pool)
        .await?;
        id = Some(new_id);
    }
    Ok(match id {
        Some(i) => axum::response::Redirect::to(&format!("/pos?customer={i}")),
        None => axum::response::Redirect::to("/pos"),
    })
}

// ---------- fast operator switching ----------

pub struct OperatorRow {
    pub id: i64,
    pub name: String,
    pub hint: String,
    pub initials: String,
    pub tone: u8,
    /// No 11-digit OIB on file → shown, but not selectable: fiskalizacija
    /// needs the operator's OIB on every receipt.
    pub no_oib: bool,
}

#[derive(Template)]
#[template(path = "partials/pos_operators.html")]
struct OperatorsPartial {
    /// This office (plus brand-wide floaters), same legal entity, and other
    /// companies of the brand ("Sporazum o posudbi radnika" — the borrowed
    /// operator sells on this office's register; only the receipt's operator
    /// name/OIB change).
    same_office: Vec<OperatorRow>,
    same_company: Vec<OperatorRow>,
    others: Vec<OperatorRow>,
}

/// Fragment: operators of this brand available for switching, closest first.
pub async fn operators(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let rows: Vec<(i64, String, i16, String, String, i16, Option<String>)> = sqlx::query_as(
        "SELECT u.id, u.display_name, u.avatar_tone,
                COALESCE(o.name, ''), COALESCE(c.name, ''),
                CASE WHEN u.office_id IS NULL OR u.office_id = $3 THEN 0
                     WHEN c.id = $4 THEN 1 ELSE 2 END::int2 AS grp,
                u.oib
         FROM users u
         LEFT JOIN offices o ON o.id = u.office_id
         LEFT JOIN companies c ON c.id = o.company_id
         WHERE (u.brand_id = $1 OR u.role = 'admin') AND u.active AND u.id <> $2
           AND u.role = ANY($5)
         ORDER BY grp, u.display_name",
    )
    .bind(s.brand_id)
    .bind(s.sub)
    .bind(s.office_id)
    .bind(s.company_id)
    .bind(s.login_role().switchable_roles())
    .fetch_all(&state.pool)
    .await?;

    let (mut same_office, mut same_company, mut others) = (vec![], vec![], vec![]);
    for (id, name, tone, office, company, grp, oib) in rows {
        let no_oib = !oib.as_deref().map(str::trim).is_some_and(crate::auth::is_oib);
        let (hint, bucket) = match grp {
            0 => (
                if office.is_empty() { "sve poslovnice".to_string() } else { String::new() },
                &mut same_office,
            ),
            1 => (office, &mut same_company),
            _ => (format!("{company} · {office}"), &mut others),
        };
        bucket.push(OperatorRow {
            initials: crate::avatar::initials(&name),
            tone: crate::avatar::tone(tone),
            id,
            name,
            hint: if no_oib { "nema OIB".into() } else { hint },
            no_oib,
        });
    }
    super::html(OperatorsPartial { same_office, same_company, others })
}

#[derive(Deserialize)]
pub struct SwitchForm {
    pub user_id: i64,
}

/// Switch the POS to another operator with a single tap: the register already
/// holds an authenticated device session, so no per-operator secret is asked.
/// Mints a fresh JWT — receipts then carry the new operator.
pub async fn switch_operator(
    State(state): State<AppState>,
    s: Session,
    jar: axum_extra::extract::CookieJar,
    Form(f): Form<SwitchForm>,
) -> AppResult<axum::response::Response> {
    use axum::response::IntoResponse;
    s.require(s.role.can_sell())?;
    let row: Option<(String, crate::auth::Role, Option<String>, i16)> = sqlx::query_as(
        "SELECT display_name, role, oib, avatar_tone FROM users
         WHERE id = $1 AND (brand_id = $2 OR role = 'admin') AND active
           AND role = ANY($3)",
    )
    .bind(f.user_id)
    .bind(s.brand_id)
    // Never up: only roles at or below the account that logged in.
    .bind(s.login_role().switchable_roles())
    .fetch_optional(&state.pool)
    .await?;
    let Some((name, role, oib, tone)) = row else {
        return Err(AppError::Bad("Operater nije dostupan.".into()));
    };
    // The till exists to issue receipts; an operator without an OIB cannot.
    if !oib.as_deref().map(str::trim).is_some_and(crate::auth::is_oib) {
        return Err(AppError::Bad(format!(
            "{name} nema OIB pa ne može izdavati račune — upišite OIB u Postavke → Korisnici."
        )));
    }

    let session = crate::auth::Session {
        sub: f.user_id,
        name,
        role: s.effective_role(role),
        oib: oib.map(|v| v.trim().to_string()),
        avatar_tone: crate::avatar::tone(tone),
        ..s
    };
    let cookie = crate::auth::issue_cookie(&state, session)?;
    let mut resp = Html(String::new()).into_response();
    resp.headers_mut()
        .insert("HX-Refresh", axum::http::HeaderValue::from_static("true"));
    Ok((jar.add(cookie), resp).into_response())
}
