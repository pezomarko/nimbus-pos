//! Web narudžbe — paid pickup orders from studiomarcela.hr/shop, registered by
//! the shop API. The fiscal receipt is issued automatically at payment
//! (`issue_invoice`: the brand's online seller, its web register, system
//! operator; PDF e-mailed to the buyer). The salon hands the goods over here
//! ("Preuzeto": books the stock movement against that receipt, releases the
//! reservation) or cancels (releases the reservation and issues the storno;
//! the refund is done in Stripe by hand).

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

use crate::auth::{Role, Session};
use crate::domain::{eur, round2, PaymentMethod};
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
    /// Fiscal receipt (id, "12/WSHP/1") once issued.
    pub invoice: Option<(i64, String)>,
    /// Why the receipt could not be issued (empty = fine / not tried).
    pub invoice_error: String,
    /// The receipt was reversed (order cancelled).
    pub reversed: bool,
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

#[derive(sqlx::FromRow)]
struct Row {
    id: i64,
    order_ref: String,
    status: String,
    created_at: DateTime<Utc>,
    office: String,
    customer_name: String,
    customer_phone: String,
    customer_email: String,
    note: String,
    total: Decimal,
    transfer_needed: bool,
    items: Value,
    done_at: Option<DateTime<Utc>>,
    invoice_id: Option<i64>,
    invoice_number: Option<String>,
    invoice_error: Option<String>,
    reversed: bool,
}

fn view(r: Row) -> OrderView {
    let Row { id, order_ref, status, created_at: created, office, customer_name: customer, customer_phone: phone, customer_email: email, note, total, transfer_needed, items, done_at: picked, invoice_id, invoice_number, invoice_error, reversed } = r;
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
        invoice: invoice_id.zip(invoice_number),
        invoice_error: invoice_error.unwrap_or_default(),
        reversed,
    }
}

const SELECT: &str = "SELECT w.id, w.order_ref, w.status, w.created_at, o.name AS office, w.customer_name, w.customer_phone, w.customer_email,
                             w.note, w.total, w.transfer_needed, w.items, COALESCE(w.picked_up_at, w.cancelled_at) AS done_at,
                             w.invoice_id, i.display_number AS invoice_number, w.invoice_error,
                             EXISTS (SELECT 1 FROM invoices r WHERE r.reversal_of = w.invoice_id) AS reversed
                      FROM web_orders w JOIN offices o ON o.id = w.office_id
                      LEFT JOIN invoices i ON i.id = w.invoice_id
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

/// Hand-over: stock −qty at the pickup office (movement 'sale' against the
/// order's receipt, which was issued at payment), reservation released.
pub async fn pickup_inner(pool: &PgPool, brand_id: i64, id: i64, user_id: Option<i64>) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    let (status, office_id, order_ref, items) = lock_order(&mut tx, brand_id, id).await?;
    if status != "paid" {
        return Err(AppError::Bad("Narudžba nije u statusu čekanja.".into()));
    }
    let invoice_id: Option<i64> = sqlx::query_scalar("SELECT invoice_id FROM web_orders WHERE id = $1")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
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
            "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, note, invoice_id)
             VALUES ($1, $2, $3, 'sale', $4, $5, $6, $7)",
        )
        .bind(office_id)
        .bind(product_id)
        .bind(user_id)
        .bind(-qty)
        .bind(after)
        .bind(format!("web narudžba {order_ref}"))
        .bind(invoice_id)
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
    cancel_with_storno(&state, s.brand_id, id).await?;
    super::print_queue::on_order_cancelled(&state.pool, office_id, id, &order_ref).await?;
    Ok(Redirect::to(&format!("/web-narudzbe?office={}&show=done", f.office)).into_response())
}

/// „Izdaj račun” — retry for an order whose automatic receipt failed.
pub async fn issue(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<BackForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company() || s.role.can_view_reports())?;
    lock_check(&state.pool, s.brand_id, id).await?;
    issue_invoice(&state, s.brand_id, id).await?;
    Ok(Redirect::to(&format!("/web-narudzbe?office={}", f.office)).into_response())
}

