//! Inventory: per-office stock overview + the immutable movement ledger.
//! The running balance stays on `office_products.stock`; every change is
//! journaled in `stock_movements` (sale/storno/delivery/adjustment/initial).
//! Services are excluded everywhere: they only ride the stock rails so the
//! POS grid can sort by times-sold (migration 0006).

use askama::Template;
use axum::extract::{Query, State};
use axum::response::{Html, IntoResponse};
use axum::Form;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::AppState;

pub struct StockRow {
    pub product_id: i64,
    pub name: String,
    pub stock: String,
    pub desired: String,
    pub low: bool,
    pub value: String,
}

pub struct MovementRow {
    pub when: String,
    pub product: String,
    pub kind: &'static str,
    pub qty: String,
    pub negative: bool,
    pub after: String,
    pub reference: String, // "Račun 17/POSL1/2" | "Narudžba #4" | note
    pub user: String,
}

/// Everything below the page heading — swapped in place by htmx after a
/// stock correction so the page keeps its scroll position (stat tiles, the
/// corrected row and the movement ledger all change at once).
#[derive(Template)]
#[template(path = "partials/inventory_main.html")]
struct MainFragment {
    rows: Vec<StockRow>,
    movements: Vec<MovementRow>,
    q: String,
    filter_id: String,
    product_filter_name: String,
    sku_count: i64,
    low_count: i64,
    stock_value: String,
    can_adjust: bool,
    low_only: bool,
}

#[derive(Template)]
#[template(path = "pages/inventory.html")]
struct InventoryPage {
    s: Session,
    active: &'static str,
    rows: Vec<StockRow>,
    movements: Vec<MovementRow>,
    q: String,
    filter_id: String,
    product_filter_name: String,
    sku_count: i64,
    low_count: i64,
    stock_value: String,
    can_adjust: bool,
    low_only: bool,
}

#[derive(Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub product_id: Option<i64>,
    /// Only rows below desired stock.
    #[serde(default)]
    pub low: bool,
}

fn kind_hr(kind: &str) -> &'static str {
    match kind {
        "sale" => "prodaja",
        "storno" => "storno",
        "delivery" => "isporuka",
        "adjustment" => "korekcija",
        "initial" => "početno",
        "transfer_out" => "prijenos −",
        "transfer_in" => "prijenos +",
        "inventory" => "inventura",
        _ => "?",
    }
}

async fn main_fragment(state: &AppState, s: &Session, q: ListQuery) -> AppResult<MainFragment> {
    let rows: Vec<(i64, String, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT p.id, p.name, op.stock, op.desired_stock,
                op.stock * COALESCE(pli.price, p.price)
         FROM office_products op
         JOIN products p ON p.id = op.product_id
         JOIN offices o ON o.id = op.office_id
         LEFT JOIN office_price_items pli ON pli.office_id = o.id AND pli.product_id = p.id
         WHERE op.office_id = $1 AND op.active AND p.active AND NOT p.is_service
           AND ($2 = '' OR p.name ILIKE '%' || $2 || '%' OR p.barcode = $2 OR EXISTS (SELECT 1 FROM product_codes pc WHERE pc.product_id = p.id AND pc.kind = 'unit' AND pc.code = $2))
           AND (NOT $3 OR (op.desired_stock > 0 AND op.stock < op.desired_stock))
         ORDER BY p.name LIMIT 500",
    )
    .bind(s.office_id)
    .bind(q.q.trim())
    .bind(q.low)
    .fetch_all(&state.pool)
    .await?;

    let sku_count = rows.len() as i64;
    let low_count = rows.iter().filter(|r| r.3 > Decimal::ZERO && r.2 < r.3).count() as i64;
    let stock_value: Decimal = rows.iter().map(|r| r.4).sum();

    let product_filter_name = match q.product_id {
        Some(pid) => rows
            .iter()
            .find(|r| r.0 == pid)
            .map(|r| r.1.clone())
            .unwrap_or_default(),
        None => String::new(),
    };

    let movements: Vec<(chrono::DateTime<chrono::Utc>, String, String, Decimal, Option<Decimal>, Option<String>, Option<i64>, Option<String>, String)> =
        sqlx::query_as(
            "SELECT m.created_at, p.name, m.kind::text, m.qty, m.stock_after,
                    i.display_number, m.order_id, u.display_name, m.note
             FROM stock_movements m
             JOIN products p ON p.id = m.product_id
             LEFT JOIN invoices i ON i.id = m.invoice_id
             LEFT JOIN users u ON u.id = m.user_id
             WHERE m.office_id = $1 AND NOT p.is_service
               AND ($2::bigint IS NULL OR m.product_id = $2)
             ORDER BY m.id DESC LIMIT 100",
        )
        .bind(s.office_id)
        .bind(q.product_id)
        .fetch_all(&state.pool)
        .await?;
    let movements = movements
        .into_iter()
        .map(|(at, product, kind, qty, after, inv, ord, user, note)| MovementRow {
            when: at.with_timezone(&Zagreb).format("%d.%m. %H:%M").to_string(),
            product,
            kind: kind_hr(&kind),
            qty: format!("{}{}", if qty > Decimal::ZERO { "+" } else { "" }, qty.normalize()),
            negative: qty < Decimal::ZERO,
            after: after.map(|v| v.normalize().to_string()).unwrap_or_default(),
            reference: match (inv, ord) {
                (Some(n), _) => format!("Račun {n}"),
                (None, Some(o)) => format!("Narudžba #{o}"),
                _ => note,
            },
            user: user.unwrap_or_default(),
        })
        .collect();

    Ok(MainFragment {
        low_only: q.low,
        can_adjust: s.role.can_sell() || s.role.can_manage_catalog(),
        rows: rows
            .into_iter()
            .map(|(id, name, stock, desired, value)| StockRow {
                product_id: id,
                name,
                low: desired > Decimal::ZERO && stock < desired,
                stock: stock.normalize().to_string(),
                desired: desired.normalize().to_string(),
                value: eur(value),
            })
            .collect(),
        movements,
        q: q.q,
        filter_id: q.product_id.map(|v| v.to_string()).unwrap_or_default(),
        product_filter_name,
        sku_count,
        low_count,
        stock_value: eur(stock_value),
    })
}

