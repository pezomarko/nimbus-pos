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
         WHERE {W} GROUP BY 1"
    ))
    .bind(s.brand_id).bind(&from).bind(&to).bind(office)
    .fetch_all(&state.pool)
    .await?;
    let services_total = split.iter().filter(|r| r.0).filter_map(|r| r.1).sum::<Decimal>();
    let products_total = split.iter().filter(|r| !r.0).filter_map(|r| r.1).sum::<Decimal>();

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
                SUM(CASE WHEN COALESCE(p.is_service, true) THEN ii.line_total * i.total / NULLIF(sub.total_lines, 0) END),
                SUM(CASE WHEN NOT COALESCE(p.is_service, true) THEN ii.line_total * i.total / NULLIF(sub.total_lines, 0) END),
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

    // Top services and products by revenue (names as sold).
    let top_sql = format!(
        "SELECT ii.name, SUM(ii.quantity), SUM(ii.line_total * i.total / NULLIF(sub.total_lines, 0))
         FROM invoice_items ii
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         JOIN (SELECT invoice_id, SUM(line_total) AS total_lines FROM invoice_items GROUP BY invoice_id) sub ON sub.invoice_id = i.id
         LEFT JOIN products p ON p.id = ii.product_id
         WHERE {W} AND COALESCE(p.is_service, true) = $5 AND i.reversal_of IS NULL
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
        top_services,
        top_products,
    })
}

// ---------- accountant exports (CSV, ; separator, HR decimal comma) ----------

fn csv_response(filename: &str, body: String) -> Response {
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

fn csv_field(v: &str) -> String {
    if v.contains(';') || v.contains('"') || v.contains('\n') {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

fn csv_num(v: Decimal) -> String {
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

    let heads: Vec<(i64, String, chrono::DateTime<chrono::Utc>, String, Option<String>, Option<String>, String, Decimal, Option<String>, Option<String>, bool, bool, Option<chrono::NaiveDate>, bool, Decimal)> =
        sqlx::query_as(
            "SELECT i.id, i.display_number, i.issued_at, cx.name, c.name, c.oib,
                    i.payment_method::text, i.total, i.jir, i.zki,
                    (i.reversal_of IS NOT NULL), i.is_b2b, i.paid_at, cx.vat_liable, i.voucher_amount
             FROM invoices i
             JOIN companies cx ON cx.id = i.company_id
             LEFT JOIN customers c ON c.id = i.customer_id
             WHERE cx.brand_id = $1 AND i.issued_at >= $2::date AND i.issued_at < ($3::date + 1)
             ORDER BY cx.id, i.id",
        )
        .bind(s.brand_id)
        .bind(&from)
        .bind(&to)
        .fetch_all(&state.pool)
        .await?;

    // Per-invoice per-rate gross sums in one pass.
    let vat_rows: Vec<(i64, Decimal, Decimal)> = sqlx::query_as(
        "SELECT ii.invoice_id, ii.vat_rate, SUM(ii.line_total)::numeric
         FROM invoice_items ii
         JOIN invoices i ON i.id = ii.invoice_id
         JOIN companies cx ON cx.id = i.company_id
         WHERE cx.brand_id = $1 AND i.issued_at >= $2::date AND i.issued_at < ($3::date + 1)
         GROUP BY ii.invoice_id, ii.vat_rate",
    )
    .bind(s.brand_id)
    .bind(&from)
    .bind(&to)
    .fetch_all(&state.pool)
    .await?;
    let mut per_invoice: std::collections::HashMap<i64, Vec<(Decimal, Decimal)>> =
        std::collections::HashMap::new();
    for (iid, rate, gross) in vat_rows {
        per_invoice.entry(iid).or_default().push((rate, gross));
    }

    let mut out = String::from(
        "Tvrtka;Broj računa;Datum;Kupac;OIB kupca;Način plaćanja;Osnovica 25%;PDV 25%;Osnovica 13%;PDV 13%;Osnovica 5%;PDV 5%;Oslobođeno/0%;Ukupno;JIR;ZKI;Storno;B2B (eRačun);Naplaćeno\n",
    );
    for (id, num, at, company, cust, cust_oib, pay, total, jir, zki, storno, b2b, paid, vat_liable, voucher_amount) in heads {
        let rates = per_invoice.remove(&id).unwrap_or_default();
        let items_sum: Decimal = rates.iter().map(|(_, g)| *g).sum();
        let factor = if items_sum.is_zero() { Decimal::ONE } else { total / items_sum };
        let mut bases = [Decimal::ZERO; 3]; // 25, 13, 5
        let mut vats = [Decimal::ZERO; 3];
        let mut exempt = Decimal::ZERO;
        for (rate, gross) in rates {
            let charged = round2(gross * factor);
            if !vat_liable || rate.is_zero() {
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
        let method = crate::domain::PaymentMethod::parse(&pay).map(|p| p.label()).unwrap_or("?");
        let pay_label = if voucher_amount.is_zero() {
            method.to_string()
        } else if total - voucher_amount == Decimal::ZERO {
            "Ostalo (poklon bon)".to_string()
        } else {
            format!("Ostalo (poklon bon {} + {method} {})", csv_num(voucher_amount), csv_num(total - voucher_amount))
        };
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
            csv_field(&company),
            csv_field(&num),
            at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M"),
            csv_field(&cust.unwrap_or_default()),
            cust_oib.unwrap_or_default().trim(),
            pay_label,
            csv_num(bases[0]),
            csv_num(vats[0]),
            csv_num(bases[1]),
            csv_num(vats[1]),
            csv_num(bases[2]),
            csv_num(vats[2]),
            csv_num(exempt),
            csv_num(total),
            jir.unwrap_or_default(),
            zki.unwrap_or_default(),
            if storno { "DA" } else { "" },
            if b2b { "DA" } else { "" },
            paid.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default(),
        ));
    }
    Ok(csv_response(&format!("IRA_{from}_{to}.csv"), out))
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
