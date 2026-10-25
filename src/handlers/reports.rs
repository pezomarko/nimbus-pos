use askama::Template;
use axum::extract::{Query, State};
use axum::response::{Html, IntoResponse, Response};
use chrono::Datelike;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::{eur, round2, vat_split};
use crate::error::{AppError, AppResult};
use crate::AppState;

#[derive(Template)]
#[template(path = "pages/reports.html")]
struct ReportsPage {
    s: Session,
    active: &'static str,
    from: String,
    to: String,
    office: i64,
    offices: Vec<(i64, String)>,
    grand_total: String,
    grand_count: i64,
    avg: String,
    services_total: String,
    products_total: String,
    /// "predujmovi: primljeno X · odbijeno Y" or "" — shown under Usluge.
    deposits_note: String,
    tips_total: String,
    /// Change vs. the previous period of the same length ("" when no data).
    delta_total: String,
    delta_count: String,
    delta_up: bool,
    prev_label: String,
    /// Quick ranges: (label, from, to) — a chip is highlighted when it matches.
    presets: Vec<(&'static str, String, String)>,
    /// Default month for the Naplata B2B export (previous month, "YYYY-MM").
    naplata_month: String,
    /// Time series carry a 0–100 share of the period maximum for the bars.
    by_day: Vec<(String, String, i64, i64)>,
    by_month: Vec<(String, String, i64, i64)>,
    by_hour: Vec<(String, String, i64, i64)>,
    by_company: Vec<(String, String, i64)>,
    by_office: Vec<(String, String, i64)>,
    by_payment: Vec<(String, String, i64)>,
    /// name, invoices, services €, products €, total €, avg €
    by_user: Vec<(String, i64, String, String, String, String)>,
    /// name, cash tips €, card tips €, total tips €, receipts with a tip
    tips_by_user: Vec<(String, String, String, String, i64)>,
    top_services: Vec<(String, String, String)>,
    top_products: Vec<(String, String, String)>,
    qs: String,
}

#[derive(Deserialize)]
pub struct ReportQuery {
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default)]
    pub office: i64,
}

/// Scale each amount to the row maximum (0–100) for the in-table bars;
/// negative periods (net storno) get an empty bar.
fn with_bars(rows: Vec<(String, Decimal, i64)>) -> Vec<(String, String, i64, i64)> {
    use rust_decimal::prelude::ToPrimitive;
    let max = rows.iter().map(|r| r.1).max().unwrap_or_default();
    rows.into_iter()
        .map(|(k, v, n)| {
            let pct = if max > Decimal::ZERO {
                (v * Decimal::from(100) / max).to_i64().unwrap_or(0).clamp(0, 100)
            } else {
                0
            };
            (k, eur(v), n, pct)
        })
        .collect()
}

fn pct_delta(cur: Decimal, prev: Decimal) -> String {
    if prev.is_zero() {
        return String::new();
    }
    let d = round2((cur - prev) * Decimal::from(100) / prev);
    format!("{}{} %", if d >= Decimal::ZERO { "+" } else { "" }, d.normalize())
}

/// Shared WHERE for every aggregation (brand, Zagreb-local date range, optional office).
const W: &str = "cx.brand_id = $1 AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date BETWEEN $2::date AND $3::date
                 AND ($4::bigint = 0 OR i.office_id = $4::bigint)";