pub async fn overview(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<ListQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let MainFragment {
        rows,
        movements,
        q,
        filter_id,
        product_filter_name,
        sku_count,
        low_count,
        stock_value,
        can_adjust,
        low_only,
    } = main_fragment(&state, &s, q).await?;
    super::html(InventoryPage {
        s,
        active: "inventory",
        rows,
        movements,
        q,
        filter_id,
        product_filter_name,
        sku_count,
        low_count,
        stock_value,
        can_adjust,
        low_only,
    })
}

#[derive(Deserialize)]
pub struct DialogQuery {
    pub product_id: i64,
    /// Current search + movement filter, carried through the dialog so the
    /// re-rendered fragment keeps the user's context.
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub filter_id: String,
}

#[derive(Template)]
#[template(path = "partials/inventory_adjust_dialog.html")]
struct AdjustDialog {
    id: i64,
    name: String,
    unit: String,
    stock: String,
    q: String,
    filter_id: String,
}

/// The per-row "±" button — modal quick-correction form.
pub async fn adjust_dialog(
    State(state): State<AppState>,
    s: Session,
    Query(p): Query<DialogQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_manage_catalog())?;
    let row: Option<(String, String, Option<Decimal>)> = sqlx::query_as(
        "SELECT p.name, p.unit, op.stock
         FROM products p
         LEFT JOIN office_products op ON op.product_id = p.id AND op.office_id = $2
         WHERE p.id = $1 AND p.brand_id = $3 AND NOT p.is_service",
    )
    .bind(p.product_id)
    .bind(s.office_id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let (name, unit, stock) = row.ok_or(AppError::NotFound)?;
    super::html(AdjustDialog {
        id: p.product_id,
        name,
        unit,
        stock: stock.unwrap_or_default().normalize().to_string(),
        q: p.q,
        filter_id: p.filter_id,
    })
}

#[derive(Deserialize)]
pub struct AdjustForm {
    pub product_id: i64,
    /// Signed delta: "+5", "-2", "3,5"…
    pub delta: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub q: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub filter_id: Option<i64>,
}