/// Cancel the order and, when it has a receipt that is still standing, issue
/// its storno from the web register (the refund itself is done in Stripe).
pub async fn cancel_with_storno(state: &AppState, brand_id: i64, id: i64) -> AppResult<Option<(i64, String)>> {
    cancel_inner(&state.pool, id).await?;
    let standing: Option<(i64,)> = sqlx::query_as(
        "SELECT w.invoice_id FROM web_orders w
         WHERE w.id = $1 AND w.brand_id = $2 AND w.invoice_id IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM invoices r WHERE r.reversal_of = w.invoice_id)",
    )
    .bind(id)
    .bind(brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((invoice_id,)) = standing else { return Ok(None) };
    let Some(reg) = load_web_register(&state.pool, brand_id).await? else {
        tracing::error!(order = id, invoice = invoice_id, "web order cancelled but no web register to issue the storno from");
        return Ok(None);
    };
    let s = web_session(&reg);
    match super::invoices::storno_inner(state, &s, invoice_id).await {
        Ok((sid, num)) => {
            tracing::info!(order = id, invoice = invoice_id, storno = sid, "web order cancelled, storno {num} issued");
            Ok(Some((sid, num)))
        }
        Err(e) => {
            // The order is cancelled either way; the receipt page still offers
            // a manual storno (its web order is no longer "paid").
            tracing::error!(order = id, invoice = invoice_id, error = %e, "storno of the web order receipt failed");
            sqlx::query("UPDATE web_orders SET invoice_error = $2 WHERE id = $1")
                .bind(id)
                .bind(format!("storno nije izdan: {e}"))
                .execute(&state.pool)
                .await?;
            Ok(None)
        }
    }
}

// ---------------------------------------------------------------- receipt at payment

/// The brand's web register: the online seller company, its internet-sales
/// premises/device and the system operator. `None` = not configured
/// (brands.webshop_register_id / webshop_user_id).
pub struct WebRegister {
    pub brand_id: i64,
    pub brand_name: String,
    pub user_id: i64,
    pub user_name: String,
    pub register_id: i64,
    pub office_id: i64,
    pub office_name: String,
    pub company_id: i64,
    pub company_name: String,
    pub company_oib: String,
    pub premises_code: String,
    pub device_code: i32,
}

pub async fn load_web_register(pool: &PgPool, brand_id: i64) -> AppResult<Option<WebRegister>> {
    let row: Option<(String, i64, String, i64, i64, String, i64, String, String, String, i32)> = sqlx::query_as(
        "SELECT b.name, u.id, u.display_name, r.id, o.id, o.name, c.id, c.name, c.oib, o.premises_code, r.device_code
         FROM brands b
         JOIN users u ON u.id = b.webshop_user_id
         JOIN registers r ON r.id = b.webshop_register_id
         JOIN offices o ON o.id = r.office_id
         JOIN companies c ON c.id = o.company_id
         WHERE b.id = $1 AND r.active AND o.active",
    )
    .bind(brand_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(brand_name, user_id, user_name, register_id, office_id, office_name, company_id, company_name, oib, premises_code, device_code)| WebRegister {
        brand_id,
        brand_name,
        user_id,
        user_name,
        register_id,
        office_id,
        office_name,
        company_id,
        company_name,
        company_oib: oib.trim().to_string(),
        premises_code,
        device_code,
    }))
}

/// A till session for the web register, so the receipt code paths (storno,
/// voucher hooks) run as the system operator. OibOper = the seller's own OIB:
/// the rule for receipts issued without a human operator (internet sales).
pub fn web_session(r: &WebRegister) -> Session {
    Session {
        sub: r.user_id,
        name: r.user_name.clone(),
        role: Role::Cashier,
        brand_id: r.brand_id,
        brand_name: r.brand_name.clone(),
        company_id: r.company_id,
        company_name: r.company_name.clone(),
        office_id: r.office_id,
        office_name: r.office_name.clone(),
        register_id: r.register_id,
        oib: Some(r.company_oib.clone()),
        avatar_tone: 0,
        login_sub: 0,
        login_role: None,
        office_locked: true,
        epoch: 0,
        exp: Utc::now().timestamp() + 600,
        embedded: false,
    }
}

/// Receipt line of a web order, from the frozen `items` JSON + the product's VAT rate.
struct WebLine {
    product_id: i64,
    name: String,
    qty: Decimal,
    unit_price: Decimal,
    vat_rate: Decimal,
}