pub async fn overview(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<ReportQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_view_reports())?;
    let today = chrono::Utc::now().with_timezone(&Zagreb).date_naive();
    let month_start = today.with_day0(0).unwrap_or(today);
    let from = q
        .from
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| month_start.to_string());
    let to = q.to.filter(|v| !v.is_empty()).unwrap_or_else(|| today.to_string());
    let office = q.office;

    let week_start = today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64);
    let prev_month_end = month_start - chrono::Duration::days(1);
    let prev_month_start = prev_month_end.with_day0(0).unwrap_or(prev_month_end);
    let year_start = today.with_ordinal0(0).unwrap_or(today);
    let presets: Vec<(&'static str, String, String)> = vec![
        ("Danas", today.to_string(), today.to_string()),
        ("Jučer", (today - chrono::Duration::days(1)).to_string(), (today - chrono::Duration::days(1)).to_string()),
        ("Ovaj tjedan", week_start.to_string(), today.to_string()),
        ("Ovaj mjesec", month_start.to_string(), today.to_string()),
        ("Prošli mjesec", prev_month_start.to_string(), prev_month_end.to_string()),
        ("Ova godina", year_start.to_string(), today.to_string()),
    ];

    macro_rules! agg {
        ($label_expr:literal, $join:literal, $group:literal, $order:literal) => {
            sqlx::query_as::<_, (String, Option<Decimal>, i64)>(&format!(
                "SELECT {}, SUM(i.total), COUNT(*) FROM invoices i JOIN companies cx ON cx.id = i.company_id {}
                 WHERE {W} GROUP BY {} ORDER BY {}",
                $label_expr, $join, $group, $order
            ))
            .bind(s.brand_id)
            .bind(&from)
            .bind(&to)
            .bind(office)
            .fetch_all(&state.pool)
        };
    }

    let (grand_total, grand_count, tips_total): (Option<Decimal>, i64, Option<Decimal>) = sqlx::query_as(&format!(
        "SELECT SUM(i.total), COUNT(*), SUM(i.tip_amount) FROM invoices i JOIN companies cx ON cx.id = i.company_id WHERE {W}"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_one(&state.pool)
    .await?;
    let grand_total = grand_total.unwrap_or_default();
    let avg = if grand_count > 0 { round2(grand_total / Decimal::from(grand_count)) } else { Decimal::ZERO };

    // Previous period of the same length, for the deltas.
    let (prev_total, prev_count, prev_from, prev_to) = {
        let f = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d").unwrap_or(today);
        let t = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d").unwrap_or(today);
        let len = (t - f).num_days().max(0) + 1;
        let pf = f - chrono::Duration::days(len);
        let pt = f - chrono::Duration::days(1);
        let (pv, pc): (Option<Decimal>, i64) = sqlx::query_as(&format!(
            "SELECT SUM(i.total), COUNT(*) FROM invoices i JOIN companies cx ON cx.id = i.company_id WHERE {W}"
        ))
        .bind(s.brand_id).bind(pf.to_string()).bind(pt.to_string()).bind(office)
        .fetch_one(&state.pool)
        .await?;
        (pv.unwrap_or_default(), pc, pf, pt)
    };

    // Services vs products, invoice discount distributed proportionally over lines.
    let split: Vec<(bool, Option<Decimal>)> = sqlx::query_as(&format!(
        "SELECT COALESCE(p.is_service, true) AS svc,
                SUM(ii.line_total * i.total / NULLIF(sub.total_lines, 0))
         FROM invoice_items ii
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         JOIN (SELECT invoice_id, SUM(line_total) AS total_lines FROM invoice_items GROUP BY invoice_id) sub ON sub.invoice_id = i.id
         LEFT JOIN products p ON p.id = ii.product_id
         WHERE {W} AND ii.deposit_id IS NULL GROUP BY 1"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_all(&state.pool)
    .await?;
    let services_total = split.iter().filter(|r| r.0).filter_map(|r| r.1).sum::<Decimal>();
    let products_total = split.iter().filter(|r| !r.0).filter_map(|r| r.1).sum::<Decimal>();
    // Predujmovi: received on deposit receipts (their storno nets out) and
    // deducted on service receipts — both kept out of usluge/proizvodi above.
    let (dep_received, dep_applied): (Option<Decimal>, Option<Decimal>) = sqlx::query_as(&format!(
        "SELECT SUM(CASE WHEN i.id = d.invoice_id OR i.reversal_of = d.invoice_id THEN ii.line_total ELSE 0 END),
                SUM(CASE WHEN i.id = d.invoice_id OR i.reversal_of = d.invoice_id THEN 0 ELSE -ii.line_total END)
         FROM invoice_items ii
         JOIN deposits d ON d.id = ii.deposit_id
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         WHERE {W}"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_one(&state.pool)
    .await?;
    let deposits_note = match (dep_received.unwrap_or_default(), dep_applied.unwrap_or_default()) {
        (r, a) if r.is_zero() && a.is_zero() => String::new(),
        (r, a) => format!("predujmovi: primljeno {} € · odbijeno {} €", eur(r), eur(a)),
    };

    let by_day: Vec<(chrono::NaiveDate, Option<Decimal>, i64)> = sqlx::query_as(&format!(
        "SELECT (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date, SUM(i.total), COUNT(*)
         FROM invoices i JOIN companies cx ON cx.id = i.company_id WHERE {W} GROUP BY 1 ORDER BY 1 DESC"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_all(&state.pool)
    .await?;
    let by_hour: Vec<(i32, Option<Decimal>, i64)> = sqlx::query_as(&format!(
        "SELECT EXTRACT(hour FROM i.issued_at AT TIME ZONE 'Europe/Zagreb')::int, SUM(i.total), COUNT(*)
         FROM invoices i JOIN companies cx ON cx.id = i.company_id WHERE {W} GROUP BY 1 ORDER BY 1"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_all(&state.pool)
    .await?;
    let by_month = agg!("to_char(i.issued_at AT TIME ZONE 'Europe/Zagreb', 'YYYY-MM')", "", "1", "1 DESC").await?;
    let by_office = agg!("o.name", "JOIN offices o ON o.id = i.office_id", "o.name", "2 DESC NULLS LAST").await?;
    let by_company = agg!("cx.name", "", "cx.name", "2 DESC NULLS LAST").await?;
    let by_payment: Vec<(String, Option<Decimal>, i64)> = sqlx::query_as(&format!(
        "SELECT i.payment_method::text, SUM(i.total - i.voucher_amount), COUNT(*)
         FROM invoices i JOIN companies cx ON cx.id = i.company_id
         WHERE {W} AND (i.voucher_amount = 0 OR i.total - i.voucher_amount <> 0)
         GROUP BY 1 ORDER BY 2 DESC NULLS LAST"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_all(&state.pool)
    .await?;
    let (voucher_sum, voucher_n): (Option<Decimal>, i64) = sqlx::query_as(&format!(
        "SELECT SUM(i.voucher_amount), COUNT(*) FROM invoices i JOIN companies cx ON cx.id = i.company_id
         WHERE {W} AND i.voucher_amount <> 0"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_one(&state.pool)
    .await?;

    // Per employee: invoices, services, products (discount-scaled), total.
    let by_user_rows: Vec<(String, i64, Option<Decimal>, Option<Decimal>, Option<Decimal>)> = sqlx::query_as(&format!(
        "SELECT u.display_name, COUNT(DISTINCT i.id),
                SUM(CASE WHEN ii.deposit_id IS NULL AND COALESCE(p.is_service, true) THEN ii.line_total * i.total / NULLIF(sub.total_lines, 0) END),
                SUM(CASE WHEN ii.deposit_id IS NULL AND NOT COALESCE(p.is_service, true) THEN ii.line_total * i.total / NULLIF(sub.total_lines, 0) END),
                SUM(ii.line_total * i.total / NULLIF(sub.total_lines, 0))
         FROM invoice_items ii
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         JOIN users u ON u.id = i.user_id
         JOIN (SELECT invoice_id, SUM(line_total) AS total_lines FROM invoice_items GROUP BY invoice_id) sub ON sub.invoice_id = i.id
         LEFT JOIN products p ON p.id = ii.product_id
         WHERE {W} GROUP BY u.display_name ORDER BY 5 DESC NULLS LAST"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_all(&state.pool)
    .await?;
    let by_user = by_user_rows
        .into_iter()
        .map(|(name, n, svc, prod, total)| {
            let total = total.unwrap_or_default();
            let avg = if n > 0 { round2(total / Decimal::from(n)) } else { Decimal::ZERO };
            (name, n, eur(svc.unwrap_or_default()), eur(prod.unwrap_or_default()), eur(total), eur(avg))
        })
        .collect();

    // Napojnice per operator (outside the turnover; JOPPD payout basis).
    let tips_rows: Vec<(String, Option<Decimal>, Option<Decimal>, Option<Decimal>, i64)> = sqlx::query_as(&format!(
        "SELECT u.display_name,
                SUM(CASE WHEN COALESCE(i.tip_method, i.payment_method) = 'cash' THEN i.tip_amount ELSE 0 END),
                SUM(CASE WHEN COALESCE(i.tip_method, i.payment_method) <> 'cash' THEN i.tip_amount ELSE 0 END),
                SUM(i.tip_amount), COUNT(*)
         FROM invoices i JOIN companies cx ON cx.id = i.company_id JOIN users u ON u.id = i.user_id
         WHERE {W} AND i.tip_amount <> 0 GROUP BY u.display_name ORDER BY 4 DESC"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_all(&state.pool)
    .await?;
    let tips_by_user = tips_rows
        .into_iter()
        .map(|(name, cash, card, total, n)| (name, eur(cash.unwrap_or_default()), eur(card.unwrap_or_default()), eur(total.unwrap_or_default()), n))
        .collect();

    // Top services and products by revenue (names as sold).
    let top_sql = format!(
        "SELECT ii.name, SUM(ii.quantity), SUM(ii.line_total * i.total / NULLIF(sub.total_lines, 0))
         FROM invoice_items ii
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         JOIN (SELECT invoice_id, SUM(line_total) AS total_lines FROM invoice_items GROUP BY invoice_id) sub ON sub.invoice_id = i.id
         LEFT JOIN products p ON p.id = ii.product_id
         WHERE {W} AND COALESCE(p.is_service, true) = $5 AND i.reversal_of IS NULL AND ii.deposit_id IS NULL
         GROUP BY ii.name ORDER BY 3 DESC NULLS LAST LIMIT 12"
    );
    let fmt_top = |rows: Vec<(String, Option<Decimal>, Option<Decimal>)>| {
        rows.into_iter()
            .map(|(n, q, v)| (n, q.unwrap_or_default().normalize().to_string(), eur(v.unwrap_or_default())))
            .collect::<Vec<_>>()
    };
    let top_services = fmt_top(
        sqlx::query_as::<_, (String, Option<Decimal>, Option<Decimal>)>(&top_sql)
            .bind(s.brand_id).bind(&from).bind(&to).bind(office).bind(true)
            .fetch_all(&state.pool)
            .await?,
    );
    let top_products = fmt_top(
        sqlx::query_as::<_, (String, Option<Decimal>, Option<Decimal>)>(&top_sql)
            .bind(s.brand_id).bind(&from).bind(&to).bind(office).bind(false)
            .fetch_all(&state.pool)
            .await?,
    );

    let offices: Vec<(i64, String)> = sqlx::query_as(
        "SELECT o.id, o.name FROM offices o JOIN companies c ON c.id = o.company_id WHERE c.brand_id = $1 AND o.active ORDER BY o.name",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    let fmt = |rows: Vec<(String, Option<Decimal>, i64)>| {
        rows.into_iter().map(|(k, v, n)| (k, eur(v.unwrap_or_default()), n)).collect::<Vec<_>>()
    };
    let plain = |rows: Vec<(String, Option<Decimal>, i64)>| {
        rows.into_iter().map(|(k, v, n)| (k, v.unwrap_or_default(), n)).collect::<Vec<_>>()
    };
    let mut by_payment: Vec<(String, String, i64)> = by_payment
        .into_iter()
        .map(|(k, v, n)| {
            let label = crate::domain::PaymentMethod::parse(&k).map(|p| p.label()).unwrap_or("?");
            (label.to_string(), eur(v.unwrap_or_default()), n)
        })
        .collect();
    if voucher_n > 0 {
        by_payment.push(("Poklon bon (iskorišteno)".to_string(), eur(voucher_sum.unwrap_or_default()), voucher_n));
    }
    let delta_total = pct_delta(grand_total, prev_total);
    let delta_count = if prev_count > 0 { format!("{}{}", if grand_count >= prev_count { "+" } else { "" }, grand_count - prev_count) } else { String::new() };

    super::html(ReportsPage {
        s,
        active: "reports",
        qs: format!("from={from}&to={to}&office={office}"),
        from,
        to,
        office,
        offices,
        grand_total: eur(grand_total),
        grand_count,
        avg: eur(avg),
        services_total: eur(services_total),
        products_total: eur(products_total),
        deposits_note,
        tips_total: eur(tips_total.unwrap_or_default()),
        delta_up: grand_total >= prev_total,
        delta_total,
        delta_count,
        prev_label: format!("{} — {}", prev_from.format("%d.%m."), prev_to.format("%d.%m.")),
        presets,
        naplata_month: prev_month_start.format("%Y-%m").to_string(),
        by_day: with_bars(
            by_day
                .into_iter()
                .map(|(d, v, n)| (d.format("%d.%m.%y").to_string(), v.unwrap_or_default(), n))
                .collect(),
        ),
        by_hour: with_bars(
            by_hour
                .into_iter()
                .map(|(h, v, n)| (format!("{h:02}–{:02} h", h + 1), v.unwrap_or_default(), n))
                .collect(),
        ),
        by_month: with_bars(plain(by_month)),
        by_company: fmt(by_company),
        by_office: fmt(by_office),
        by_payment,
        by_user,
        tips_by_user,
        top_services,
        top_products,
    })
}

// ---------- accountant exports (CSV, ; separator, HR decimal comma) ----------

pub(crate) fn csv_response(filename: &str, body: String) -> Response {
    use axum::http::header;
    // UTF-8 BOM so Excel opens Croatian diacritics correctly.
    let mut bytes = vec![0xef, 0xbb, 0xbf];
    bytes.extend(body.into_bytes());
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\"")),
        ],
        bytes,
    )
        .into_response()
}

pub(crate) fn csv_field(v: &str) -> String {
    if v.contains(';') || v.contains('"') || v.contains('\n') {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

pub(crate) fn csv_num(v: Decimal) -> String {
    format!("{:.2}", round2(v)).replace('.', ",")
}

#[derive(Deserialize)]
pub struct IraQuery {
    pub from: Option<String>,
    pub to: Option<String>,
}

/// Knjiga izlaznih računa (I-RA) za knjigovođu: svi računi branda u razdoblju
/// s razradom osnovica/PDV po stopama, JIR/ZKI i statusom naplate.
pub async fn ira_csv(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<IraQuery>,
) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let today = chrono::Utc::now().with_timezone(&Zagreb).date_naive();
    let from = q.from.filter(|v| !v.is_empty()).unwrap_or_else(|| today.with_day0(0).unwrap_or(today).to_string());
    let to = q.to.filter(|v| !v.is_empty()).unwrap_or_else(|| today.to_string());
    let out = ira_csv_body(&state.pool, s.brand_id, &from, &to, 0, None).await?;
    Ok(csv_response(&format!("IRA_{from}_{to}.csv"), out))
}

#[derive(sqlx::FromRow)]
struct IraHead {
    id: i64,
    display_number: String,
    issued_at: chrono::DateTime<chrono::Utc>,
    company: String,
    customer: Option<String>,
    customer_oib: Option<String>,
    payment_method: String,
    total: Decimal,
    jir: Option<String>,
    zki: Option<String>,
    storno: bool,
    is_b2b: bool,
    paid_at: Option<chrono::NaiveDate>,
    vat_liable: bool,
    voucher_amount: Decimal,
    office: String,
    eracun: bool,
    einvoice_status: Option<String>,
}

/// I-RA rows as CSV. `from`/`to` are inclusive ISO dates, `company` 0 = all
/// companies of the brand, `eracun` = only invoices handed to the eRačun
/// channel (Some(true)) / only the rest (Some(false)) / everything (None).
pub(crate) async fn ira_csv_body(
    pool: &sqlx::PgPool,
    brand_id: i64,
    from: &str,
    to: &str,
    company: i64,
    eracun: Option<bool>,
) -> AppResult<String> {
    let heads: Vec<IraHead> = sqlx::query_as(
        "SELECT i.id, i.display_number, i.issued_at, cx.name AS company, c.name AS customer, c.oib AS customer_oib,
                i.payment_method::text AS payment_method, i.total, i.jir, i.zki,
                (i.reversal_of IS NOT NULL) AS storno, i.is_b2b, i.paid_at, cx.vat_liable, i.voucher_amount,
                o.name AS office, (i.einvoice_id IS NOT NULL) AS eracun, i.einvoice_status
         FROM invoices i
         JOIN companies cx ON cx.id = i.company_id
         JOIN offices o ON o.id = i.office_id
         LEFT JOIN customers c ON c.id = i.customer_id
         WHERE cx.brand_id = $1 AND i.issued_at >= $2::date AND i.issued_at < ($3::date + 1)
           AND ($4 = 0 OR cx.id = $4)
           AND ($5::bool IS NULL OR (i.einvoice_id IS NOT NULL) = $5)
         ORDER BY cx.id, i.id",
    )
    .bind(brand_id)
    .bind(from)
    .bind(to)
    .bind(company)
    .bind(eracun)
    .fetch_all(pool)
    .await?;

    // Per-invoice per-rate gross sums in one pass.
    let vat_rows: Vec<(i64, Decimal, Decimal)> = sqlx::query_as(
        "SELECT ii.invoice_id, ii.vat_rate, SUM(ii.line_total)::numeric
         FROM invoice_items ii
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         WHERE cx.brand_id = $1 AND i.issued_at >= $2::date AND i.issued_at < ($3::date + 1)
           AND ($4 = 0 OR cx.id = $4)
         GROUP BY ii.invoice_id, ii.vat_rate",
    )
    .bind(brand_id)
    .bind(from)
    .bind(to)
    .bind(company)
    .fetch_all(pool)
    .await?;
    let mut per_invoice: std::collections::HashMap<i64, Vec<(Decimal, Decimal)>> =
        std::collections::HashMap::new();
    for (iid, rate, gross) in vat_rows {
        per_invoice.entry(iid).or_default().push((rate, gross));
    }

    let mut out = String::from(
        "Tvrtka;Broj računa;Datum;Kupac;OIB kupca;Način plaćanja;Osnovica 25%;PDV 25%;Osnovica 13%;PDV 13%;Osnovica 5%;PDV 5%;Oslobođeno/0%;Ukupno;JIR;ZKI;Storno;B2B (eRačun);Naplaćeno;Poslovnica;eRačun status\n",
    );
    let mut sum_total = Decimal::ZERO;
    let mut sum_bases = [Decimal::ZERO; 3];
    let mut sum_vats = [Decimal::ZERO; 3];
    let mut sum_exempt = Decimal::ZERO;
    let n = heads.len();
    for h in heads {
        let rates = per_invoice.remove(&h.id).unwrap_or_default();
        let items_sum: Decimal = rates.iter().map(|(_, g)| *g).sum();
        let factor = if items_sum.is_zero() { Decimal::ONE } else { h.total / items_sum };
        let mut bases = [Decimal::ZERO; 3]; // 25, 13, 5
        let mut vats = [Decimal::ZERO; 3];
        let mut exempt = Decimal::ZERO;
        for (rate, gross) in rates {
            let charged = round2(gross * factor);
            if !h.vat_liable || rate.is_zero() {
                exempt += charged;
                continue;
            }
            let (base, vat) = vat_split(charged, rate);
            let idx = if rate == Decimal::from(13) {
                1
            } else if rate == Decimal::from(5) {
                2
            } else {
                0 // 25% i sve nestandardne stope
            };
            bases[idx] += base;
            vats[idx] += vat;
        }
        for i in 0..3 {
            sum_bases[i] += bases[i];
            sum_vats[i] += vats[i];
        }
        sum_exempt += exempt;
        sum_total += h.total;
        let method = crate::domain::PaymentMethod::parse(&h.payment_method).map(|p| p.label()).unwrap_or("?");
        let pay_label = if h.voucher_amount.is_zero() {
            method.to_string()
        } else if h.total - h.voucher_amount == Decimal::ZERO {
            "Ostalo (poklon bon)".to_string()
        } else {
            format!("Ostalo (poklon bon {} + {method} {})", csv_num(h.voucher_amount), csv_num(h.total - h.voucher_amount))
        };
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
            csv_field(&h.company),
            csv_field(&h.display_number),
            h.issued_at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M"),
            csv_field(&h.customer.unwrap_or_default()),
            h.customer_oib.unwrap_or_default().trim(),
            pay_label,
            csv_num(bases[0]),
            csv_num(vats[0]),
            csv_num(bases[1]),
            csv_num(vats[1]),
            csv_num(bases[2]),
            csv_num(vats[2]),
            csv_num(exempt),
            csv_num(h.total),
            h.jir.unwrap_or_default(),
            h.zki.unwrap_or_default(),
            if h.storno { "DA" } else { "" },
            if h.is_b2b { "DA" } else { "" },
            h.paid_at.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default(),
            csv_field(&h.office),
            if h.eracun { h.einvoice_status.unwrap_or_else(|| "poslan".into()) } else { String::new() },
        ));
    }
    if n > 0 {
        out.push_str(&format!(
            "UKUPNO ({n} računa);;;;;;{};{};{};{};{};{};{};{};;;;;;;\n",
            csv_num(sum_bases[0]),
            csv_num(sum_vats[0]),
            csv_num(sum_bases[1]),
            csv_num(sum_vats[1]),
            csv_num(sum_bases[2]),
            csv_num(sum_vats[2]),
            csv_num(sum_exempt),
            csv_num(sum_total),
        ));
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct NaplataQuery {
    /// "YYYY-MM"; default = previous month (eIzvještavanje: do 20. za prethodni).
    pub month: Option<String>,
}

/// Podloga za eIzvještavanje o naplati: B2B računi naplaćeni u mjesecu.
pub async fn naplata_csv(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<NaplataQuery>,
) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let today = chrono::Utc::now().with_timezone(&Zagreb).date_naive();
    let month = q.month.filter(|v| !v.is_empty()).unwrap_or_else(|| {
        let prev = today.with_day0(0).unwrap_or(today) - chrono::Duration::days(1);
        prev.format("%Y-%m").to_string()
    });
    let start: chrono::NaiveDate = format!("{month}-01")
        .parse()
        .map_err(|_| AppError::Bad("Mjesec mora biti u obliku GGGG-MM.".into()))?;
    let end = if start.month() == 12 {
        chrono::NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)
    } else {
        chrono::NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)
    }
    .unwrap_or(start);

    let rows: Vec<(String, String, chrono::DateTime<chrono::Utc>, Option<String>, Option<String>, Decimal, chrono::NaiveDate)> =
        sqlx::query_as(
            "SELECT cx.name, i.display_number, i.issued_at, c.name, c.oib, i.total, i.paid_at
             FROM invoices i
             JOIN companies cx ON cx.id = i.company_id
             LEFT JOIN customers c ON c.id = i.customer_id
             WHERE cx.brand_id = $1 AND i.is_b2b AND i.paid_at >= $2 AND i.paid_at < $3
             ORDER BY cx.id, i.paid_at, i.id",
        )
        .bind(s.brand_id)
        .bind(start)
        .bind(end)
        .fetch_all(&state.pool)
        .await?;

    let mut out = String::from("Tvrtka;Broj računa;Datum računa;Kupac;OIB kupca;Iznos;Datum naplate\n");
    for (company, num, at, cust, oib, total, paid) in rows {
        out.push_str(&format!(
            "{};{};{};{};{};{};{}\n",
            csv_field(&company),
            csv_field(&num),
            at.with_timezone(&Zagreb).format("%d.%m.%Y"),
            csv_field(&cust.unwrap_or_default()),
            oib.unwrap_or_default().trim(),
            csv_num(total),
            paid.format("%d.%m.%Y"),
        ));
    }
    Ok(csv_response(&format!("naplata_{month}.csv"), out))
}

/// "YYYY-MM" → [start, end) dates; default = previous month.
pub(crate) fn month_bounds(month: Option<String>) -> AppResult<(String, chrono::NaiveDate, chrono::NaiveDate)> {
    let today = chrono::Utc::now().with_timezone(&Zagreb).date_naive();
    let month = month.filter(|v| !v.is_empty()).unwrap_or_else(|| {
        let prev = today.with_day0(0).unwrap_or(today) - chrono::Duration::days(1);
        prev.format("%Y-%m").to_string()
    });
    let start: chrono::NaiveDate = format!("{month}-01")
        .parse()
        .map_err(|_| AppError::Bad("Mjesec mora biti u obliku GGGG-MM.".into()))?;
    let end = if start.month() == 12 {
        chrono::NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)
    } else {
        chrono::NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)
    }
    .unwrap_or(start);
    Ok((month, start, end))
}

/// Mjesečni promet po poslovnici za knjigovođu: iznosi po načinu plaćanja
/// (poklon bon = "ostalo"), osnovice i PDV po stopama, broj računa i storna.
/// Storno računi ulaze s negativnim iznosom pa se mjesec zbraja neto.
pub async fn promet_csv(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<NaplataQuery>,
) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let (month, start, end) = month_bounds(q.month)?;
    let out = promet_csv_body(&state.pool, s.brand_id, &month, start, end, 0).await?;
    Ok(csv_response(&format!("promet_{month}.csv"), out))
}

/// CSV body of the promet report; `company` 0 = every company of the brand.
pub(crate) async fn promet_csv_body(
    pool: &sqlx::PgPool,
    brand_id: i64,
    month: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
    company: i64,
) -> AppResult<String> {
    // Payment split per office (gross, net of storno).
    let heads: Vec<(i64, String, String, String, bool, Decimal, Decimal, Decimal, Decimal, Decimal, i64, i64, i64)> = sqlx::query_as(
        "SELECT o.id, cx.name, cx.oib, o.name, cx.vat_liable,
                COALESCE(SUM(CASE WHEN i.payment_method = 'cash' THEN i.total - i.voucher_amount ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN i.payment_method = 'card' THEN i.total - i.voucher_amount ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN i.payment_method = 'transfer' THEN i.total - i.voucher_amount ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN i.payment_method IN ('cheque', 'other') THEN i.total - i.voucher_amount ELSE 0 END)
                       + SUM(i.voucher_amount), 0),
                COALESCE(SUM(i.total), 0),
                COUNT(*), COUNT(*) FILTER (WHERE i.reversal_of IS NOT NULL), COUNT(*) FILTER (WHERE i.is_b2b)
         FROM invoices i
         JOIN companies cx ON cx.id = i.company_id
         JOIN offices o ON o.id = i.office_id
         WHERE cx.brand_id = $1 AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date < $3 AND ($4 = 0 OR cx.id = $4)
         GROUP BY o.id, cx.id, cx.name, cx.oib, o.name, cx.vat_liable
         ORDER BY cx.id, o.name",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .bind(company)
    .fetch_all(pool)
    .await?;

    // VAT breakdown per office: item lines scaled to each invoice's charged total.
    let vat_rows: Vec<(i64, Decimal, Decimal)> = sqlx::query_as(
        "SELECT i.office_id, ii.vat_rate,
                SUM(ii.line_total * i.total / NULLIF(sub.total_lines, 0))::numeric
         FROM invoice_items ii
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         JOIN (SELECT invoice_id, SUM(line_total) AS total_lines FROM invoice_items GROUP BY invoice_id) sub ON sub.invoice_id = i.id
         WHERE cx.brand_id = $1 AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date < $3 AND ($4 = 0 OR cx.id = $4)
         GROUP BY i.office_id, ii.vat_rate",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .bind(company)
    .fetch_all(pool)
    .await?;
    let mut per_office: std::collections::HashMap<i64, Vec<(Decimal, Decimal)>> = std::collections::HashMap::new();
    for (oid, rate, gross) in vat_rows {
        per_office.entry(oid).or_default().push((rate, gross));
    }

    let mut out = String::from(
        "Mjesec;Tvrtka;OIB tvrtke;Poslovnica;Gotovina;Kartica;Transakcijski račun;Ostalo (poklon bon);Ukupno;Osnovica 25%;PDV 25%;Osnovica 13%;PDV 13%;Osnovica 5%;PDV 5%;Oslobođeno/0%;Broj računa;Od toga storno;Od toga B2B\n",
    );
    for (oid, company, coib, office, vat_liable, cash, card, transfer, other, total, n, storno, b2b) in heads {
        let mut bases = [Decimal::ZERO; 3];
        let mut vats = [Decimal::ZERO; 3];
        let mut exempt = Decimal::ZERO;
        for (rate, gross) in per_office.remove(&oid).unwrap_or_default() {
            let charged = round2(gross);
            if !vat_liable || rate.is_zero() {
                exempt += charged;
                continue;
            }
            let (base, vat) = vat_split(charged, rate);
            let idx = if rate == Decimal::from(13) { 1 } else if rate == Decimal::from(5) { 2 } else { 0 };
            bases[idx] += base;
            vats[idx] += vat;
        }
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
            month,
            csv_field(&company),
            coib.trim(),
            csv_field(&office),
            csv_num(cash),
            csv_num(card),
            csv_num(transfer),
            csv_num(other),
            csv_num(total),
            csv_num(bases[0]),
            csv_num(vats[0]),
            csv_num(bases[1]),
            csv_num(vats[1]),
            csv_num(bases[2]),
            csv_num(vats[2]),
            csv_num(exempt),
            n,
            storno,
            b2b,
        ));
    }
    Ok(out)
}

/// Napojnice u mjesecu po djelatniku i poslovnici (izvan prometa; podloga za
/// isplatu neoporezive napojnice kroz JOPPD): gotovina / kartica / ukupno.
pub async fn napojnice_csv(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<NaplataQuery>,
) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let (month, start, end) = month_bounds(q.month)?;
    let out = napojnice_csv_body(&state.pool, s.brand_id, &month, start, end, 0, None).await?;
    Ok(csv_response(&format!("napojnice_{month}.csv"), out))
}

/// CSV body of the tips report; `company` 0 = all. `employer_of` (lower-cased
/// worker name → legal employer from the booking contracts) adds a trailing
/// "Poslodavac (ugovor)" column when given.
pub(crate) async fn napojnice_csv_body(
    pool: &sqlx::PgPool,
    brand_id: i64,
    month: &str,
    start: chrono::NaiveDate,
    end: chrono::NaiveDate,
    company: i64,
    employer_of: Option<&std::collections::HashMap<String, String>>,
) -> AppResult<String> {
    let rows: Vec<(String, String, String, String, Option<String>, Decimal, Decimal, Decimal, i64)> = sqlx::query_as(
        "SELECT cx.name, cx.oib, o.name, u.display_name, u.oib,
                COALESCE(SUM(CASE WHEN COALESCE(i.tip_method, i.payment_method) = 'cash' THEN i.tip_amount ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN COALESCE(i.tip_method, i.payment_method) <> 'cash' THEN i.tip_amount ELSE 0 END), 0),
                COALESCE(SUM(i.tip_amount), 0), COUNT(*)
         FROM invoices i
         JOIN companies cx ON cx.id = i.company_id
         JOIN offices o ON o.id = i.office_id
         JOIN users u ON u.id = i.user_id
         WHERE cx.brand_id = $1 AND i.tip_amount <> 0
           AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date < $3 AND ($4 = 0 OR cx.id = $4)
         GROUP BY cx.id, cx.name, cx.oib, o.name, u.display_name, u.oib
         ORDER BY cx.id, o.name, 8 DESC",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .bind(company)
    .fetch_all(pool)
    .await?;
    let mut out = String::from("Mjesec;Tvrtka;OIB tvrtke;Poslovnica;Djelatnik;OIB djelatnika;Napojnice gotovina;Napojnice kartica;Napojnice ukupno;Broj računa s napojnicom");
    if employer_of.is_some() {
        out.push_str(";Poslodavac (ugovor)");
    }
    out.push('\n');
    let (mut sum_cash, mut sum_card, mut sum_total, mut sum_n) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, 0i64);
    for (company, coib, office, name, oib, cash, card, total, n) in rows {
        sum_cash += cash;
        sum_card += card;
        sum_total += total;
        sum_n += n;
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{}",
            month,
            csv_field(&company),
            coib.trim(),
            csv_field(&office),
            csv_field(&name),
            oib.unwrap_or_default().trim(),
            csv_num(cash),
            csv_num(card),
            csv_num(total),
            n,
        ));
        if let Some(map) = employer_of {
            let employer = map.get(&name.trim().to_lowercase()).cloned().unwrap_or_default();
            out.push_str(&format!(";{}", csv_field(&employer)));
        }
        out.push('\n');
    }
    if sum_n > 0 {
        out.push_str(&format!(
            "{};UKUPNO;;;;;{};{};{};{}{}\n",
            month,
            csv_num(sum_cash),
            csv_num(sum_card),
            csv_num(sum_total),
            sum_n,
            if employer_of.is_some() { ";" } else { "" },
        ));
    }
    Ok(out)
}

// ---------- monthly accountant PDF (one section per company) ----------

pub(crate) struct MonthOffice {
    pub name: String,
    pub cash: Decimal,
    pub card: Decimal,
    pub transfer: Decimal,
    pub other: Decimal,
    pub total: Decimal,
    pub n: i64,
    pub storno: i64,
    /// (base, vat) for 25 / 13 / 5 % and the exempt/0 % gross.
    pub bases: [Decimal; 3],
    pub vats: [Decimal; 3],
    pub exempt: Decimal,
    /// Turnover by kind (receipt lines scaled to the charged total; deposit
    /// legs separate): services, products, deposits net.
    pub services: Decimal,
    pub products: Decimal,
    pub deposits: Decimal,
    /// Part of the receipts paid with gift vouchers.
    pub voucher_paid: Decimal,
    /// Tips (outside the turnover).
    pub tips: Decimal,
    /// Gift vouchers sold at this office in the month (liability, not turnover).
    pub vouchers_sold_n: i64,
    pub vouchers_sold: Decimal,
}

pub(crate) struct MonthTip {
    pub office: String,
    pub name: String,
    pub oib: String,
    pub cash: Decimal,
    pub card: Decimal,
    pub total: Decimal,
    pub n: i64,
}

pub(crate) struct MonthCompany {
    pub id: i64,
    pub name: String,
    pub oib: String,
    pub address: String,
    pub city: String,
    pub vat_liable: bool,
    pub offices: Vec<MonthOffice>,
    pub tips: Vec<MonthTip>,
    /// Gift vouchers sold online / by transfer (no selling office).
    pub online_vouchers_n: i64,
    pub online_vouchers: Decimal,
    /// Web shop (Stripe) orders of the month — only on the brand's online
    /// company: (orders, amount) net of cancelled ones.
    pub web_orders: Option<(i64, Decimal)>,
}

impl MonthCompany {
    pub fn total(&self) -> Decimal {
        self.offices.iter().map(|o| o.total).sum()
    }
    pub fn receipts(&self) -> i64 {
        self.offices.iter().map(|o| o.n).sum()
    }
    pub fn tips_total(&self) -> Decimal {
        self.tips.iter().map(|t| t.total).sum()
    }
    pub fn vouchers_sold(&self) -> Decimal {
        self.offices.iter().map(|o| o.vouchers_sold).sum::<Decimal>() + self.online_vouchers
    }
}

/// Every company of the brand that is active (has an active office) or had
/// receipts in the month, with its per-office turnover/VAT and per-operator
/// tips. Storno receipts carry negative amounts, so everything nets.
pub(crate) async fn load_month(pool: &sqlx::PgPool, brand_id: i64, start: chrono::NaiveDate, end: chrono::NaiveDate) -> AppResult<Vec<MonthCompany>> {
    let companies: Vec<(i64, String, String, String, String, bool)> = sqlx::query_as(
        "SELECT c.id, c.name, c.oib, c.address, c.city, c.vat_liable FROM companies c
         WHERE c.brand_id = $1 AND (
               EXISTS (SELECT 1 FROM offices o WHERE o.company_id = c.id AND o.active)
            OR EXISTS (SELECT 1 FROM invoices i WHERE i.company_id = c.id
                       AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
                       AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date < $3))
         ORDER BY c.id",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;

    let heads: Vec<(i64, i64, String, bool, Decimal, Decimal, Decimal, Decimal, Decimal, i64, i64, Decimal, Decimal)> = sqlx::query_as(
        "SELECT cx.id, o.id, o.name, cx.vat_liable,
                COALESCE(SUM(CASE WHEN i.payment_method = 'cash' THEN i.total - i.voucher_amount ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN i.payment_method = 'card' THEN i.total - i.voucher_amount ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN i.payment_method = 'transfer' THEN i.total - i.voucher_amount ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN i.payment_method IN ('cheque', 'other') THEN i.total - i.voucher_amount ELSE 0 END)
                       + SUM(i.voucher_amount), 0),
                COALESCE(SUM(i.total), 0),
                COUNT(*), COUNT(*) FILTER (WHERE i.reversal_of IS NOT NULL),
                COALESCE(SUM(i.voucher_amount), 0), COALESCE(SUM(i.tip_amount), 0)
         FROM invoices i
         JOIN companies cx ON cx.id = i.company_id
         JOIN offices o ON o.id = i.office_id
         WHERE cx.brand_id = $1 AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date < $3
         GROUP BY cx.id, o.id, o.name, cx.vat_liable
         ORDER BY cx.id, o.name",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;
    let vat_rows: Vec<(i64, Decimal, Decimal)> = sqlx::query_as(
        "SELECT i.office_id, ii.vat_rate,
                SUM(ii.line_total * i.total / NULLIF(sub.total_lines, 0))::numeric
         FROM invoice_items ii
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         JOIN (SELECT invoice_id, SUM(line_total) AS total_lines FROM invoice_items GROUP BY invoice_id) sub ON sub.invoice_id = i.id
         WHERE cx.brand_id = $1 AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date < $3
         GROUP BY i.office_id, ii.vat_rate",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;
    let mut per_office: std::collections::HashMap<i64, Vec<(Decimal, Decimal)>> = std::collections::HashMap::new();
    for (oid, rate, gross) in vat_rows {
        per_office.entry(oid).or_default().push((rate, gross));
    }
    // Services / products / deposit legs per office (lines scaled to the charged total).
    let kind_rows: Vec<(i64, Option<Decimal>, Option<Decimal>, Option<Decimal>)> = sqlx::query_as(
        "SELECT i.office_id,
                SUM(CASE WHEN ii.deposit_id IS NULL AND COALESCE(p.is_service, true) THEN ii.line_total * i.total / NULLIF(sub.total_lines, 0) END),
                SUM(CASE WHEN ii.deposit_id IS NULL AND NOT COALESCE(p.is_service, true) THEN ii.line_total * i.total / NULLIF(sub.total_lines, 0) END),
                SUM(CASE WHEN ii.deposit_id IS NOT NULL THEN ii.line_total * i.total / NULLIF(sub.total_lines, 0) END)
         FROM invoice_items ii
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         JOIN (SELECT invoice_id, SUM(line_total) AS total_lines FROM invoice_items GROUP BY invoice_id) sub ON sub.invoice_id = i.id
         LEFT JOIN products p ON p.id = ii.product_id
         WHERE cx.brand_id = $1 AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date < $3
         GROUP BY i.office_id",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;
    let mut kinds: std::collections::HashMap<i64, (Decimal, Decimal, Decimal)> = std::collections::HashMap::new();
    for (oid, svc, prod, dep) in kind_rows {
        kinds.insert(oid, (round2(svc.unwrap_or_default()), round2(prod.unwrap_or_default()), round2(dep.unwrap_or_default())));
    }
    // Gift vouchers sold in the month per issuer × selling office (NULL = online/transfer).
    let sold_rows: Vec<(i64, Option<i64>, i64, Option<Decimal>)> = sqlx::query_as(
        "SELECT v.issuer_company_id, v.sold_office_id, COUNT(*), SUM(t.amount)
         FROM voucher_transactions t JOIN vouchers v ON v.id = t.voucher_id
         WHERE v.brand_id = $1 AND t.kind = 'sale'
           AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date < $3
         GROUP BY 1, 2",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;
    // Web shop orders (Stripe) of the month, net of cancelled ones.
    let online_company: Option<i64> =
        sqlx::query_scalar("SELECT voucher_online_issuer_company_id FROM brands WHERE id = $1")
            .bind(brand_id)
            .fetch_optional(pool)
            .await?
            .flatten();
    let (web_n, web_sum): (i64, Option<Decimal>) = sqlx::query_as(
        "SELECT COUNT(*), SUM(total) FROM web_orders
         WHERE brand_id = $1 AND status <> 'cancelled' AND payment_ref LIKE 'pi_%'
           AND (created_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (created_at AT TIME ZONE 'Europe/Zagreb')::date < $3",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .fetch_one(pool)
    .await?;
    let tips: Vec<(i64, String, String, Option<String>, Decimal, Decimal, Decimal, i64)> = sqlx::query_as(
        "SELECT cx.id, o.name, u.display_name, u.oib,
                COALESCE(SUM(CASE WHEN COALESCE(i.tip_method, i.payment_method) = 'cash' THEN i.tip_amount ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN COALESCE(i.tip_method, i.payment_method) <> 'cash' THEN i.tip_amount ELSE 0 END), 0),
                COALESCE(SUM(i.tip_amount), 0), COUNT(*)
         FROM invoices i
         JOIN companies cx ON cx.id = i.company_id
         JOIN offices o ON o.id = i.office_id
         JOIN users u ON u.id = i.user_id
         WHERE cx.brand_id = $1 AND i.tip_amount <> 0
           AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date < $3
         GROUP BY cx.id, o.name, u.display_name, u.oib
         ORDER BY cx.id, o.name, 7 DESC",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;

    let online_company = online_company.or_else(|| companies.first().map(|c| c.0));
    let mut out: Vec<MonthCompany> = companies
        .into_iter()
        .map(|(id, name, oib, address, city, vat_liable)| MonthCompany {
            id, name, oib, address, city, vat_liable, offices: vec![], tips: vec![],
            online_vouchers_n: 0, online_vouchers: Decimal::ZERO,
            web_orders: (Some(id) == online_company).then_some((web_n, web_sum.unwrap_or_default())),
        })
        .collect();
    let mut sold_used: std::collections::HashSet<(i64, i64)> = std::collections::HashSet::new();
    for (cid, oid, oname, vat_liable, cash, card, transfer, other, total, n, storno, voucher_paid, tips_sum) in heads {
        let Some(c) = out.iter_mut().find(|c| c.id == cid) else { continue };
        let (services, products, deposits) = kinds.remove(&oid).unwrap_or_default();
        let (vouchers_sold_n, vouchers_sold) = sold_rows
            .iter()
            .find(|r| r.0 == cid && r.1 == Some(oid))
            .map(|r| {
                sold_used.insert((cid, oid));
                (r.2, r.3.unwrap_or_default())
            })
            .unwrap_or_default();
        let mut bases = [Decimal::ZERO; 3];
        let mut vats = [Decimal::ZERO; 3];
        let mut exempt = Decimal::ZERO;
        for (rate, gross) in per_office.remove(&oid).unwrap_or_default() {
            let charged = round2(gross);
            if !vat_liable || rate.is_zero() {
                exempt += charged;
                continue;
            }
            let (base, vat) = vat_split(charged, rate);
            let idx = if rate == Decimal::from(13) { 1 } else if rate == Decimal::from(5) { 2 } else { 0 };
            bases[idx] += base;
            vats[idx] += vat;
        }
        c.offices.push(MonthOffice {
            name: oname, cash, card, transfer, other, total, n, storno, bases, vats, exempt,
            services, products, deposits, voucher_paid, tips: tips_sum, vouchers_sold_n, vouchers_sold,
        });
    }
    // Vouchers sold at an office without receipts in the month, or without an office.
    for (cid, oid, n, sum) in &sold_rows {
        let Some(c) = out.iter_mut().find(|c| c.id == *cid) else { continue };
        match oid {
            None => {
                c.online_vouchers_n += n;
                c.online_vouchers += sum.unwrap_or_default();
            }
            Some(oid) => {
                if sold_used.contains(&(*cid, *oid)) {
                    continue;
                }
                let name: String = sqlx::query_scalar("SELECT name FROM offices WHERE id = $1")
                    .bind(oid)
                    .fetch_optional(pool)
                    .await?
                    .unwrap_or_else(|| format!("Poslovnica {oid}"));
                c.offices.push(MonthOffice {
                    name, cash: Decimal::ZERO, card: Decimal::ZERO, transfer: Decimal::ZERO, other: Decimal::ZERO,
                    total: Decimal::ZERO, n: 0, storno: 0, bases: [Decimal::ZERO; 3], vats: [Decimal::ZERO; 3],
                    exempt: Decimal::ZERO, services: Decimal::ZERO, products: Decimal::ZERO, deposits: Decimal::ZERO,
                    voucher_paid: Decimal::ZERO, tips: Decimal::ZERO, vouchers_sold_n: *n, vouchers_sold: sum.unwrap_or_default(),
                });
            }
        }
    }
    for (cid, office, name, oib, cash, card, total, n) in tips {
        if let Some(c) = out.iter_mut().find(|c| c.id == cid) {
            c.tips.push(MonthTip { office, name, oib: oib.unwrap_or_default().trim().to_string(), cash, card, total, n });
        }
    }
    Ok(out)
}

pub(crate) fn month_label(start: chrono::NaiveDate) -> String {
    const M: [&str; 12] = ["siječanj", "veljača", "ožujak", "travanj", "svibanj", "lipanj", "srpanj", "kolovoz", "rujan", "listopad", "studeni", "prosinac"];
    format!("{} {}.", M[start.month0() as usize], start.year())
}

/// Rows of the "Promet po vrsti" table: one per office (+ online vouchers,
/// + web shop on the online company) — name, services, products, deposits,
/// receipts total, voucher-paid part, vouchers sold (n, €), tips.
pub(crate) struct KindRow {
    pub name: String,
    pub services: Decimal,
    pub products: Decimal,
    pub deposits: Decimal,
    pub total: Decimal,
    pub voucher_paid: Decimal,
    pub vouchers_sold_n: i64,
    pub vouchers_sold: Decimal,
    pub tips: Decimal,
}

pub(crate) fn kind_rows(c: &MonthCompany) -> Vec<KindRow> {
    let mut rows: Vec<KindRow> = c
        .offices
        .iter()
        .map(|o| KindRow {
            name: o.name.clone(),
            services: o.services,
            products: o.products,
            deposits: o.deposits,
            total: o.total,
            voucher_paid: o.voucher_paid,
            vouchers_sold_n: o.vouchers_sold_n,
            vouchers_sold: o.vouchers_sold,
            tips: o.tips,
        })
        .collect();
    if c.online_vouchers_n > 0 {
        rows.push(KindRow {
            name: "Online / virman (poklon bonovi)".into(),
            services: Decimal::ZERO, products: Decimal::ZERO, deposits: Decimal::ZERO, total: Decimal::ZERO,
            voucher_paid: Decimal::ZERO, vouchers_sold_n: c.online_vouchers_n, vouchers_sold: c.online_vouchers, tips: Decimal::ZERO,
        });
    }
    if let Some((n, sum)) = c.web_orders {
        if n > 0 {
            rows.push(KindRow {
                name: format!("Web shop studiomarcela.hr (Stripe, {n} narudžbi)"),
                services: Decimal::ZERO, products: sum, deposits: Decimal::ZERO, total: Decimal::ZERO,
                voucher_paid: Decimal::ZERO, vouchers_sold_n: 0, vouchers_sold: Decimal::ZERO, tips: Decimal::ZERO,
            });
        }
    }
    rows
}

fn kinds_table(c: &MonthCompany) -> crate::pdf::ReportTable {
    use crate::pdf::{Col, ReportTable};
    let rows = kind_rows(c);
    let sum = |f: &dyn Fn(&KindRow) -> Decimal| rows.iter().map(f).sum::<Decimal>();
    let sold = |r: &KindRow| if r.vouchers_sold_n > 0 { format!("{} ({})", eur(r.vouchers_sold), r.vouchers_sold_n) } else { eur(Decimal::ZERO) };
    let sold_n: i64 = rows.iter().map(|r| r.vouchers_sold_n).sum();
    ReportTable {
        caption: "Promet po vrsti".into(),
        columns: vec![
            Col { header: "Poslovnica / kanal", weight: 7, right: false },
            Col { header: "Usluge", weight: 3, right: true },
            Col { header: "Proizvodi", weight: 3, right: true },
            Col { header: "Predujmovi", weight: 3, right: true },
            Col { header: "Računi ukupno", weight: 3, right: true },
            Col { header: "Od toga bonom", weight: 3, right: true },
            Col { header: "Prodano bonova", weight: 4, right: true },
            Col { header: "Napojnice", weight: 3, right: true },
        ],
        rows: rows
            .iter()
            .map(|r| vec![
                r.name.clone(), eur(r.services), eur(r.products), eur(r.deposits), eur(r.total), eur(r.voucher_paid), sold(r), eur(r.tips),
            ])
            .collect(),
        total: vec![
            "Ukupno".into(),
            eur(sum(&|r| r.services)), eur(sum(&|r| r.products)), eur(sum(&|r| r.deposits)), eur(sum(&|r| r.total)),
            eur(sum(&|r| r.voucher_paid)),
            if sold_n > 0 { format!("{} ({sold_n})", eur(sum(&|r| r.vouchers_sold))) } else { eur(Decimal::ZERO) },
            eur(sum(&|r| r.tips)),
        ],
        empty: "Nema prometa u mjesecu.".into(),
    }
}

pub(crate) fn month_section(c: &MonthCompany, start: chrono::NaiveDate, generated: &str) -> crate::pdf::ReportSection {
    month_section_opts(c, start, generated, true)
}

/// `with_tips` false = promet + PDV only (the accountant package puts tips in their own PDF).
pub(crate) fn month_section_opts(c: &MonthCompany, start: chrono::NaiveDate, generated: &str, with_tips: bool) -> crate::pdf::ReportSection {
    use crate::pdf::{Col, ReportTable};
    let sum = |f: &dyn Fn(&MonthOffice) -> Decimal| c.offices.iter().map(f).sum::<Decimal>();
    let n_sum: i64 = c.offices.iter().map(|o| o.n).sum();
    let storno_sum: i64 = c.offices.iter().map(|o| o.storno).sum();
    let count = |n: i64, s: i64| if s > 0 { format!("{n} ({s} storno)") } else { n.to_string() };

    let promet = ReportTable {
        caption: "Promet po poslovnici i načinu plaćanja".into(),
        columns: vec![
            Col { header: "Poslovnica", weight: 6, right: false },
            Col { header: "Gotovina", weight: 3, right: true },
            Col { header: "Kartica", weight: 3, right: true },
            Col { header: "Transakcijski", weight: 3, right: true },
            Col { header: "Poklon bon / ostalo", weight: 3, right: true },
            Col { header: "Ukupno", weight: 3, right: true },
            Col { header: "Računa", weight: 3, right: true },
        ],
        rows: c.offices.iter().map(|o| vec![
            o.name.clone(), eur(o.cash), eur(o.card), eur(o.transfer), eur(o.other), eur(o.total), count(o.n, o.storno),
        ]).collect(),
        total: vec![
            "Ukupno".into(),
            eur(sum(&|o| o.cash)), eur(sum(&|o| o.card)), eur(sum(&|o| o.transfer)), eur(sum(&|o| o.other)),
            eur(sum(&|o| o.total)), count(n_sum, storno_sum),
        ],
        empty: "Nema računa u mjesecu.".into(),
    };

    let kinds = kinds_table(c);

    let vat = if c.vat_liable {
        ReportTable {
            caption: "PDV po poslovnici (iz naplaćenih iznosa)".into(),
            columns: vec![
                Col { header: "Poslovnica", weight: 5, right: false },
                Col { header: "Osnovica 25 %", weight: 3, right: true },
                Col { header: "PDV 25 %", weight: 3, right: true },
                Col { header: "Osnovica 13 %", weight: 3, right: true },
                Col { header: "PDV 13 %", weight: 3, right: true },
                Col { header: "Osnovica 5 %", weight: 3, right: true },
                Col { header: "PDV 5 %", weight: 3, right: true },
                Col { header: "0 % / osl.", weight: 3, right: true },
            ],
            rows: c.offices.iter().map(|o| vec![
                o.name.clone(), eur(o.bases[0]), eur(o.vats[0]), eur(o.bases[1]), eur(o.vats[1]), eur(o.bases[2]), eur(o.vats[2]), eur(o.exempt),
            ]).collect(),
            total: vec![
                "Ukupno".into(),
                eur(sum(&|o| o.bases[0])), eur(sum(&|o| o.vats[0])), eur(sum(&|o| o.bases[1])), eur(sum(&|o| o.vats[1])),
                eur(sum(&|o| o.bases[2])), eur(sum(&|o| o.vats[2])), eur(sum(&|o| o.exempt)),
            ],
            empty: "Nema računa u mjesecu.".into(),
        }
    } else {
        ReportTable {
            caption: "PDV".into(),
            columns: vec![],
            rows: vec![],
            total: vec![],
            empty: format!("Tvrtka nije u sustavu PDV-a — promet {} € iskazan je bez PDV-a.", eur(sum(&|o| o.total))),
        }
    };

    let tips = ReportTable {
        caption: "Napojnice po djelatniku (izvan prometa)".into(),
        columns: vec![
            Col { header: "Poslovnica", weight: 4, right: false },
            Col { header: "Djelatnik", weight: 6, right: false },
            Col { header: "OIB", weight: 4, right: false },
            Col { header: "Gotovina", weight: 3, right: true },
            Col { header: "Kartica", weight: 3, right: true },
            Col { header: "Ukupno", weight: 3, right: true },
            Col { header: "Računa", weight: 2, right: true },
        ],
        rows: c.tips.iter().map(|t| vec![
            t.office.clone(), t.name.clone(), t.oib.clone(), eur(t.cash), eur(t.card), eur(t.total), t.n.to_string(),
        ]).collect(),
        total: vec![
            "Ukupno".into(), String::new(), String::new(),
            eur(c.tips.iter().map(|t| t.cash).sum::<Decimal>()),
            eur(c.tips.iter().map(|t| t.card).sum::<Decimal>()),
            eur(c.tips.iter().map(|t| t.total).sum::<Decimal>()),
            c.tips.iter().map(|t| t.n).sum::<i64>().to_string(),
        ],
        empty: "Nema napojnica u mjesecu.".into(),
    };

    let mut issuer = vec![c.name.clone()];
    let addr = format!("{} {}", c.address.trim(), c.city.trim()).trim().to_string();
    if !addr.is_empty() {
        issuer.push(addr);
    }
    issuer.push(format!("OIB: {}", c.oib.trim()));
    issuer.push(if c.vat_liable { "U sustavu PDV-a".into() } else { "Nije u sustavu PDV-a".into() });
    crate::pdf::ReportSection {
        issuer,
        title: if with_tips { "Mjesečni izvještaj".into() } else { "Promet".into() },
        subtitle: month_label(start),
        tables: if with_tips { vec![promet, kinds, vat, tips] } else { vec![promet, kinds, vat] },
        notes: {
            let mut n = vec![
                "Iznosi su bruto (s PDV-om), neto od storna; poklon bon = način plaćanja „ostalo“ u fiskalizaciji. Storno računi ulaze s negativnim iznosom.".to_string(),
                "Promet po vrsti: usluge/proizvodi iz stavki računa (predujmovi = primljeni − odbijeni); prodani poklon bonovi su obveza (prihod tek pri iskorištenju/isteku) i nisu u računima; web shop (Stripe) nema fiskalni račun u POS-u.".to_string(),
            ];
            if with_tips {
                n.push("Napojnice su fiskalizirane posebno (element Napojnica), nisu dio prometa ni PDV-a; iskazane su po operateru kao podloga za isplatu.".to_string());
            }
            n.push(format!("Izvor: Nimbus POS, generirano {generated}."));
            n
        },
    }
}

#[derive(Deserialize)]
pub struct MonthlyQuery {
    pub month: Option<String>,
    /// Limit to one company (0 / missing = all companies of the brand).
    #[serde(default)]
    pub company: i64,
}

/// Mjesečni izvještaj za knjigovođu kao PDF: jedna stranica (ili više) po
/// tvrtki branda — promet po poslovnici i načinu plaćanja, PDV po stopama,
/// napojnice po djelatniku.
pub async fn mjesecni_pdf(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<MonthlyQuery>,
) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let (month, start, end) = month_bounds(q.month)?;
    let generated = chrono::Utc::now().with_timezone(&Zagreb).format("%d.%m.%Y. %H:%M").to_string();
    let companies = load_month(&state.pool, s.brand_id, start, end).await?;
    let companies: Vec<&MonthCompany> = companies.iter().filter(|c| q.company == 0 || c.id == q.company).collect();
    if companies.is_empty() {
        return Err(AppError::NotFound);
    }
    let sections: Vec<_> = companies.iter().map(|c| month_section(c, start, &generated)).collect();
    let bytes = crate::pdf::render_report(&format!("Mjesecni izvjestaj {month}"), &sections)?;
    let name = match companies.as_slice() {
        [c] => format!("izvjestaj_{month}_{}.pdf", file_slug(&c.name)),
        _ => format!("izvjestaj_{month}.pdf"),
    };
    Ok(crate::pdf::response(&name, bytes))
}

/// Same report as a ZIP with one PDF per company (for accountants who book
/// each company separately).
pub async fn mjesecni_zip(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<MonthlyQuery>,
) -> AppResult<Response> {
    use std::io::Write;
    s.require(s.role.can_view_reports())?;
    let (month, start, end) = month_bounds(q.month)?;
    let generated = chrono::Utc::now().with_timezone(&Zagreb).format("%d.%m.%Y. %H:%M").to_string();
    let companies = load_month(&state.pool, s.brand_id, start, end).await?;
    if companies.is_empty() {
        return Err(AppError::NotFound);
    }
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for c in &companies {
        let section = month_section(c, start, &generated);
        let bytes = crate::pdf::render_report(&format!("Mjesecni izvjestaj {month} - {}", file_slug(&c.name)), &[section])?;
        zip.start_file(format!("izvjestaj_{month}_{}.pdf", file_slug(&c.name)), opts)
            .map_err(|e| AppError::Bad(format!("ZIP: {e}")))?;
        zip.write_all(&bytes).map_err(|e| AppError::Bad(format!("ZIP: {e}")))?;
    }
    let bytes = zip.finish().map_err(|e| AppError::Bad(format!("ZIP: {e}")))?.into_inner();
    use axum::http::header;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"izvjestaj_{month}.zip\"")),
        ],
        bytes,
    )
        .into_response())
}

/// "Studio Marcela Premium d.o.o." → "Studio-Marcela-Premium-doo" (ASCII file names).
pub(crate) fn file_slug(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in name.chars() {
        let mapped = match ch {
            'č' | 'ć' => 'c', 'Č' | 'Ć' => 'C', 'š' => 's', 'Š' => 'S', 'ž' => 'z', 'Ž' => 'Z', 'đ' => 'd', 'Đ' => 'D',
            c if c.is_ascii_alphanumeric() => c,
            _ => '-',
        };
        if mapped == '-' {
            dash = true;
            continue;
        }
        if dash && !out.is_empty() {
            out.push('-');
        }
        dash = false;
        out.push(mapped);
    }
    out
}
