//! Web narudžbe — paid pickup orders from studiomarcela.hr/shop, registered by
//! the shop API. The salon hands the goods over here ("Preuzeto": books the
//! stock movement, releases the reservation) or cancels (releases only; the
//! refund is done in Stripe by hand).

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use chrono::{DateTime, Utc};
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::AppState;

pub struct LineView {
    pub name: String,
    pub qty: i64,
    pub at_office: bool,
}

pub struct OrderView {
    pub id: i64,
    pub order_ref: String,
    pub status: String,
    pub status_hr: &'static str,
    pub created: String,
    pub office: String,
    pub customer: String,
    pub phone: String,
    pub email: String,
    pub note: String,
    pub total: String,
    pub transfer_needed: bool,
    pub lines: Vec<LineView>,
    pub picked_up: String,
    /// Reservation-slip state ("listić ispisan …", "čeka ispis na tabletu", …).
    pub slip: String,
    /// Print controls for this register's printer (empty for browser mode).
    pub buttons: String,
    /// The row a scanned QR / `?ref=` points at.
    pub hl: bool,
}

#[derive(Template)]
#[template(path = "pages/web_orders.html")]
struct PageTmpl {
    s: Session,
    active: &'static str,
    office: String,
    offices: Vec<(i64, String)>,
    show: String,
    open: Vec<OrderView>,
    done: Vec<OrderView>,
    /// Order code looked up via `?ref=` (scanned slip QR or typed).
    hl: String,
    not_found: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ListQuery {
    /// "" = my office, "all" = every office of the brand, else an office id.
    pub office: String,
    /// "" = open, "done" = handed over / cancelled (last 60 days).
    pub show: String,
    /// Order code (or the slip's QR URL) to jump to — all offices, highlighted.
    #[serde(rename = "ref")]
    pub r#ref: String,
}

/// "SM260922-K7QX" out of whatever was scanned or typed (a slip QR carries
/// the full https://…/web-narudzbe?ref=SM… URL).
fn extract_ref(raw: &str) -> String {
    let raw = raw.trim();
    let tail = raw.rsplit(|c| c == '=' || c == '/').next().unwrap_or(raw);
    tail.trim().to_uppercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(20).collect()
}

fn status_hr(s: &str) -> &'static str {
    match s {
        "paid" => "čeka preuzimanje",
        "picked_up" => "preuzeto",
        "cancelled" => "otkazano",
        _ => s_static(s),
    }
}
fn s_static(_s: &str) -> &'static str {
    "—"
}

fn fmt_dt(t: DateTime<Utc>) -> String {
    t.with_timezone(&Zagreb).format("%d.%m.%Y. %H:%M").to_string()
}

type Row = (i64, String, String, DateTime<Utc>, String, String, String, String, String, Decimal, bool, Value, Option<DateTime<Utc>>);

fn view(r: Row) -> OrderView {
    let (id, order_ref, status, created, office, customer, phone, email, note, total, transfer_needed, items, picked) = r;
    let lines = items
        .as_array()
        .map(|a| {
            a.iter()
                .map(|l| LineView {
                    name: l["name"].as_str().unwrap_or("").to_string(),
                    qty: l["qty"].as_i64().unwrap_or(0),
                    at_office: l["atOffice"].as_bool().unwrap_or(true),
                })
                .collect()
        })
        .unwrap_or_default();
    OrderView {
        id,
        order_ref,
        status_hr: status_hr(&status),
        status,
        created: fmt_dt(created),
        office,
        customer,
        phone,
        email,
        note,
        total: eur(total),
        transfer_needed,
        lines,
        picked_up: picked.map(fmt_dt).unwrap_or_default(),
        slip: String::new(),
        buttons: String::new(),
        hl: false,
    }
}

const SELECT: &str = "SELECT w.id, w.order_ref, w.status, w.created_at, o.name, w.customer_name, w.customer_phone, w.customer_email,
                             w.note, w.total, w.transfer_needed, w.items, COALESCE(w.picked_up_at, w.cancelled_at)
                      FROM web_orders w JOIN offices o ON o.id = w.office_id
                      WHERE w.brand_id = $1 AND ($2::bigint IS NULL OR w.office_id = $2)";

