//! Predujmovi (deposits / avansi / polozi).
//!
//! A deposit is money taken before the service (100 € at an extensions
//! consultation). Croatian VAT law taxes it when received (Zakon o PDV-u
//! čl. 30), so the till issues a normal fiscal receipt for it — the "račun za
//! predujam" — and the service receipt later shows the full service plus a
//! negative line "Predujam po rač. N od D" that references it. That keeps VAT
//! charged once and leaves both receipts standing; a storno of the deposit
//! receipt is a refund, never a way to "use" the deposit.
//!
//! The till does the whole thing on its own: the Predujam dialog takes the
//! money (customer required), and whenever that customer is on a later cart
//! of the same company the open deposit shows up as a checked toggle, exactly
//! like a poklon bon, and checkout writes the deduction line.
use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum_extra::extract::Form;
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;
use sqlx::{PgPool, Postgres, Transaction};

use crate::auth::Session;
use crate::domain::{eur, round2};
use crate::error::{AppError, AppResult};
use crate::AppState;

/// Default validity shown on the receipt and used by the open-deposits list to
/// flag stale ones (nothing expires automatically — the manager decides).
pub const DEFAULT_VALID_DAYS: i64 = 180;

/// Purposes offered in the till dialog (free text is allowed too).
pub const PURPOSES: &[&str] = &["Ekstenzije", "Svečana frizura", "Tretman", "Ostalo"];

/// Prefix of the deposit line on the deposit receipt: "Predujam – Ekstenzije".
pub fn sale_line_name(purpose: &str) -> String {
    let p = purpose.trim();
    if p.is_empty() { "Predujam".to_string() } else { format!("Predujam – {p}") }
}

fn fmt_date(t: DateTime<Utc>) -> String {
    t.with_timezone(&Zagreb).format("%d.%m.%Y.").to_string()
}

/// An open deposit as the cart sees it.
#[derive(Clone, Debug)]
pub struct OpenDeposit {
    pub id: i64,
    pub amount: Decimal,
    pub vat_rate: Decimal,
    pub purpose: String,
    /// Display number of the deposit receipt and its date — both go on the
    /// deduction line so the service receipt references the advance receipt.
    pub receipt: String,
    pub date: String,
    pub company_id: i64,
    pub company_name: String,
}

impl OpenDeposit {
    pub fn label(&self) -> String {
        let mut s = format!("{} € · rn. {} od {}", eur(self.amount), self.receipt, self.date);
        if !self.purpose.is_empty() {
            s.push_str(" · ");
            s.push_str(&self.purpose);
        }
        s
    }
    /// Name of the negative line on the service receipt.
    pub fn deduction_name(&self) -> String {
        format!("Predujam po rač. {} od {}", self.receipt, self.date)
    }
}

/// Open deposits of a customer, oldest first (consumed in that order).
pub async fn open_for_customer(pool: &PgPool, brand_id: i64, customer_id: i64) -> AppResult<Vec<OpenDeposit>> {
    let rows: Vec<(i64, Decimal, Decimal, String, String, DateTime<Utc>, i64, String)> = sqlx::query_as(
        "SELECT d.id, d.amount, d.vat_rate, d.purpose, i.display_number, i.issued_at, d.company_id, c.name
         FROM deposits d JOIN invoices i ON i.id = d.invoice_id JOIN companies c ON c.id = d.company_id
         WHERE d.brand_id = $1 AND d.customer_id = $2 AND d.status = 'open'
         ORDER BY d.id",
    )
    .bind(brand_id)
    .bind(customer_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, amount, vat_rate, purpose, receipt, at, company_id, company_name)| OpenDeposit {
            id,
            amount,
            vat_rate,
            purpose,
            receipt,
            date: fmt_date(at),
            company_id,
            company_name,
        })
        .collect())
}

/// Same, for the integration API (no brand scoping — the customer id is the key).
pub async fn open_for_customer_any(pool: &PgPool, customer_id: i64) -> AppResult<Vec<OpenDeposit>> {
    let (brand_id,): (i64,) = sqlx::query_as("SELECT brand_id FROM customers WHERE id = $1")
        .bind(customer_id)
        .fetch_one(pool)
        .await?;
    open_for_customer(pool, brand_id, customer_id).await
}