/// Quick stock correction (breakage, count differences, internal use).
/// Returns the re-rendered main fragment + a toast; the dialog closes itself.
pub async fn adjust(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<AdjustForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell() || s.role.can_manage_catalog())?;
    let delta: Decimal = f
        .delta
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| AppError::Bad("Neispravna količina.".into()))?;
    if delta == Decimal::ZERO {
        return Err(AppError::Bad("Količina ne može biti nula.".into()));
    }
    let owned: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM products WHERE id = $1 AND brand_id = $2 AND NOT is_service")
            .bind(f.product_id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }
    let mut tx = state.pool.begin().await?;
    let (after,): (Decimal,) = sqlx::query_as(
        "INSERT INTO office_products (office_id, product_id, stock) VALUES ($1, $2, $3)
         ON CONFLICT (office_id, product_id)
         DO UPDATE SET stock = office_products.stock + EXCLUDED.stock, active = true
         RETURNING stock",
    )
    .bind(s.office_id)
    .bind(f.product_id)
    .bind(delta)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, note)
         VALUES ($1, $2, $3, 'adjustment', $4, $5, $6)",
    )
    .bind(s.office_id)
    .bind(f.product_id)
    .bind(s.sub)
    .bind(delta)
    .bind(after)
    .bind(f.note.trim())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let frag = main_fragment(&state, &s, ListQuery { q: f.q, product_id: f.filter_id, low: false }).await?;
    Ok((super::toast("Proknjiženo."), super::html(frag)?))
}

// ---------- learned scan codes (Inventura → Učenje) ----------

#[derive(Deserialize)]
pub struct CodeForm {
    pub code: String,
    pub product_id: i64,
    /// "box" (one scan = a full carton, `products.box_qty` pieces) or "unit".
    pub kind: String,
    /// Optional carton size to store on the product when linking a box code
    /// and the product has none yet.
    #[serde(default)]
    pub box_qty: String,
}

/// POST /inventory/code — link a scanned carton/piece code to an article.
/// A code already linked (to anything) is re-pointed: the last teach wins,
/// which is how a mistaken link gets fixed on the spot.
pub async fn code_link(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<CodeForm>,
) -> AppResult<axum::Json<serde_json::Value>> {
    s.require(s.role.can_sell() || s.role.can_manage_catalog())?;
    let code = f.code.trim();
    if code.len() < 3 || code.len() > 200 {
        return Err(AppError::Bad("Neispravan kod.".into()));
    }
    if f.kind != "box" && f.kind != "unit" {
        return Err(AppError::Bad("Neispravna vrsta koda.".into()));
    }
    let prod: Option<(String, Option<i32>, Option<String>)> =
        sqlx::query_as("SELECT name, box_qty, barcode FROM products WHERE id = $1 AND brand_id = $2 AND NOT is_service AND deleted_at IS NULL")
            .bind(f.product_id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    let Some((name, mut box_qty, barcode)) = prod else { return Err(AppError::NotFound) };
    let mut tx = state.pool.begin().await?;
    if f.kind == "box" {
        let wanted: Option<i32> = f.box_qty.trim().parse().ok().filter(|n: &i32| *n > 0);
        if let Some(n) = wanted {
            if box_qty != Some(n) {
                sqlx::query("UPDATE products SET box_qty = $2 WHERE id = $1").bind(f.product_id).bind(n).execute(&mut *tx).await?;
                box_qty = Some(n);
            }
        }
        if box_qty.is_none() {
            return Err(AppError::Bad("Upišite koliko komada ima u kutiji.".into()));
        }
    }
    // The product's own barcode is a unit code already — nothing to store.
    if f.kind == "unit" && barcode.as_deref() == Some(code) {
        tx.commit().await?;
        return Ok(axum::Json(serde_json::json!({ "ok": true, "kind": "unit", "product_id": f.product_id, "name": name, "primary": true })));
    }
    sqlx::query(
        "INSERT INTO product_codes (brand_id, product_id, code, kind, created_by)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (brand_id, code) DO UPDATE SET product_id = EXCLUDED.product_id, kind = EXCLUDED.kind,
             created_by = EXCLUDED.created_by, created_at = now()",
    )
    .bind(s.brand_id)
    .bind(f.product_id)
    .bind(code)
    .bind(&f.kind)
    .bind(s.sub)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(axum::Json(serde_json::json!({ "ok": true, "kind": f.kind, "product_id": f.product_id, "name": name, "box_qty": box_qty })))
}

#[derive(Deserialize)]
pub struct UnlinkForm {
    pub code: String,
}

/// POST /inventory/code/unlink — forget a learned code (never touches
/// `products.barcode`; that is edited in Proizvodi).
pub async fn code_unlink(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<UnlinkForm>,
) -> AppResult<axum::Json<serde_json::Value>> {
    s.require(s.role.can_sell() || s.role.can_manage_catalog())?;
    let n = sqlx::query("DELETE FROM product_codes WHERE brand_id = $1 AND code = $2")
        .bind(s.brand_id)
        .bind(f.code.trim())
        .execute(&state.pool)
        .await?
        .rows_affected();
    Ok(axum::Json(serde_json::json!({ "ok": n > 0 })))
}
