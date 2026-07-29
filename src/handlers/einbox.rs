//! Ulazni eRačuni: obveza zaprimanja od 1.1.2026. za sve poslovne subjekte.
//! Lista se povlači s ePoslovanje računa svake tvrtke (API ključ po tvrtki)
//! i sprema u lokalni inbox; „Osvježi" dohvaća zadnjih 90 dana.

use askama::Template;
use axum::extract::State;
use axum::response::{Html, IntoResponse, Redirect};
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::AppResult;
use crate::AppState;

pub struct InboxRow {
    pub company: String,
    pub sender: String,
    pub sender_oib: String,
    pub number: String,
    pub issued: String,
    pub amount: String,
    pub status: String,
    pub fetched: String,
}

#[derive(Template)]
#[template(path = "pages/einbox.html")]
struct EinboxPage {
    s: Session,
    active: &'static str,
    rows: Vec<InboxRow>,
    error: String,
}

pub async fn list(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_view_reports() || s.role.can_admin_company())?;
    render(state, s, String::new()).await
}

async fn render(state: AppState, s: Session, error: String) -> AppResult<Html<String>> {
    let rows: Vec<(String, String, String, String, Option<chrono::NaiveDate>, Option<Decimal>, String, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as(
            "SELECT c.name, e.sender_name, e.sender_oib, e.doc_number, e.issued_on, e.amount,
                    e.status, e.fetched_at
             FROM einvoice_inbox e JOIN companies c ON c.id = e.company_id
             WHERE c.brand_id = $1
             ORDER BY e.issued_on DESC NULLS LAST, e.id DESC LIMIT 300",
        )
        .bind(s.brand_id)
        .fetch_all(&state.pool)
        .await?;
    let rows = rows
        .into_iter()
        .map(|(company, sender, sender_oib, number, issued, amount, status, fetched)| InboxRow {
            company,
            sender,
            sender_oib,
            number,
            issued: issued.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default(),
            amount: amount.map(eur).unwrap_or_default(),
            status,
            fetched: fetched.with_timezone(&Zagreb).format("%d.%m. %H:%M").to_string(),
        })
        .collect();
    super::html(EinboxPage { s, active: "einbox", rows, error })
}

/// Pull the last 90 days of incoming documents for every brand company that
/// has an ePoslovanje key configured.
pub async fn refresh(State(state): State<AppState>, s: Session) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_view_reports() || s.role.can_admin_company())?;
    let companies: Vec<(i64,)> =
        sqlx::query_as("SELECT id FROM companies WHERE brand_id = $1")
            .bind(s.brand_id)
            .fetch_all(&state.pool)
            .await?;
    let today = chrono::Utc::now().with_timezone(&Zagreb).date_naive();
    let from = today - chrono::Duration::days(90);
    let mut errors: Vec<String> = vec![];
    for (company_id,) in companies {
        let cfg = match crate::einvoice::resolve_config(&state.pool, &state.config, company_id).await {
            Ok(c) => c,
            Err(_) => continue, // no API key for this company — skip quietly
        };
        match crate::einvoice::fetch_incoming(&state.http, &cfg, from, today).await {
            Ok(docs) => {
                for d in docs {
                    sqlx::query(
                        "INSERT INTO einvoice_inbox (company_id, edoc_id, sender_name, sender_oib,
                                                     doc_number, issued_on, amount, status)
                         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
                         ON CONFLICT (company_id, edoc_id)
                         DO UPDATE SET status = EXCLUDED.status, fetched_at = now()",
                    )
                    .bind(company_id)
                    .bind(d.edoc_id)
                    .bind(&d.sender_name)
                    .bind(&d.sender_oib)
                    .bind(&d.doc_number)
                    .bind(d.issued_on)
                    .bind(d.amount)
                    .bind(&d.status)
                    .execute(&state.pool)
                    .await?;
                }
            }
            Err(e) => errors.push(e.to_string()),
        }
    }
    if errors.is_empty() {
        Ok(Redirect::to("/eracuni").into_response())
    } else {
        errors.dedup();
        render(state, s, errors.join(" · ")).await.map(IntoResponse::into_response)
    }
}
