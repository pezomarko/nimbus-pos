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
    /// Operational alerts: (badge class "err"/"warn", text).
    alerts: Vec<(&'static str, String)>,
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

    let mut alerts: Vec<(&'static str, String)> = vec![];

    // Fiscal certificates: expired / expiring within 30 days (whole brand).
    let certs: Vec<(String, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
        "SELECT name, fiscal_cert_not_after FROM companies
         WHERE brand_id = $1 AND fiscal_env <> 'disabled' AND fiscal_cert_p12 IS NOT NULL",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    let now = chrono::Utc::now();
    for (name, not_after) in certs {
        if let Some(t) = not_after {
            if t < now {
                alerts.push(("err", format!("Fiskalni certifikat tvrtke {name} je ISTEKAO — fiskalizacija ne radi!")));
            } else if t < now + chrono::Duration::days(30) {
                let days = (t - now).num_days();
                alerts.push(("warn", format!("Fiskalni certifikat tvrtke {name} istječe za {days} dana — naručite novi na FINA-i.")));
            }
        }
    }

    // Invoices stuck without a JIR longer than 6 h (the legal window is 48 h).
    let stuck: Option<(i64, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT COUNT(*), MIN(i.issued_at) FROM invoices i
         JOIN companies c ON c.id = i.company_id
         WHERE c.brand_id = $1 AND i.jir IS NULL AND i.zki IS NOT NULL AND NOT i.is_b2b
           AND i.issued_at < now() - interval '6 hours'
         HAVING COUNT(*) > 0",
    )
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    if let Some((n, oldest)) = stuck {
        let hours = (now - oldest).num_hours();
        let class = if hours >= 36 { "err" } else { "warn" };
        alerts.push((class, format!(
            "{n} račun(a) bez JIR-a dulje od 6 h (najstariji {hours} h) — zakonski rok je 48 h. Provjerite internet/certifikat."
        )));
    }

    // Rejected eRačuni need a reaction (correction + re-issue).
    let (rejected,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM invoices i JOIN companies c ON c.id = i.company_id
         WHERE c.brand_id = $1 AND i.einvoice_status = 'Odbijen'",
    )
    .bind(s.brand_id)
    .fetch_one(&state.pool)
    .await?;
    if rejected > 0 {
        alerts.push(("err", format!("{rejected} eRačun(a) je ODBIJENO — otvorite račun i provjerite razlog.")));
    }

    // Poklon bonovi: settlements not locked / not paid / paid wrong.
    if s.role.can_view_reports() {
        alerts.extend(super::vouchers::alerts(&state.pool, s.brand_id).await);
    }

    // Blagajnički maksimum.
    let (cash_max,): (Decimal,) =
        sqlx::query_as("SELECT cash_max FROM companies WHERE id = $1")
            .bind(s.company_id)
            .fetch_one(&state.pool)
            .await?;
    if cash_max > Decimal::ZERO && cash > cash_max {
        alerts.push(("warn", format!(
            "Gotovina u blagajni ({} €) prelazi blagajnički maksimum ({} €) — položite utržak.",
            eur(cash),
            eur(cash_max)
        )));
    }

    super::html(Dashboard {
        s,
        active: "dashboard",
        today_total: eur(today_total.unwrap_or_default()),
        today_count,
        cash_in_drawer: eur(cash),
        unfiscalized,
        month_total: eur(month_total.unwrap_or_default()),
        alerts,
    })
}

#[derive(Template)]
#[template(path = "pages/offline.html")]
struct Offline {}

pub async fn offline() -> AppResult<Html<String>> {
    super::html(Offline {})
}
