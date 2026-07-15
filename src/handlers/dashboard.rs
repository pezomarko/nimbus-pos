use askama::Template;
use axum::extract::State;
use axum::response::Html;
use rust_decimal::Decimal;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::AppResult;
use crate::AppState;

#[derive(Template)]
#[template(path = "pages/dashboard.html")]
struct Dashboard {
    s: Session,
    active: &'static str,
    today_total: String,
    today_count: i64,
    cash_in_drawer: String,
    unfiscalized: i64,
    month_total: String,
}

pub async fn index(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    let (today_total, today_count): (Option<Decimal>, i64) = sqlx::query_as(
        "SELECT SUM(total), COUNT(*) FROM invoices
         WHERE office_id = $1 AND issued_at::date = CURRENT_DATE AND reversal_of IS NULL",
    )
    .bind(s.office_id)
    .fetch_one(&state.pool)
    .await?;

    let (month_total,): (Option<Decimal>,) = sqlx::query_as(
        "SELECT SUM(total) FROM invoices
         WHERE office_id = $1 AND date_trunc('month', issued_at) = date_trunc('month', now())",
    )
    .bind(s.office_id)
    .fetch_one(&state.pool)
    .await?;

    let cash = super::register::current_cash(&state.pool, s.register_id).await?;

    let (unfiscalized,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM invoices WHERE office_id = $1 AND jir IS NULL AND zki IS NOT NULL",
    )
    .bind(s.office_id)
    .fetch_one(&state.pool)
    .await?;

    super::html(Dashboard {
        s,
        active: "dashboard",
        today_total: eur(today_total.unwrap_or_default()),
        today_count,
        cash_in_drawer: eur(cash),
        unfiscalized,
        month_total: eur(month_total.unwrap_or_default()),
    })
}

#[derive(Template)]
#[template(path = "pages/offline.html")]
struct Offline {}

pub async fn offline() -> AppResult<Html<String>> {
    super::html(Offline {})
}