/// The customer on the receipt: the business for an R1 order (found by OIB
/// or created), else the buyer's own row.
async fn receipt_customer(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    brand_id: i64,
    buyer: Option<i64>,
    company: (&str, &str, &str),
) -> AppResult<Option<i64>> {
    let (name, oib, address) = company;
    let oib = oib.trim();
    if !crate::auth::is_oib(oib) || name.trim().is_empty() {
        return Ok(buyer);
    }
    let existing: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM customers WHERE brand_id = $1 AND oib = $2 AND active ORDER BY is_company DESC, id LIMIT 1",
    )
    .bind(brand_id)
    .bind(oib)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((id,)) = existing {
        return Ok(Some(id));
    }
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO customers (brand_id, name, oib, address, is_company, user_uuid, gdpr_consent_at)
         VALUES ($1, $2, $3, $4, true, gen_random_uuid()::text, now()) RETURNING id",
    )
    .bind(brand_id)
    .bind(name.trim())
    .bind(oib)
    .bind(address.trim())
    .fetch_one(&mut **tx)
    .await?;
    Ok(Some(id))
}

/// Issue the fiscal receipt of a paid web order (idempotent: returns the
/// existing receipt id). Card payment, the order's total, lines as frozen at
/// payment; ZKI before commit, CIS right away (the sweeper retries), then
/// the PDF goes to the buyer's e-mail. Failures are stored on the order
/// (`invoice_error`) and shown on Web narudžbe with a retry button.
pub async fn issue_invoice(state: &AppState, brand_id: i64, id: i64) -> AppResult<i64> {
    match issue_invoice_inner(state, brand_id, id).await {
        Ok(inv) => Ok(inv),
        Err(e) => {
            tracing::error!(order = id, error = %e, "web order receipt not issued");
            sqlx::query("UPDATE web_orders SET invoice_error = $2 WHERE id = $1 AND invoice_id IS NULL")
                .bind(id)
                .bind(e.to_string())
                .execute(&state.pool)
                .await?;
            Err(e)
        }
    }
}