/// Plan of how open deposits cover a cart total: (deposit, amount used).
/// Deposits of other companies never apply (the advance was taxed by the
/// issuing company; only its own receipt may deduct it).
pub fn plan(deposits: &[OpenDeposit], company_id: i64, total: Decimal) -> Vec<(OpenDeposit, Decimal)> {
    let mut left = total;
    let mut out = vec![];
    for d in deposits.iter().filter(|d| d.company_id == company_id) {
        if left <= Decimal::ZERO {
            break;
        }
        let use_amt = round2(d.amount.min(left));
        if use_amt > Decimal::ZERO {
            left -= use_amt;
            out.push((d.clone(), use_amt));
        }
    }
    out
}

/// Record a deposit sold on `invoice_id` (inside the sale's transaction) and
/// return its id so the receipt line can carry it.
#[allow(clippy::too_many_arguments)]
pub async fn create_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    s: &Session,
    customer_id: i64,
    invoice_id: i64,
    amount: Decimal,
    vat_rate: Decimal,
    purpose: &str,
) -> AppResult<i64> {
    let expires = (Utc::now() + chrono::Duration::days(DEFAULT_VALID_DAYS)).with_timezone(&Zagreb).date_naive();
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO deposits (brand_id, company_id, customer_id, invoice_id, amount, vat_rate, purpose, expires_on, created_by)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id",
    )
    .bind(s.brand_id)
    .bind(s.company_id)
    .bind(customer_id)
    .bind(invoice_id)
    .bind(amount)
    .bind(vat_rate)
    .bind(purpose.trim())
    .bind(expires)
    .bind(s.sub)
    .fetch_one(&mut **tx)
    .await?;
    Ok(id)
}

