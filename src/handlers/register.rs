use askama::Template;
use axum::extract::State;
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;
use sqlx::PgPool;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::AppState;

/// Cash currently in the drawer: all movements ever (opening floats, in/out,
/// payouts are negative) plus cash sales since the last payout marker.
pub async fn current_cash(pool: &PgPool, register_id: i64) -> AppResult<Decimal> {
    let (movements,): (Option<Decimal>,) = sqlx::query_as(
        "SELECT SUM(CASE kind WHEN 'cash_out' THEN -amount WHEN 'payout' THEN -amount ELSE amount END)
         FROM register_movements WHERE register_id = $1",
    )
    .bind(register_id)
    .fetch_one(pool)
    .await?;
    let (cash_sales,): (Option<Decimal>,) = sqlx::query_as(
        "SELECT SUM(i.total) FROM invoices i
         WHERE i.register_id = $1 AND i.payment_method = 'cash'
           AND i.issued_at > COALESCE(
               (SELECT MAX(m.created_at) FROM register_movements m
                WHERE m.register_id = $1 AND m.kind = 'payout'), '-infinity')",
    )
    .bind(register_id)
    .fetch_one(pool)
    .await?;
    Ok(movements.unwrap_or_default() + cash_sales.unwrap_or_default())
}

#[derive(Template)]
#[template(path = "pages/register.html")]
struct RegisterPage {
    s: Session,
    active: &'static str,
    cash: String,
    /// Blagajnički maksimum exceeded — deposit the surplus.
    over_max: bool,
    cash_max: String,
    today_by_payment: Vec<(String, String, i64)>,
    today_total: String,
    /// Napojnice danas (izvan utrška): (način, iznos).
    tips_today: Vec<(String, String)>,
    movements: Vec<(String, String, String, String, String)>, // when, kind, amount, note, user
    can_payout: bool,
    print_html: String,
}

pub async fn state(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    let cash = current_cash(&state.pool, s.register_id).await?;
    let (cash_max,): (Decimal,) =
        sqlx::query_as("SELECT cash_max FROM companies WHERE id = $1")
            .bind(s.company_id)
            .fetch_one(&state.pool)
            .await?;

    let tip_rows: Vec<(crate::domain::PaymentMethod, Option<Decimal>)> = sqlx::query_as(
        "SELECT COALESCE(tip_method, payment_method), SUM(tip_amount) FROM invoices
         WHERE register_id = $1 AND issued_at::date = CURRENT_DATE AND tip_amount <> 0
         GROUP BY 1",
    )
    .bind(s.register_id)
    .fetch_all(&state.pool)
    .await?;
    let tips_today = tip_rows
        .into_iter()
        .map(|(p, sum)| (p.label().to_string(), eur(sum.unwrap_or_default())))
        .collect();

    let rows: Vec<(crate::domain::PaymentMethod, Option<Decimal>, i64)> = sqlx::query_as(
        "SELECT payment_method, SUM(total), COUNT(*) FROM invoices
         WHERE register_id = $1 AND issued_at::date = CURRENT_DATE
         GROUP BY payment_method ORDER BY payment_method",
    )
    .bind(s.register_id)
    .fetch_all(&state.pool)
    .await?;
    let today_total: Decimal = rows.iter().filter_map(|r| r.1).sum();
    let today_by_payment = rows
        .into_iter()
        .map(|(p, sum, n)| (p.label().to_string(), eur(sum.unwrap_or_default()), n))
        .collect();

    let movements: Vec<(chrono::DateTime<chrono::Utc>, String, Decimal, String, String)> =
        sqlx::query_as(
            "SELECT m.created_at, m.kind::text, m.amount, m.note, u.display_name
             FROM register_movements m JOIN users u ON u.id = m.user_id
             WHERE m.register_id = $1 ORDER BY m.id DESC LIMIT 30",
        )
        .bind(s.register_id)
        .fetch_all(&state.pool)
        .await?;
    let movements = movements
        .into_iter()
        .map(|(at, kind, amount, note, user)| {
            let kind_hr = match kind.as_str() {
                "opening_float" => "Polog",
                "cash_in" => "Uplata",
                "cash_out" => "Isplata",
                "payout" => "Predaja utrška",
                _ => "?",
            };
            (
                at.with_timezone(&Zagreb).format("%d.%m. %H:%M").to_string(),
                kind_hr.to_string(),
                eur(amount),
                note,
                user,
            )
        })
        .collect();

    let can_payout = s.role.can_view_reports() || s.role.can_sell();
    let print_html = super::print::buttons_for_register(&state, &s).await?;
    super::html(RegisterPage {
        s,
        active: "register",
        over_max: cash_max > Decimal::ZERO && cash > cash_max,
        cash_max: eur(cash_max),
        cash: eur(cash),
        today_by_payment,
        today_total: eur(today_total),
        tips_today,
        movements,
        can_payout,
        print_html,
    })
}

#[derive(Deserialize)]
pub struct MovementForm {
    pub kind: String,
    pub amount: String,
    #[serde(default)]
    pub note: String,
}

pub async fn add_movement(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<MovementForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let amount: Decimal = f
        .amount
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| AppError::Bad("Neispravan iznos.".into()))?;
    if amount <= Decimal::ZERO {
        return Err(AppError::Bad("Iznos mora biti veći od nule.".into()));
    }
    if !matches!(f.kind.as_str(), "opening_float" | "cash_in" | "cash_out" | "payout") {
        return Err(AppError::Bad("Nepoznata vrsta knjiženja.".into()));
    }
    sqlx::query(
        "INSERT INTO register_movements (register_id, user_id, kind, amount, note)
         VALUES ($1, $2, $3::movement_kind, $4, $5)",
    )
    .bind(s.register_id)
    .bind(s.sub)
    .bind(&f.kind)
    .bind(amount)
    .bind(f.note.trim())
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to("/register"))
}
