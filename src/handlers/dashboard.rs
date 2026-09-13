use askama::Template;
use axum::extract::State;
use axum::response::Html;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::AppResult;
use crate::AppState;

pub struct RecentInvoice {
    pub id: i64,
    pub number: String,
    pub time: String,
    pub customer: String,
    pub operator: String,
    pub total: String,
    pub payment: &'static str,
    pub fiscal: &'static str,
}

#[derive(Template)]
#[template(path = "pages/dashboard.html")]
struct Dashboard {
    s: Session,
    active: &'static str,
    today: String,
    today_total: String,
    today_count: i64,
    today_by_payment: Vec<(String, String)>,
    cash_in_drawer: String,
    unfiscalized: i64,
    unfiscalized_scope: &'static str,
    month_total: String,
    month_count: i64,
    month_label: String,
    /// The signed-in operator's own sales today / this month (services, products).
    my_today: String,
    my_today_services: String,
    my_today_products: String,
    my_month: String,
    recent: Vec<RecentInvoice>,
    low_stock: i64,
    open_orders: i64,
    /// Operational alerts: (class "err"/"warn"/"info", text).
    alerts: Vec<(&'static str, String)>,
}

pub async fn index(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    let now = chrono::Utc::now().with_timezone(&Zagreb);
    let (today_total, today_count): (Option<Decimal>, i64) = sqlx::query_as(
        "SELECT SUM(total), COUNT(*) FROM invoices
         WHERE office_id = $1 AND (issued_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date",
    )
    .bind(s.office_id)
    .fetch_one(&state.pool)
    .await?;
    let pay_rows: Vec<(crate::domain::PaymentMethod, Option<Decimal>, Option<Decimal>)> = sqlx::query_as(
        "SELECT payment_method, SUM(total - voucher_amount), SUM(voucher_amount) FROM invoices
         WHERE office_id = $1 AND (issued_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date
         GROUP BY payment_method ORDER BY payment_method",
    )
    .bind(s.office_id)
    .fetch_all(&state.pool)
    .await?;
    let mut today_by_payment: Vec<(String, String)> = vec![];
    let mut voucher_sum = Decimal::ZERO;
    for (p, net, v) in pay_rows {
        if let Some(net) = net.filter(|n| !n.is_zero()) {
            today_by_payment.push((p.label().to_string(), eur(net)));
        }
        voucher_sum += v.unwrap_or_default();
    }
    if !voucher_sum.is_zero() {
        today_by_payment.push(("Poklon bon".into(), eur(voucher_sum)));
    }

    let (month_total, month_count): (Option<Decimal>, i64) = sqlx::query_as(
        "SELECT SUM(total), COUNT(*) FROM invoices
         WHERE office_id = $1 AND date_trunc('month', issued_at AT TIME ZONE 'Europe/Zagreb') = date_trunc('month', now() AT TIME ZONE 'Europe/Zagreb')",
    )
    .bind(s.office_id)
    .fetch_one(&state.pool)
    .await?;

    let cash = super::register::current_cash(&state.pool, s.register_id).await?;

    // Pending fiscalization: brand-wide for managers, this office for cashiers.
    let brand_wide = s.role.can_view_reports();
    let (unfiscalized,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM invoices i JOIN companies c ON c.id = i.company_id
         WHERE (($2 AND c.brand_id = $3) OR (NOT $2 AND i.office_id = $1)) AND i.jir IS NULL AND i.zki IS NOT NULL AND NOT i.is_b2b",
    )
    .bind(s.office_id)
    .bind(brand_wide)
    .bind(s.brand_id)
    .fetch_one(&state.pool)
    .await?;

    // My sales today: services vs products, and this month.
    let (my_today, my_services, my_products): (Option<Decimal>, Option<Decimal>, Option<Decimal>) = sqlx::query_as(
        "SELECT (SELECT SUM(total) FROM invoices WHERE user_id = $1
                   AND (issued_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date),
                (SELECT SUM(ii.line_total) FROM invoice_items ii JOIN invoices i ON i.id = ii.invoice_id
                   LEFT JOIN products p ON p.id = ii.product_id
                   WHERE i.user_id = $1 AND COALESCE(p.is_service, true)
                     AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date),
                (SELECT SUM(ii.line_total) FROM invoice_items ii JOIN invoices i ON i.id = ii.invoice_id
                   JOIN products p ON p.id = ii.product_id
                   WHERE i.user_id = $1 AND NOT p.is_service
                     AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date = (now() AT TIME ZONE 'Europe/Zagreb')::date)",
    )
    .bind(s.sub)
    .fetch_one(&state.pool)
    .await?;
    let (my_month,): (Option<Decimal>,) = sqlx::query_as(
        "SELECT SUM(total) FROM invoices WHERE user_id = $1
           AND date_trunc('month', issued_at AT TIME ZONE 'Europe/Zagreb') = date_trunc('month', now() AT TIME ZONE 'Europe/Zagreb')",
    )
    .bind(s.sub)
    .fetch_one(&state.pool)
    .await?;

    let recent_rows: Vec<(i64, String, chrono::DateTime<chrono::Utc>, Option<String>, String, Decimal, crate::domain::PaymentMethod, Option<String>, Option<String>, Option<i64>, Decimal)> = sqlx::query_as(
        "SELECT i.id, i.display_number, i.issued_at, c.name, u.display_name, i.total, i.payment_method, i.zki, i.jir, i.reversal_of, i.voucher_amount
         FROM invoices i LEFT JOIN customers c ON c.id = i.customer_id JOIN users u ON u.id = i.user_id
         WHERE i.office_id = $1 ORDER BY i.id DESC LIMIT 8",
    )
    .bind(s.office_id)
    .fetch_all(&state.pool)
    .await?;
    let recent = recent_rows
        .into_iter()
        .map(|(id, number, at, cust, oper, total, pay, zki, jir, rev, va)| {
            let local = at.with_timezone(&Zagreb);
            let time = if local.date_naive() == now.date_naive() {
                local.format("%H:%M").to_string()
            } else {
                local.format("%d.%m. %H:%M").to_string()
            };
            RecentInvoice {
                id,
                number,
                time,
                customer: cust.unwrap_or_default(),
                operator: crate::avatar::short_name(&oper),
                total: eur(total),
                payment: if va.is_zero() { pay.label() } else { "Poklon bon" },
                fiscal: if rev.is_some() { "storno" } else if jir.is_some() { "ok" } else if zki.is_some() { "pending" } else { "off" },
            }
        })
        .collect();

    let (low_stock,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM office_products op JOIN products p ON p.id = op.product_id
         WHERE op.office_id = $1 AND op.active AND p.active AND p.deleted_at IS NULL AND NOT p.is_service
           AND op.desired_stock > 0 AND op.stock < op.desired_stock",
    )
    .bind(s.office_id)
    .fetch_one(&state.pool)
    .await?;
    let (open_orders,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM orders WHERE office_id = $1 AND status IN ('draft', 'ordered', 'approved')",
    )
    .bind(s.office_id)
    .fetch_one(&state.pool)
    .await?;

    let mut alerts: Vec<(&'static str, String)> = vec![];

    // Paid web-shop orders waiting to be handed over in this office.
    let web_open = super::web_orders::open_count(&state.pool, s.office_id).await;
    if web_open > 0 {
        alerts.push(("info", format!("{web_open} web narudžb{} čeka preuzimanje u ovom salonu — Web narudžbe.", if web_open == 1 { "a" } else { "i" })));
    }

    // Fiscal certificates: expired / expiring within 30 days (whole brand).
    let certs: Vec<(String, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
        "SELECT name, fiscal_cert_not_after FROM companies
         WHERE brand_id = $1 AND fiscal_env <> 'disabled' AND fiscal_cert_p12 IS NOT NULL",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    let now_utc = chrono::Utc::now();
    for (name, not_after) in certs {
        if let Some(t) = not_after {
            if t < now_utc {
                alerts.push(("err", format!("Fiskalni certifikat tvrtke {name} je istekao — računi se ne mogu fiskalizirati. Naručite novi na FINA-i.")));
            } else if t < now_utc + chrono::Duration::days(30) {
                let days = (t - now_utc).num_days();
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
        let hours = (now_utc - oldest).num_hours();
        let class = if hours >= 36 { "err" } else { "warn" };
        let age = if hours >= 48 { format!("{} dana", hours / 24) } else { format!("{hours} h") };
        alerts.push((class, format!(
            "{n} račun(a) još nije prijavljeno Poreznoj (najstariji prije {age}; rok je 48 h). Provjerite internet i certifikat — slanje se ponavlja automatski."
        )));
    }

    // Napojnice not yet confirmed by CIS: retrying inside the 2-day window
    // is a warning, past it the report is lost and needs the accountant.
    let tips: Option<(i64, i64)> = sqlx::query_as(
        "SELECT COUNT(*) FILTER (WHERE (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= (now() AT TIME ZONE 'Europe/Zagreb')::date - $2),
                COUNT(*) FILTER (WHERE (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date <  (now() AT TIME ZONE 'Europe/Zagreb')::date - $2)
         FROM invoices i JOIN companies c ON c.id = i.company_id
         WHERE c.brand_id = $1 AND i.tip_amount <> 0 AND i.tip_fiscalized_at IS NULL AND NOT i.is_b2b
           AND i.zki IS NOT NULL AND c.fiscal_env <> 'disabled'
           AND (i.tip_error IS NOT NULL OR i.issued_at < now() - interval '1 hour')
         HAVING COUNT(*) > 0",
    )
    .bind(s.brand_id)
    .bind(crate::fiscal::TIP_WINDOW_DAYS as i32)
    .fetch_optional(&state.pool)
    .await?;
    if let Some((retrying, expired)) = tips {
        if retrying > 0 {
            alerts.push(("warn", format!(
                "{retrying} napojnica još nije prijavljeno Poreznoj (rok je 2 dana od računa) — slanje se ponavlja automatski; otvorite račun za detalje (Računi → filter Napojnica)."
            )));
        }
        if expired > 0 {
            alerts.push(("err", format!(
                "{expired} napojnica nije prijavljeno Poreznoj u roku od 2 dana — javite knjigovodstvu (Računi → filter Napojnica)."
            )));
        }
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
        alerts.push(("err", format!("{rejected} eRačun(a) je odbijeno — otvorite račun i provjerite razlog.")));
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
            "Gotovina u blagajni ({} €) prelazi blagajnički maksimum ({} €) — položite višak.",
            eur(cash),
            eur(cash_max)
        )));
    }

    const HR_MONTHS: [&str; 12] = ["siječanj", "veljača", "ožujak", "travanj", "svibanj", "lipanj", "srpanj", "kolovoz", "rujan", "listopad", "studeni", "prosinac"];
    use chrono::Datelike;
    super::html(Dashboard {
        s,
        active: "dashboard",
        today: now.format("%d.%m.%Y.").to_string(),
        today_total: eur(today_total.unwrap_or_default()),
        today_count,
        today_by_payment,
        cash_in_drawer: eur(cash),
        unfiscalized,
        unfiscalized_scope: if brand_wide { "sve poslovnice" } else { "ova poslovnica" },
        month_total: eur(month_total.unwrap_or_default()),
        month_count,
        month_label: HR_MONTHS[now.month0() as usize].to_string(),
        my_today: eur(my_today.unwrap_or_default()),
        my_today_services: eur(my_services.unwrap_or_default()),
        my_today_products: eur(my_products.unwrap_or_default()),
        my_month: eur(my_month.unwrap_or_default()),
        recent,
        low_stock,
        open_orders,
        alerts,
    })
}

#[derive(Template)]
#[template(path = "pages/offline.html")]
struct Offline {}

pub async fn offline() -> AppResult<Html<String>> {
    super::html(Offline {})
}