/// Apply one planned deposit to the service receipt `invoice_id`: writes the
/// negative deduction line and marks the deposit used. A partial use splits
/// the remainder into a fresh open deposit (same receipt, parent = this one).
/// Locks the row so two tills can't spend the same deposit.
pub async fn apply_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    s: &Session,
    d: &OpenDeposit,
    use_amt: Decimal,
    invoice_id: i64,
) -> AppResult<()> {
    let locked: Option<(Decimal,)> = sqlx::query_as(
        "SELECT amount FROM deposits WHERE id = $1 AND status = 'open' AND company_id = $2 FOR UPDATE",
    )
    .bind(d.id)
    .bind(s.company_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((amount,)) = locked else {
        return Err(AppError::Bad(format!("Predujam {} više nije raspoloživ (iskorišten na drugoj blagajni?).", d.receipt)));
    };
    if use_amt <= Decimal::ZERO || use_amt > amount {
        return Err(AppError::Bad("Neispravan iznos predujma.".into()));
    }
    let rest = round2(amount - use_amt);
    sqlx::query(
        "UPDATE deposits SET status = 'used', amount = $2, used_invoice_id = $3, used_at = now(), closed_by = $4
         WHERE id = $1",
    )
    .bind(d.id)
    .bind(use_amt)
    .bind(invoice_id)
    .bind(s.sub)
    .execute(&mut **tx)
    .await?;
    if rest > Decimal::ZERO {
        sqlx::query(
            "INSERT INTO deposits (brand_id, company_id, customer_id, invoice_id, amount, vat_rate, purpose, expires_on, created_by, parent_id)
             SELECT brand_id, company_id, customer_id, invoice_id, $2, vat_rate, purpose, expires_on, created_by, id
             FROM deposits WHERE id = $1",
        )
        .bind(d.id)
        .bind(rest)
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total, deposit_id)
         VALUES ($1, NULL, $2, 1, $3, 0, $4, $3, $5)",
    )
    .bind(invoice_id)
    .bind(d.deduction_name())
    .bind(-use_amt)
    .bind(d.vat_rate)
    .bind(d.id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Storno hook. Called inside the storno transaction before the reversal is
/// written. Deposit receipt → the deposit is refunded (refused when already
/// used: the service receipt references it). Service receipt that deducted a
/// deposit → the deposit opens again.
pub async fn on_storno_in_tx(tx: &mut Transaction<'_, Postgres>, s: &Session, invoice_id: i64) -> AppResult<()> {
    let used: Vec<(String,)> = sqlx::query_as(
        "SELECT COALESCE(i.display_number, '') FROM deposits d LEFT JOIN invoices i ON i.id = d.used_invoice_id
         WHERE d.invoice_id = $1 AND d.status = 'used'",
    )
    .bind(invoice_id)
    .fetch_all(&mut **tx)
    .await?;
    if let Some((num,)) = used.first() {
        return Err(AppError::Bad(format!(
            "Predujam s ovog računa već je odbijen na računu {num} — storno nije moguć. Vratiti novac možete samo stornom tog računa."
        )));
    }
    sqlx::query(
        "UPDATE deposits SET status = 'refunded', closed_by = $2, closed_note = 'storno računa za predujam'
         WHERE invoice_id = $1 AND status = 'open'",
    )
    .bind(invoice_id)
    .bind(s.sub)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE deposits SET status = 'open', used_invoice_id = NULL, used_at = NULL, closed_by = NULL,
                closed_note = 'ponovno otvoren: storno računa usluge'
         WHERE used_invoice_id = $1 AND status = 'used'",
    )
    .bind(invoice_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Deposits sold on this receipt ("RAČUN ZA PREDUJAM" header) — amounts
/// summed, for the receipt note.
pub async fn sold_on_invoice(pool: &PgPool, invoice_id: i64) -> AppResult<Option<Decimal>> {
    let (sum,): (Option<Decimal>,) =
        sqlx::query_as("SELECT SUM(amount) FROM deposits WHERE invoice_id = $1 AND parent_id IS NULL")
            .bind(invoice_id)
            .fetch_one(pool)
            .await?;
    Ok(sum)
}

pub fn status_hr(s: &str) -> &'static str {
    match s {
        "open" => "otvoren",
        "used" => "iskorišten",
        "forfeited" => "zadržan",
        "refunded" => "vraćen",
        _ => "?",
    }
}

// ---------- pages ----------

/// One row of the Predujmovi list / the customer page.
pub struct DepositRow {
    pub id: i64,
    pub customer_id: i64,
    pub customer: String,
    pub amount: String,
    pub purpose: String,
    pub company: String,
    pub invoice_id: i64,
    pub receipt: String,
    pub date: String,
    pub status: &'static str,
    pub status_code: String,
    /// "iskorišten 13.10.2026. na rn. 2275/PJIG/4" / "zadržan 1.11. — nije došla" / "vrijedi do …"
    pub detail: String,
    pub used_invoice_id: Option<i64>,
    pub stale: bool,
}

async fn load_rows(pool: &PgPool, brand_id: i64, customer_id: Option<i64>, show_closed: bool) -> AppResult<Vec<DepositRow>> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(i64, i64, String, Decimal, String, String, i64, String, DateTime<Utc>, String, Option<i64>, Option<String>, Option<DateTime<Utc>>, String, Option<NaiveDate>)> = sqlx::query_as(
        "SELECT d.id, d.customer_id, cu.name, d.amount, d.purpose, c.name, d.invoice_id, i.display_number, i.issued_at,
                d.status, d.used_invoice_id, ui.display_number, d.used_at, d.closed_note, d.expires_on
         FROM deposits d
         JOIN customers cu ON cu.id = d.customer_id
         JOIN companies c ON c.id = d.company_id
         JOIN invoices i ON i.id = d.invoice_id
         LEFT JOIN invoices ui ON ui.id = d.used_invoice_id
         WHERE d.brand_id = $1
           AND ($2::bigint IS NULL OR d.customer_id = $2)
           AND (d.status = 'open' OR ($3 AND COALESCE(d.used_at, i.issued_at) > now() - interval '180 days'))
         ORDER BY (d.status = 'open') DESC, d.id DESC
         LIMIT 300",
    )
    .bind(brand_id)
    .bind(customer_id)
    .bind(show_closed)
    .fetch_all(pool)
    .await?;
    let today = Utc::now().with_timezone(&Zagreb).date_naive();
    Ok(rows
        .into_iter()
        .map(|(id, customer_id, customer, amount, purpose, company, invoice_id, receipt, at, status, used_invoice_id, used_num, used_at, note, expires)| {
            let detail = match status.as_str() {
                "used" => format!(
                    "iskorišten {} na rn. {}",
                    used_at.map(fmt_date).unwrap_or_default(),
                    used_num.unwrap_or_default()
                ),
                "forfeited" => format!("zadržan{}", if note.is_empty() { String::new() } else { format!(" — {note}") }),
                "refunded" => format!("vraćen{}", if note.is_empty() { String::new() } else { format!(" — {note}") }),
                _ => expires.map(|e| format!("vrijedi do {}", e.format("%d.%m.%Y."))).unwrap_or_default(),
            };
            DepositRow {
                id,
                customer_id,
                customer,
                amount: eur(amount),
                purpose,
                company,
                invoice_id,
                receipt,
                date: fmt_date(at),
                status: status_hr(&status),
                stale: status == "open" && expires.map(|e| e < today).unwrap_or(false),
                status_code: status,
                detail,
                used_invoice_id,
            }
        })
        .collect())
}

/// Rows for the customer page (open first, closed ones of the last 180 days).
pub async fn customer_rows(pool: &PgPool, brand_id: i64, customer_id: i64) -> AppResult<Vec<DepositRow>> {
    load_rows(pool, brand_id, Some(customer_id), true).await
}

#[derive(Template)]
#[template(path = "pages/deposits.html")]
struct DepositsPage {
    s: Session,
    active: &'static str,
    rows: Vec<DepositRow>,
    show_closed: bool,
    open_total: String,
    open_n: usize,
}

#[derive(Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub show: String,
}

