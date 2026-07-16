use askama::Template;
use axum::extract::{Query, State};
use axum::response::Html;
use chrono::Datelike;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::AppResult;
use crate::AppState;

#[derive(Template)]
#[template(path = "pages/reports.html")]
struct ReportsPage {
    s: Session,
    active: &'static str,
    from: String,
    to: String,
    grand_total: String,
    grand_count: i64,
    by_day: Vec<(String, String, i64)>,
    by_company: Vec<(String, String, i64)>,
    by_office: Vec<(String, String, i64)>,
    by_payment: Vec<(String, String, i64)>,
    by_user: Vec<(String, String, i64)>,
    by_month: Vec<(String, String, i64)>,
}

#[derive(Deserialize)]
pub struct ReportQuery {
    pub from: Option<String>,
    pub to: Option<String>,
}

pub async fn overview(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<ReportQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_view_reports())?;
    let today = chrono::Utc::now().with_timezone(&Zagreb).date_naive();
    let from = q
        .from
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| today.with_day0(0).unwrap_or(today).to_string());
    let to = q.to.filter(|v| !v.is_empty()).unwrap_or_else(|| today.to_string());

    // All aggregations run over the same filtered set: company-wide, storno included
    // (reversals net out of totals, matching bookkeeping expectations).
    macro_rules! agg {
        ($label_expr:literal, $join:literal, $group:literal) => {
            sqlx::query_as::<_, (String, Option<Decimal>, i64)>(&format!(
                "SELECT {}, SUM(i.total), COUNT(*) FROM invoices i JOIN companies cx ON cx.id = i.company_id {}
                 WHERE cx.brand_id = $1 AND i.issued_at >= $2::date AND i.issued_at < ($3::date + 1)
                 GROUP BY {} ORDER BY 1 DESC",
                $label_expr, $join, $group
            ))
            .bind(s.brand_id)
            .bind(&from)
            .bind(&to)
            .fetch_all(&state.pool)
        };
    }

    let (grand_total, grand_count): (Option<Decimal>, i64) = sqlx::query_as(
        "SELECT SUM(i.total), COUNT(*) FROM invoices i JOIN companies cx ON cx.id = i.company_id
         WHERE cx.brand_id = $1 AND issued_at >= $2::date AND issued_at < ($3::date + 1)",
    )
    .bind(s.brand_id)
    .bind(&from)
    .bind(&to)
    .fetch_one(&state.pool)
    .await?;

    let by_day = agg!("to_char(i.issued_at AT TIME ZONE 'Europe/Zagreb', 'DD.MM.YYYY')", "", "1").await?;
    let by_month = agg!("to_char(i.issued_at AT TIME ZONE 'Europe/Zagreb', 'YYYY-MM')", "", "1").await?;
    let by_office = agg!("o.name", "JOIN offices o ON o.id = i.office_id", "o.name").await?;
    let by_company = agg!("cx.name", "", "cx.name").await?;
    let by_payment = agg!("i.payment_method::text", "", "1").await?;
    let by_user = agg!("u.display_name", "JOIN users u ON u.id = i.user_id", "u.display_name").await?;

    let fmt = |rows: Vec<(String, Option<Decimal>, i64)>| {
        rows.into_iter().map(|(k, v, n)| (k, eur(v.unwrap_or_default()), n)).collect::<Vec<_>>()
    };
    let by_payment = by_payment
        .into_iter()
        .map(|(k, v, n)| {
            let label = crate::domain::PaymentMethod::parse(&k).map(|p| p.label()).unwrap_or("?");
            (label.to_string(), eur(v.unwrap_or_default()), n)
        })
        .collect();

    super::html(ReportsPage {
        s,
        active: "reports",
        from,
        to,
        grand_total: eur(grand_total.unwrap_or_default()),
        grand_count,
        by_day: fmt(by_day),
        by_company: fmt(by_company),
        by_office: fmt(by_office),
        by_payment,
        by_user: fmt(by_user),
        by_month: fmt(by_month),
    })
}