pub async fn list(State(state): State<AppState>, s: Session, Query(q): Query<ListQuery>) -> AppResult<axum::response::Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let hl = extract_ref(&q.r#ref);
    // A scanned code: look everywhere, including handed-over orders.
    let (office_q, show_q) = if hl.is_empty() { (q.office.clone(), q.show.clone()) } else { ("all".to_string(), "done".to_string()) };
    let office_filter: Option<i64> = match office_q.as_str() {
        "all" => None,
        "" => Some(s.office_id),
        v => v.parse().ok(),
    };
    let offices: Vec<(i64, String)> = sqlx::query_as(
        "SELECT o.id, o.name FROM offices o JOIN companies c ON c.id = o.company_id
         WHERE c.brand_id = $1 AND o.active AND NOT o.is_warehouse ORDER BY o.name",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    let open: Vec<Row> = sqlx::query_as(&format!("{SELECT} AND w.status = 'paid' ORDER BY w.created_at"))
        .bind(s.brand_id)
        .bind(office_filter)
        .fetch_all(&state.pool)
        .await?;
    let done: Vec<Row> = if show_q == "done" {
        sqlx::query_as(&format!(
            "{SELECT} AND w.status <> 'paid' AND w.created_at > now() - interval '60 days' ORDER BY w.created_at DESC"
        ))
        .bind(s.brand_id)
        .bind(office_filter)
        .fetch_all(&state.pool)
        .await?
    } else {
        vec![]
    };
    let mut open: Vec<OrderView> = open.into_iter().map(view).collect();
    let mut done: Vec<OrderView> = done.into_iter().map(view).collect();
    // Slip state + print controls for the open rows.
    let ids: Vec<i64> = open.iter().map(|w| w.id).collect();
    let slips = super::print_queue::slip_status(&state.pool, &ids).await.unwrap_or_default();
    let pcfg = if s.role.can_sell() { super::print::load_printer(&state.pool, s.register_id).await.ok() } else { None };
    for w in open.iter_mut() {
        w.slip = slips.get(&w.id).cloned().unwrap_or_default();
        if let Some(cfg) = &pcfg {
            if let Ok(row) = super::print_queue::load_slip(&state, s.brand_id, w.id, false).await {
                w.buttons = super::print_queue::order_buttons(&state, &s, cfg, w.id, &row.slip).await.unwrap_or_default();
            }
        }
    }
    let mut found = false;
    if !hl.is_empty() {
        for w in open.iter_mut().chain(done.iter_mut()) {
            w.hl = w.order_ref.eq_ignore_ascii_case(&hl);
            found |= w.hl;
        }
    }
    super::html(PageTmpl {
        s,
        active: "web_orders",
        office: office_q,
        offices,
        show: show_q,
        open,
        done,
        not_found: !hl.is_empty() && !found,
        hl,
    })
}

/// Paid web orders waiting at an office (dashboard alert).
pub async fn open_count(pool: &PgPool, office_id: i64) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM web_orders WHERE office_id = $1 AND status = 'paid'")
        .bind(office_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0)
}

async fn lock_order(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, brand_id: i64, id: i64) -> AppResult<(String, i64, String, Value)> {
    let row: Option<(String, i64, String, Value)> =
        sqlx::query_as("SELECT status, office_id, order_ref, items FROM web_orders WHERE id = $1 AND brand_id = $2 FOR UPDATE")
            .bind(id)
            .bind(brand_id)
            .fetch_optional(&mut **tx)
            .await?;
    row.ok_or(AppError::NotFound)
}

fn lines_of(items: &Value) -> Vec<(i64, Decimal)> {
    items
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| Some((l["productId"].as_i64()?, Decimal::from(l["qty"].as_i64()?))))
                .collect()
        })
        .unwrap_or_default()
}

/// Hand-over: stock −qty at the pickup office (movement 'sale', no invoice
/// yet — the fiscal receipt for web sales is a separate step), reservation released.
pub async fn pickup_inner(pool: &PgPool, brand_id: i64, id: i64, user_id: Option<i64>) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    let (status, office_id, order_ref, items) = lock_order(&mut tx, brand_id, id).await?;
    if status != "paid" {
        return Err(AppError::Bad("Narudžba nije u statusu čekanja.".into()));
    }
    for (product_id, qty) in lines_of(&items) {
        let (after,): (Decimal,) = sqlx::query_as(
            "INSERT INTO office_products (office_id, product_id, stock, reserved, active) VALUES ($1, $2, 0, 0, true)
             ON CONFLICT (office_id, product_id) DO UPDATE
                SET stock = office_products.stock - $3, reserved = GREATEST(office_products.reserved - $3, 0)
             RETURNING stock",
        )
        .bind(office_id)
        .bind(product_id)
        .bind(qty)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, note)
             VALUES ($1, $2, $3, 'sale', $4, $5, $6)",
        )
        .bind(office_id)
        .bind(product_id)
        .bind(user_id)
        .bind(-qty)
        .bind(after)
        .bind(format!("web narudžba {order_ref}"))
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE web_orders SET status = 'picked_up', picked_up_at = now(), picked_up_by = $2 WHERE id = $1")
        .bind(id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Cancel: reservation released, nothing else moves.
pub async fn cancel_inner(pool: &PgPool, id: i64) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    let row: Option<(String, i64, Value)> = sqlx::query_as("SELECT status, office_id, items FROM web_orders WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((status, office_id, items)) = row else { return Err(AppError::NotFound) };
    if status != "paid" {
        return Err(AppError::Bad("Narudžba nije u statusu čekanja.".into()));
    }
    for (product_id, qty) in lines_of(&items) {
        sqlx::query("UPDATE office_products SET reserved = GREATEST(reserved - $3, 0) WHERE office_id = $1 AND product_id = $2")
            .bind(office_id)
            .bind(product_id)
            .bind(qty)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("UPDATE web_orders SET status = 'cancelled', cancelled_at = now() WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct BackForm {
    pub office: String,
}

pub async fn pickup(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<BackForm>) -> AppResult<Response> {
    s.require(s.role.can_sell())?;
    pickup_inner(&state.pool, s.brand_id, id, Some(s.sub)).await?;
    Ok(Redirect::to(&format!("/web-narudzbe?office={}", f.office)).into_response())
}

pub async fn cancel(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<BackForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    // brand check
    let (office_id, order_ref) = lock_check(&state.pool, s.brand_id, id).await?;
    cancel_inner(&state.pool, id).await?;
    super::print_queue::on_order_cancelled(&state.pool, office_id, id, &order_ref).await?;
    Ok(Redirect::to(&format!("/web-narudzbe?office={}&show=done", f.office)).into_response())
}

async fn lock_check(pool: &PgPool, brand_id: i64, id: i64) -> AppResult<(i64, String)> {
    let ok: Option<(i64, String)> = sqlx::query_as("SELECT office_id, order_ref FROM web_orders WHERE id = $1 AND brand_id = $2")
        .bind(id)
        .bind(brand_id)
        .fetch_optional(pool)
        .await?;
    ok.ok_or(AppError::NotFound)
}