/// `/predujmovi` — every open deposit of the brand (who still owes us a visit),
/// stale ones flagged; closed ones on request.
pub async fn list(State(state): State<AppState>, s: Session, Query(q): Query<ListQuery>) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let show_closed = q.show == "all";
    let rows = load_rows(&state.pool, s.brand_id, None, show_closed).await?;
    let (open_total,): (Option<Decimal>,) =
        sqlx::query_as("SELECT SUM(amount) FROM deposits WHERE brand_id = $1 AND status = 'open'")
            .bind(s.brand_id)
            .fetch_one(&state.pool)
            .await?;
    let open_n = rows.iter().filter(|r| r.status_code == "open").count();
    super::html(DepositsPage {
        s,
        active: "deposits",
        rows,
        show_closed,
        open_total: eur(open_total.unwrap_or_default()),
        open_n,
    })
}

#[derive(Deserialize)]
pub struct CloseForm {
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub back: String,
}

/// Zadrži: the customer never came — the deposit stays our revenue (the
/// deposit receipt already stands), the row just stops being open.
pub async fn forfeit(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<CloseForm>,
) -> AppResult<Response> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let n = sqlx::query(
        "UPDATE deposits SET status = 'forfeited', closed_by = $3, closed_note = $4, used_at = now()
         WHERE id = $1 AND brand_id = $2 AND status = 'open'",
    )
    .bind(id)
    .bind(s.brand_id)
    .bind(s.sub)
    .bind(f.note.trim())
    .execute(&state.pool)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(AppError::Bad("Predujam nije otvoren.".into()));
    }
    let back = if f.back.starts_with('/') { f.back } else { "/predujmovi".to_string() };
    Ok(Redirect::to(&back).into_response())
}

/// Reopen a forfeited deposit (the customer did show up after all).
pub async fn reopen(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<CloseForm>) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let n = sqlx::query(
        "UPDATE deposits SET status = 'open', closed_by = NULL, closed_note = '', used_at = NULL
         WHERE id = $1 AND brand_id = $2 AND status = 'forfeited'",
    )
    .bind(id)
    .bind(s.brand_id)
    .execute(&state.pool)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(AppError::Bad("Predujam nije zadržan pa se ne može ponovno otvoriti.".into()));
    }
    let back = if f.back.starts_with('/') { f.back } else { "/predujmovi".to_string() };
    Ok(Redirect::to(&back).into_response())
}