async fn issue_invoice_inner(state: &AppState, brand_id: i64, id: i64) -> AppResult<i64> {
    let Some(reg) = load_web_register(&state.pool, brand_id).await? else {
        return Err(AppError::Bad(
            "Web blagajna nije postavljena (brands.webshop_register_id / webshop_user_id) — račun web prodaje se ne može izdati.".into(),
        ));
    };
    let s = web_session(&reg);
    let mut tx = state.pool.begin().await?;
    let row: Option<(String, Option<i64>, Option<i64>, Decimal, Value, String, String, String, String, String)> = sqlx::query_as(
        "SELECT status, invoice_id, customer_id, total, items, order_ref, customer_email, company_name, company_oib, company_address
         FROM web_orders WHERE id = $1 AND brand_id = $2 FOR UPDATE",
    )
    .bind(id)
    .bind(brand_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((status, existing, buyer, total, items, order_ref, email, co_name, co_oib, co_addr)) = row else {
        return Err(AppError::NotFound);
    };
    if let Some(inv) = existing {
        return Ok(inv);
    }
    if status != "paid" {
        return Err(AppError::Bad(format!("Narudžba {order_ref} nije plaćena/otvorena — račun se ne izdaje.")));
    }
    let mut lines: Vec<WebLine> = vec![];
    for l in items.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
        let product_id = l["productId"].as_i64().unwrap_or(0);
        let qty = Decimal::from(l["qty"].as_i64().unwrap_or(0));
        let unit = l["unitPrice"].as_f64().and_then(Decimal::from_f64_retain).map(round2).unwrap_or_default();
        if product_id <= 0 || qty <= Decimal::ZERO {
            continue;
        }
        let p: Option<(String, Decimal)> = sqlx::query_as("SELECT name, vat_rate FROM products WHERE id = $1")
            .bind(product_id)
            .fetch_optional(&mut *tx)
            .await?;
        let (pname, vat_rate) = p.unwrap_or((String::new(), Decimal::from(25)));
        let name = l["name"].as_str().filter(|n| !n.trim().is_empty()).map(str::to_string).unwrap_or(pname);
        lines.push(WebLine { product_id, name, qty, unit_price: unit, vat_rate });
    }
    if lines.is_empty() {
        return Err(AppError::Bad(format!("Narudžba {order_ref} nema stavki proizvoda.")));
    }
    let lines_sum: Decimal = lines.iter().map(|l| round2(l.unit_price * l.qty)).sum();
    let total = round2(total);
    if total <= Decimal::ZERO {
        return Err(AppError::Bad(format!("Narudžba {order_ref}: iznos {} nije valjan za račun.", eur(total))));
    }
    // Loyalty prices are already in the unit prices; anything left is an invoice-level discount.
    let discount_total = if lines_sum > total { round2(lines_sum - total) } else { Decimal::ZERO };
    let customer_id = receipt_customer(&mut tx, brand_id, buyer, (&co_name, &co_oib, &co_addr)).await?;

    let year = Utc::now().with_timezone(&Zagreb).format("%Y").to_string().parse::<i32>().unwrap_or(2026);
    let (number,): (i32,) = sqlx::query_as(
        "INSERT INTO invoice_counters (register_id, year, last_number) VALUES ($1, $2, 1)
         ON CONFLICT (register_id, year)
         DO UPDATE SET last_number = invoice_counters.last_number + 1
         RETURNING last_number",
    )
    .bind(reg.register_id)
    .bind(year)
    .fetch_one(&mut *tx)
    .await?;
    let display_number = format!("{number}/{}/{}", reg.premises_code, reg.device_code);
    let payment = PaymentMethod::Card;
    let (invoice_id,): (i64,) = sqlx::query_as(
        "INSERT INTO invoices (company_id, office_id, register_id, user_id, customer_id,
                               number, year, display_number, payment_method, total, discount_total, buyer_ref)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) RETURNING id",
    )
    .bind(reg.company_id)
    .bind(reg.office_id)
    .bind(reg.register_id)
    .bind(reg.user_id)
    .bind(customer_id)
    .bind(number)
    .bind(year)
    .bind(&display_number)
    .bind(payment)
    .bind(total)
    .bind(discount_total)
    .bind(format!("Web narudžba {order_ref}"))
    .fetch_one(&mut *tx)
    .await?;
    for l in &lines {
        sqlx::query(
            "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total)
             VALUES ($1,$2,$3,$4,$5,0,$6,$7)",
        )
        .bind(invoice_id)
        .bind(l.product_id)
        .bind(&l.name)
        .bind(l.qty)
        .bind(l.unit_price)
        .bind(l.vat_rate)
        .bind(round2(l.unit_price * l.qty))
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("UPDATE web_orders SET invoice_id = $2, invoice_error = NULL WHERE id = $1")
        .bind(id)
        .bind(invoice_id)
        .execute(&mut *tx)
        .await?;
    // ZKI before commit — the receipt must carry it even if CIS is down.
    let mut has_zki = false;
    match crate::fiscal::FiscalContext::load(&state.pool, reg.company_id).await {
        Ok(Some(ctx)) => {
            let (issued_at,): (DateTime<Utc>,) = sqlx::query_as("SELECT issued_at FROM invoices WHERE id = $1")
                .bind(invoice_id)
                .fetch_one(&mut *tx)
                .await?;
            let inv = crate::fiscal::FiscalInvoice {
                issued_at,
                number,
                premises_code: reg.premises_code.clone(),
                device_code: reg.device_code,
                total,
                vat_lines: vec![],
                payment,
                operator_oib: s.require_fiscal_oib()?,
                late_delivery: false,
            };
            let zki = crate::fiscal::compute_zki(&ctx, &inv)?;
            sqlx::query("UPDATE invoices SET zki = $2 WHERE id = $1")
                .bind(invoice_id)
                .bind(&zki)
                .execute(&mut *tx)
                .await?;
            has_zki = true;
        }
        Ok(None) => {}
        Err(e) => return Err(e),
    }
    tx.commit().await?;
    tracing::info!(order = id, invoice = invoice_id, number = %display_number, "web order receipt issued");
    if has_zki {
        if let Err(e) = crate::fiscal::fiscalize_stored_invoice(&state.pool, &state.http, invoice_id, false).await {
            tracing::warn!(invoice = invoice_id, error = %e, "web receipt: immediate fiscalization failed (sweeper retries)");
        }
    }
    // The buyer's copy — after the CIS round trip so the PDF carries the JIR.
    let email = email.trim();
    if !email.is_empty() && state.mailer.is_some() {
        match super::invoices::send_receipt_email(state, brand_id, invoice_id, email).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!(invoice = invoice_id, error = %e, "web receipt e-mail refused"),
            Err(e) => tracing::warn!(invoice = invoice_id, error = %e, "web receipt e-mail failed"),
        }
    }
    Ok(invoice_id)
}

async fn lock_check(pool: &PgPool, brand_id: i64, id: i64) -> AppResult<(i64, String)> {
    let ok: Option<(i64, String)> = sqlx::query_as("SELECT office_id, order_ref FROM web_orders WHERE id = $1 AND brand_id = $2")
        .bind(id)
        .bind(brand_id)
        .fetch_optional(pool)
        .await?;
    ok.ok_or(AppError::NotFound)
}
