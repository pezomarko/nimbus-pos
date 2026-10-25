use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse};
use axum::Form;
use chrono::{DateTime, Datelike, Utc};
use chrono_tz::Europe::Zagreb;
use qrcode::render::svg;
use qrcode::QrCode;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::{eur, round2, vat_split, PaymentMethod};
use crate::error::{AppError, AppResult};
use crate::AppState;

pub struct InvoiceRow {
    pub id: i64,
    pub display_number: String,
    pub issued: String,
    pub time: String,
    pub customer: String,
    pub operator: String,
    pub office: String,
    pub payment: &'static str,
    pub total: String,
    pub tip: String,
    pub fiscal: &'static str, // ok | pending | off | storno | reversed
}

pub const PAGE_SIZE: i64 = 50;

#[derive(Template)]
#[template(path = "pages/invoices.html")]
struct InvoicesPage {
    s: Session,
    active: &'static str,
    rows: Vec<InvoiceRow>,
    from: String,
    to: String,
    q: String,
    pay: String,
    user: i64,
    fiscal: String,
    all_offices: bool,
    users: Vec<(i64, String)>,
    /// Totals over the whole filtered set (not just this page).
    count: i64,
    total: String,
    storno_total: String,
    by_payment: Vec<(String, String)>,
    page: i64,
    pages: i64,
    /// Query string of the current filters without `page` (pager + CSV links).
    qs: String,
    presets: Vec<(&'static str, String, String)>,
    today: String,
}

#[derive(Deserialize, Default)]
pub struct ListQuery {
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub pay: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub user: Option<i64>,
    #[serde(default)]
    pub fiscal: String,
    #[serde(default)]
    pub all_offices: bool,
    #[serde(default)]
    pub page: i64,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub customer: Option<i64>,
    /// Explicit office (reports page export); needs report rights.
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub office: Option<i64>,
}

fn fiscal_badge(zki: &Option<String>, jir: &Option<String>, reversal: &Option<i64>) -> &'static str {
    if reversal.is_some() {
        "storno"
    } else if jir.is_some() {
        "ok"
    } else if zki.is_some() {
        "pending"
    } else {
        "off"
    }
}

struct ListFilters {
    from: String,
    to: String,
    q: String,
    pay: String,
    user: i64,
    fiscal: String,
    all: bool,
    customer: i64,
    /// Office the list is scoped to when `all` is false.
    office: i64,
}

const LIST_WHERE: &str = "
    FROM invoices i
    LEFT JOIN customers c ON c.id = i.customer_id
    JOIN users u ON u.id = i.user_id
    JOIN offices o ON o.id = i.office_id
    JOIN companies cx ON cx.id = i.company_id
    WHERE cx.brand_id = $1 AND ($2 OR i.office_id = $3)
      AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date BETWEEN $4::date AND $5::date
      AND ($6 = '' OR i.display_number ILIKE '%' || $6 || '%' OR c.name ILIKE '%' || $6 || '%'
           OR i.jir = $6 OR i.zki = $6 OR replace(i.total::text, '.', ',') = replace($6, '.', ','))
      AND ($7 = '' OR ($7 = 'voucher' AND i.voucher_amount <> 0) OR ($7 <> 'voucher' AND i.payment_method::text = $7 AND i.voucher_amount = 0))
      AND ($8::bigint = 0 OR i.user_id = $8::bigint)
      AND ($9 = '' OR ($9 = 'pending' AND i.jir IS NULL AND i.zki IS NOT NULL)
           OR ($9 = 'storno' AND i.reversal_of IS NOT NULL) OR ($9 = 'ok' AND i.jir IS NOT NULL)
           OR ($9 = 'tip' AND i.tip_amount <> 0))
      AND ($12::bigint = 0 OR i.customer_id = $12::bigint)";

fn filters(s: &Session, q: ListQuery) -> ListFilters {
    let today = Utc::now().with_timezone(&Zagreb).date_naive();
    let from = q.from.filter(|v| !v.is_empty()).unwrap_or_else(|| today.to_string());
    let to = q.to.filter(|v| !v.is_empty()).unwrap_or_else(|| today.to_string());
    let pay = match q.pay.as_str() {
        "cash" | "card" | "transfer" | "other" | "voucher" => q.pay,
        _ => String::new(),
    };
    let fiscal = match q.fiscal.as_str() {
        "pending" | "storno" | "ok" | "tip" => q.fiscal,
        _ => String::new(),
    };
    let office = q.office.filter(|o| *o > 0 && s.role.can_view_reports());
    ListFilters {
        from,
        to,
        q: q.q.trim().to_string(),
        pay,
        user: q.user.unwrap_or(0),
        fiscal,
        all: (q.all_offices || q.customer.is_some()) && s.role.can_view_reports() && office.is_none(),
        customer: q.customer.unwrap_or(0),
        office: office.unwrap_or(s.office_id),
    }
}

type ListTuple = (i64, String, DateTime<Utc>, Option<String>, String, String, PaymentMethod, Decimal, Option<String>, Option<String>, Option<i64>, Decimal, Decimal, bool);

async fn fetch_rows(state: &AppState, s: &Session, f: &ListFilters, limit: i64, offset: i64) -> AppResult<Vec<InvoiceRow>> {
    let rows: Vec<ListTuple> = sqlx::query_as(&format!(
        "SELECT i.id, i.display_number, i.issued_at, c.name, u.display_name, o.name, i.payment_method, i.total,
                i.zki, i.jir, i.reversal_of, i.voucher_amount, i.tip_amount,
                EXISTS (SELECT 1 FROM invoices r WHERE r.reversal_of = i.id) AS reversed
         {LIST_WHERE} ORDER BY i.id DESC LIMIT $10 OFFSET $11"
    ))
    .bind(s.brand_id).bind(f.all).bind(f.office).bind(&f.from).bind(&f.to)
    .bind(&f.q).bind(&f.pay).bind(f.user).bind(&f.fiscal).bind(limit).bind(offset).bind(f.customer)
    .fetch_all(&state.pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, num, at, cust, oper, office, pay, total, zki, jir, rev, va, tip, reversed)| {
            let local = at.with_timezone(&Zagreb);
            InvoiceRow {
                id,
                display_number: num,
                issued: local.format("%d.%m.%Y").to_string(),
                time: local.format("%H:%M").to_string(),
                customer: cust.unwrap_or_default(),
                operator: oper,
                office,
                payment: if va.is_zero() { pay.label() } else { "Poklon bon" },
                total: eur(total),
                tip: if tip.is_zero() { String::new() } else { eur(tip) },
                fiscal: if reversed { "reversed" } else { fiscal_badge(&zki, &jir, &rev) },
            }
        })
        .collect())
}

pub async fn list(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<ListQuery>,
) -> AppResult<Html<String>> {
    let page = q.page.max(1);
    let f = filters(&s, q);

    let (count, total, cash, card, transfer, voucher, storno): (i64, Option<Decimal>, Option<Decimal>, Option<Decimal>, Option<Decimal>, Option<Decimal>, Option<Decimal>) =
        sqlx::query_as(&format!(
            "SELECT COUNT(*), SUM(i.total),
                    SUM(i.total - i.voucher_amount) FILTER (WHERE i.payment_method = 'cash'),
                    SUM(i.total - i.voucher_amount) FILTER (WHERE i.payment_method = 'card'),
                    SUM(i.total - i.voucher_amount) FILTER (WHERE i.payment_method = 'transfer'),
                    SUM(i.voucher_amount) FILTER (WHERE i.voucher_amount <> 0),
                    SUM(i.total) FILTER (WHERE i.reversal_of IS NOT NULL)
             {LIST_WHERE}"
        ))
        .bind(s.brand_id).bind(f.all).bind(f.office).bind(&f.from).bind(&f.to)
        .bind(&f.q).bind(&f.pay).bind(f.user).bind(&f.fiscal).bind(0i64).bind(0i64).bind(f.customer)
        .fetch_one(&state.pool)
        .await?;
    let mut by_payment = vec![];
    for (label, v) in [("Gotovina", cash), ("Kartica", card), ("Transakcijski račun", transfer), ("Poklon bon", voucher)] {
        if let Some(v) = v.filter(|v| !v.is_zero()) {
            by_payment.push((label.to_string(), eur(v)));
        }
    }
    let pages = ((count + PAGE_SIZE - 1) / PAGE_SIZE).max(1);
    let page = page.min(pages);
    let rows = fetch_rows(&state, &s, &f, PAGE_SIZE, (page - 1) * PAGE_SIZE).await?;

    let users: Vec<(i64, String)> = if s.role.can_view_reports() {
        sqlx::query_as(
            "SELECT DISTINCT u.id, u.display_name FROM invoices i
             JOIN users u ON u.id = i.user_id JOIN companies cx ON cx.id = i.company_id
             WHERE cx.brand_id = $1 AND i.issued_at > now() - interval '1 year' ORDER BY 2",
        )
        .bind(s.brand_id)
        .fetch_all(&state.pool)
        .await?
    } else {
        vec![]
    };

    let today = Utc::now().with_timezone(&Zagreb).date_naive();
    let yesterday = today - chrono::Duration::days(1);
    let month_start = today.with_day(1).unwrap_or(today);
    let prev_month_end = month_start - chrono::Duration::days(1);
    let prev_month_start = prev_month_end.with_day(1).unwrap_or(prev_month_end);
    let presets = vec![
        ("Danas", today.to_string(), today.to_string()),
        ("Jučer", yesterday.to_string(), yesterday.to_string()),
        ("7 dana", (today - chrono::Duration::days(6)).to_string(), today.to_string()),
        ("Ovaj mjesec", month_start.to_string(), today.to_string()),
        ("Prošli mjesec", prev_month_start.to_string(), prev_month_end.to_string()),
    ];
    let qs = format!(
        "from={}&to={}&q={}&pay={}&user={}&fiscal={}&all_offices={}&customer={}",
        f.from, f.to, urlenc(&f.q), f.pay, if f.user > 0 { f.user.to_string() } else { String::new() }, f.fiscal, f.all,
        if f.customer > 0 { f.customer.to_string() } else { String::new() }
    );
    super::html(InvoicesPage {
        s,
        active: "invoices",
        rows,
        from: f.from,
        to: f.to,
        q: f.q,
        pay: f.pay,
        user: f.user,
        fiscal: f.fiscal,
        all_offices: f.all,
        users,
        count,
        total: eur(total.unwrap_or_default()),
        storno_total: storno.filter(|v| !v.is_zero()).map(eur).unwrap_or_default(),
        by_payment,
        page,
        pages,
        qs,
        presets,
        today: today.to_string(),
    })
}

/// Minimal percent-encoding for query-string reuse in templates.
pub fn urlenc(v: &str) -> String {
    let mut out = String::new();
    for b in v.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// CSV of the filtered list (same filters as the page, no paging).
pub async fn list_csv(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<ListQuery>,
) -> AppResult<axum::response::Response> {
    use axum::response::IntoResponse;
    let f = filters(&s, q);
    let rows = fetch_rows(&state, &s, &f, 20_000, 0).await?;
    let mut out = String::from("\u{feff}Broj;Datum;Vrijeme;Poslovnica;Kupac;Djelatnik;Placanje;Iznos;Napojnica;Status\n");
    for r in &rows {
        let status = match r.fiscal {
            "ok" => "fiskaliziran",
            "pending" => "ceka JIR",
            "storno" => "storno",
            "reversed" => "storniran",
            _ => "bez fiskalizacije",
        };
        let esc = |v: &str| v.replace('"', "\"\"");
        out.push_str(&format!(
            "{};{};{};\"{}\";\"{}\";\"{}\";{};{};{};{}\n",
            r.display_number, r.issued, r.time, esc(&r.office), esc(&r.customer), esc(&r.operator), r.payment, r.total, r.tip, status
        ));
    }
    let name = format!("racuni_{}_{}.csv", f.from, f.to);
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (axum::http::header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        ],
        out,
    )
        .into_response())
}

#[derive(Template)]
#[template(path = "pages/invoice_detail.html")]
struct DetailPage {
    s: Session,
    active: &'static str,
    id: i64,
    display_number: String,
    issued: String,
    office: String,
    payment: &'static str,
    total: String,
    tip: String,
    tip_method: &'static str,
    /// "ok" | "pending" | "error" | "off" — CIS confirmation of the tip.
    tip_state: &'static str,
    tip_error: String,
    tip_fiscalized_at: String,
    tip_added: bool,
    can_add_tip: bool,
    tip_print_html: String,
    tendered: String,
    change: String,
    voucher_amount: String,
    customer: String,
    customer_id: Option<i64>,
    customer_oib: String,
    customer_card: String,
    buyer_ref: String,
    operator: String,
    zki: String,
    jir: String,
    fiscal: &'static str,
    fiscalized_at: String,
    fiscal_error: String,
    is_storno: bool,
    is_b2b: bool,
    is_transfer: bool,
    /// The receipt this one reverses / the storno that reversed this one.
    storno_of: Option<(i64, String)>,
    storno_by: Option<(i64, String)>,
    can_storno: bool,
    can_attach: bool,
    items: Vec<(String, String, String, String)>, // name, qty, price, total
    /// "PDV 25%" row for legacy wshp fakture whose lines are net ("" = none).
    vat_row: (String, String),
    /// Datum isporuke as ISO (input value) and display; "" = same as issue date.
    delivery_iso: String,
    delivery_display: String,
    can_edit_delivery: bool,
    receipt_html: String,
    print_html: String,
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    #[derive(sqlx::FromRow)]
    struct Row {
        num: String,
        at: DateTime<Utc>,
        pay: PaymentMethod,
        total: Decimal,
        cust: Option<String>,
        cust_id: Option<i64>,
        cust_oib: Option<String>,
        cust_card: Option<String>,
        oper: String,
        office: String,
        zki: Option<String>,
        jir: Option<String>,
        ferr: Option<String>,
        rev: Option<i64>,
        rev_num: Option<String>,
        by_id: Option<i64>,
        by_num: Option<String>,
        buyer_ref: Option<String>,
        voucher_amount: Decimal,
        tip: Decimal,
        tip_method: Option<PaymentMethod>,
        tip_fiscalized_at: Option<DateTime<Utc>>,
        tip_error: Option<String>,
        tip_added_at: Option<DateTime<Utc>>,
        fiscal_env: String,
        tendered: Option<Decimal>,
        fiscalized_at: Option<DateTime<Utc>>,
        is_b2b: bool,
        delivery_date: Option<chrono::NaiveDate>,
    }
    let row: Option<Row> = sqlx::query_as(
        "SELECT i.display_number AS num, i.issued_at AS at, i.payment_method AS pay, i.total, c.name AS cust,
                i.customer_id AS cust_id, c.oib AS cust_oib, c.loyalty_card_uid AS cust_card,
                u.display_name AS oper, o.name AS office, i.zki, i.jir, i.fiscal_error AS ferr,
                i.reversal_of AS rev, orig.display_number AS rev_num, by.id AS by_id, by.display_number AS by_num,
                i.buyer_ref, i.voucher_amount, i.tip_amount AS tip, i.tip_method, i.tip_fiscalized_at, i.tip_error,
                i.tip_added_at, cx.fiscal_env, i.tendered, i.fiscalized_at, i.is_b2b, i.delivery_date
         FROM invoices i
         LEFT JOIN customers c ON c.id = i.customer_id
         JOIN users u ON u.id = i.user_id
         JOIN offices o ON o.id = i.office_id
         JOIN companies cx ON cx.id = i.company_id
         LEFT JOIN invoices orig ON orig.id = i.reversal_of
         LEFT JOIN invoices by ON by.reversal_of = i.id
         WHERE i.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(r) = row else { return Err(AppError::NotFound) };

    let items: Vec<(String, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT name, quantity, unit_price, line_total FROM invoice_items WHERE invoice_id = $1 ORDER BY id",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    // Legacy wshp fakture store net lines and a gross total (POS sales are
    // gross, total ≤ Σ lines) — show the PDV that bridges the two.
    let items_sum: Decimal = items.iter().map(|i| i.3).sum();
    let vat_row = if r.total > items_sum * Decimal::new(11, 1) && !items_sum.is_zero() {
        ("Ukupno bez PDV-a / PDV".to_string(), format!("{} € / {} €", eur(items_sum), eur(r.total - items_sum)))
    } else {
        (String::new(), String::new())
    };

    let receipt_html = render_receipt(&state, id).await?;
    let print_html = super::print::buttons_for_invoice(&state, &s, id, false).await?;
    let fiscal = fiscal_badge(&r.zki, &r.jir, &r.rev);
    let due = r.total - r.voucher_amount + r.tip;
    let is_storno = r.rev.is_some();
    let can_edit_delivery = r.pay == PaymentMethod::Transfer && !is_storno && s.role.can_sell();
    let reversed = r.by_id.is_some();
    let tip_print_html = if r.tip.is_zero() {
        String::new()
    } else {
        super::print::buttons_for_tip(&state, &s, id).await?
    };
    super::html(DetailPage {
        can_storno: !is_storno && !reversed && (s.role.can_view_reports() || s.role.can_sell()),
        can_attach: !r.is_b2b && !is_storno && !reversed && s.role.can_sell(),
        can_add_tip: !r.is_b2b && !is_storno && !reversed && r.tip.is_zero() && s.role.can_sell()
            && crate::fiscal::tip_window_open(r.at),
        tip_method: r.tip_method.map(|m| m.label()).unwrap_or(""),
        tip_state: tip_state(r.fiscal_env == "disabled" || r.zki.is_none(), r.tip_fiscalized_at.is_some(), r.tip_error.is_some()),
        tip_error: r.tip_error.unwrap_or_default(),
        tip_fiscalized_at: r.tip_fiscalized_at.map(|t| t.with_timezone(&Zagreb).format("%d.%m.%Y. %H:%M").to_string()).unwrap_or_default(),
        tip_added: r.tip_added_at.is_some(),
        tip_print_html,
        s,
        active: "invoices",
        id,
        display_number: r.num,
        issued: r.at.with_timezone(&Zagreb).format("%d.%m.%Y. %H:%M").to_string(),
        office: r.office,
        payment: if r.voucher_amount.is_zero() { r.pay.label() } else if due.is_zero() { "Poklon bon" } else { r.pay.label() },
        total: eur(r.total),
        tip: if r.tip.is_zero() { String::new() } else { eur(r.tip) },
        tendered: r.tendered.map(eur).unwrap_or_default(),
        change: r.tendered.filter(|t| *t >= due).map(|t| eur(t - due)).unwrap_or_default(),
        voucher_amount: if r.voucher_amount.is_zero() { String::new() } else { eur(r.voucher_amount) },
        customer: r.cust.unwrap_or_default(),
        customer_id: r.cust_id,
        customer_oib: r.cust_oib.map(|v| v.trim().to_string()).unwrap_or_default(),
        customer_card: r.cust_card.unwrap_or_default(),
        buyer_ref: r.buyer_ref.unwrap_or_default(),
        operator: r.oper,
        fiscal,
        fiscalized_at: r.fiscalized_at.map(|t| t.with_timezone(&Zagreb).format("%d.%m.%Y. %H:%M").to_string()).unwrap_or_default(),
        zki: r.zki.unwrap_or_default(),
        jir: r.jir.unwrap_or_default(),
        fiscal_error: r.ferr.unwrap_or_default(),
        is_storno,
        is_b2b: r.is_b2b,
        is_transfer: r.pay == PaymentMethod::Transfer,
        storno_of: r.rev.zip(r.rev_num),
        storno_by: r.by_id.zip(r.by_num),
        vat_row,
        delivery_iso: r.delivery_date.map(|d| d.to_string()).unwrap_or_default(),
        delivery_display: r.delivery_date.map(|d| d.format("%d.%m.%Y.").to_string()).unwrap_or_default(),
        can_edit_delivery,
        items: items
            .into_iter()
            .map(|(n, q, p, t)| (n, q.normalize().to_string(), eur(p), eur(t)))
            .collect(),
        receipt_html,
        print_html,
    })
}

#[derive(Deserialize)]
pub struct AttachForm {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub customer_id: Option<i64>,
}

/// Attach (or detach) a customer after the sale — a client asking for an R1
/// receipt or presenting a loyalty card once the receipt is already issued.
/// The fiscal message is unaffected (the buyer is not part of a B2C receipt);
/// reprints and the PDF carry the buyer block.
pub async fn set_customer(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    axum::Form(f): axum::Form<AttachForm>,
) -> AppResult<axum::response::Response> {
    s.require(s.role.can_sell())?;
    let ok: Option<(bool, Option<i64>)> = sqlx::query_as(
        "SELECT i.is_b2b, i.reversal_of FROM invoices i JOIN companies cx ON cx.id = i.company_id
         WHERE i.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((is_b2b, rev)) = ok else { return Err(AppError::NotFound) };
    if is_b2b || rev.is_some() {
        return Err(AppError::Bad("Kupac se ne može mijenjati na ovom računu.".into()));
    }
    if let Some(cid) = f.customer_id {
        let owned: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM customers WHERE id = $1 AND brand_id = $2 AND active")
                .bind(cid)
                .bind(s.brand_id)
                .fetch_optional(&state.pool)
                .await?;
        if owned.is_none() {
            return Err(AppError::Bad("Kupac nije pronađen.".into()));
        }
    }
    sqlx::query("UPDATE invoices SET customer_id = $2 WHERE id = $1")
        .bind(id)
        .bind(f.customer_id)
        .execute(&state.pool)
        .await?;
    Ok(super::hx_redirect(&format!("/invoices/{id}")))
}

#[derive(Deserialize)]
pub struct DeliveryForm {
    #[serde(default)]
    pub delivery_date: String,
}

/// Set / clear datum isporuke after issue (transfer invoices). Not part of
/// the fiscal message; the PDF and a not-yet-sent eRačun pick it up.
pub async fn set_delivery_date(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    axum::Form(f): axum::Form<DeliveryForm>,
) -> AppResult<axum::response::Response> {
    s.require(s.role.can_sell())?;
    let date = match f.delivery_date.trim() {
        "" => None,
        v => Some(
            chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d")
                .map_err(|_| AppError::Bad("Neispravan datum isporuke.".into()))?,
        ),
    };
    let n = sqlx::query(
        "UPDATE invoices i SET delivery_date = $2 FROM companies cx
         WHERE i.id = $1 AND cx.id = i.company_id AND cx.brand_id = $3 AND i.reversal_of IS NULL",
    )
    .bind(id)
    .bind(date)
    .bind(s.brand_id)
    .execute(&state.pool)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    Ok(super::hx_redirect(&format!("/invoices/{id}")))
}

#[derive(Template)]
#[template(path = "partials/invoice_customer_results.html")]
struct AttachResults {
    invoice_id: i64,
    results: Vec<(i64, String, String)>,
}

#[derive(Deserialize)]
pub struct AttachSearch {
    #[serde(default)]
    pub q: String,
}

pub async fn customer_search(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Query(q): Query<AttachSearch>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let q = q.q.trim().to_string();
    if q.len() < 2 {
        return super::html(AttachResults { invoice_id: id, results: vec![] });
    }
    let rows: Vec<(i64, String, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, name, loyalty_card_uid, oib, phone FROM customers
         WHERE brand_id = $1 AND active
           AND (name ILIKE '%' || $2 || '%' OR lower(loyalty_card_uid) = lower($2) OR oib = $2 OR phone ILIKE '%' || $2 || '%')
         ORDER BY (lower(loyalty_card_uid) = lower($2)) DESC, name LIMIT 8",
    )
    .bind(s.brand_id)
    .bind(&q)
    .fetch_all(&state.pool)
    .await?;
    let results = rows
        .into_iter()
        .map(|(cid, name, card, oib, phone)| {
            let hint = [card.map(|c| format!("kartica {c}")), oib.map(|o| format!("OIB {}", o.trim())), phone]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            (cid, name, hint)
        })
        .collect();
    super::html(AttachResults { invoice_id: id, results })
}

#[derive(Template)]
#[template(path = "partials/receipt.html")]
pub struct Receipt {
    pub company: String,
    pub company_addr: String,
    pub company_oib: String,
    pub office: String,
    /// Adresa poslovnog prostora u kojem je račun izdan (obavezan podatak).
    pub office_addr: String,
    pub display_number: String,
    pub issued: String,
    pub operator: String,
    pub payment: &'static str,
    pub items: Vec<(String, String, String, String)>,
    pub subtotal: String,
    pub discount: String,
    pub has_discount: bool,
    pub vat_lines: Vec<(String, String, String)>, // rate, base, amount
    pub vat_liable: bool,
    pub total: String,
    /// Napojnica — "" when none.
    pub tip: String,
    /// With a tip: "Za naplatu karticom" / "… gotovinom" and receipt + tip,
    /// the amount keyed into the terminal. "" without a tip.
    pub charge_label: String,
    pub charge: String,
    /// Cash tender: Uplaćeno/Povrat lines ("" when not recorded).
    pub tendered: String,
    pub change: String,
    pub zki: String,
    pub jir: String,
    pub qr_svg: String,
    /// Raw fiscal verification URL — the ESC/POS renderer prints this as a
    /// native QR instead of the SVG.
    pub qr_data: String,
    /// Poklon bon payment block (empty when the sale used no voucher): one
    /// line per voucher — label "Poklon bon PB-17/2026 SM-A7K3-····-M",
    /// amount drawn, balance left — and the remainder paid by `rest_label`.
    pub voucher_lines: Vec<(String, String, String)>,
    pub rest_label: String,
    pub rest_amount: String,
    /// Buyer block (R1 / loyalty): "" when the sale has no customer.
    pub customer_name: String,
    pub customer_addr: String,
    pub customer_oib: String,
    pub customer_card: String,
    /// Predujam: "RAČUN ZA PREDUJAM" header line when a deposit was sold on
    /// this receipt; "" otherwise (a deduction is visible from its line name).
    pub deposit_note: String,
}

/// Load receipt data for an invoice (shared by the HTML and ESC/POS renderers).
pub async fn load_receipt(state: &AppState, invoice_id: i64) -> AppResult<Receipt> {
    #[derive(sqlx::FromRow)]
    struct Row {
        cname: String,
        caddr: String,
        coib: String,
        oname: String,
        oaddr: String,
        num: String,
        at: DateTime<Utc>,
        pay: PaymentMethod,
        total: Decimal,
        disc: Decimal,
        zki: Option<String>,
        jir: Option<String>,
        oper: String,
        vat_liable: bool,
        tip: Decimal,
        tip_method: Option<PaymentMethod>,
        tendered: Option<Decimal>,
        voucher_amount: Decimal,
        cust_name: Option<String>,
        cust_addr: Option<String>,
        cust_oib: Option<String>,
        cust_card: Option<String>,
    }
    let row: Option<Row> =
        sqlx::query_as(
            "SELECT co.name AS cname, co.address || ', ' || co.city AS caddr, co.oib AS coib, o.name AS oname,
                    trim(both ', ' FROM o.address || ', ' || o.city) AS oaddr, i.display_number AS num,
                    i.issued_at AS at, i.payment_method AS pay, i.total, i.discount_total AS disc, i.zki, i.jir,
                    u.display_name AS oper, co.vat_liable, i.tip_amount AS tip, i.tip_method, i.tendered, i.voucher_amount,
                    c.name AS cust_name, c.address AS cust_addr, c.oib AS cust_oib, c.loyalty_card_uid AS cust_card
             FROM invoices i
             JOIN companies co ON co.id = i.company_id
             JOIN offices o ON o.id = i.office_id
             JOIN users u ON u.id = i.user_id
             LEFT JOIN customers c ON c.id = i.customer_id
             WHERE i.id = $1",
        )
        .bind(invoice_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some(Row { cname, caddr, coib, oname, oaddr, num, at, pay, total, disc, zki, jir, oper, vat_liable, tip, tip_method, tendered, voucher_amount, cust_name, cust_addr, cust_oib, cust_card }) = row
    else {
        return Err(AppError::NotFound);
    };
    let vouchers = if voucher_amount.is_zero() {
        vec![]
    } else {
        super::vouchers::receipt_vouchers(&state.pool, invoice_id).await?
    };
    let has_voucher = !vouchers.is_empty();
    let deposit_note = match super::deposits::sold_on_invoice(&state.pool, invoice_id).await? {
        Some(sum) if !sum.is_zero() => format!(
            "RAČUN ZA PREDUJAM {} € — odbija se na računu za uslugu (vrijedi {} dana).",
            eur(sum),
            super::deposits::DEFAULT_VALID_DAYS
        ),
        _ => String::new(),
    };
    // Cash due after the voucher — Uplaćeno/Povrat relate to this, not to the
    // total — plus the tip, which follows the remainder's payment method.
    let due = total - voucher_amount + tip;
    let (charge_label, charge) = charge_line(tip, tip_method, due);

    let items: Vec<(String, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT name, quantity, unit_price, line_total FROM invoice_items WHERE invoice_id = $1 ORDER BY id",
    )
    .bind(invoice_id)
    .fetch_all(&state.pool)
    .await?;

    let subtotal: Decimal = items.iter().map(|i| i.3).sum();

    // VAT recap by rate over the charged (post-discount) amounts.
    let vat_rows: Vec<(Decimal, Decimal)> = sqlx::query_as(
        "SELECT vat_rate, SUM(line_total)::numeric FROM invoice_items WHERE invoice_id = $1 GROUP BY vat_rate ORDER BY vat_rate",
    )
    .bind(invoice_id)
    .fetch_all(&state.pool)
    .await?;
    let factor = if subtotal.is_zero() { Decimal::ONE } else { total / subtotal };
    let vat_lines = vat_rows
        .into_iter()
        .map(|(rate, gross)| {
            let charged = round2(gross * factor);
            let (base, vat) = vat_split(charged, rate);
            (format!("{}%", rate.normalize()), eur(base), eur(vat))
        })
        .collect();

    let (qr_svg, qr_data) = match &zki {
        Some(z) => {
            let url = crate::fiscal::qr_url(jir.as_deref(), z, at, total);
            let svg = QrCode::new(url.as_bytes())
                .map(|code| {
                    code.render::<svg::Color>()
                        .min_dimensions(128, 128)
                        .quiet_zone(false)
                        .build()
                })
                .unwrap_or_default();
            (svg, url)
        }
        None => (String::new(), String::new()),
    };

    Ok(Receipt {
        company: cname,
        company_addr: caddr,
        company_oib: coib.trim().to_string(),
        office: oname,
        office_addr: oaddr,
        display_number: num,
        issued: at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M:%S").to_string(),
        operator: oper,
        payment: if has_voucher { "Ostalo" } else { pay.label() },
        items: items
            .into_iter()
            .map(|(n, q, p, t)| (n, q.normalize().to_string(), eur(p), eur(t)))
            .collect(),
        subtotal: eur(subtotal),
        discount: eur(disc),
        has_discount: disc > Decimal::ZERO,
        vat_lines,
        vat_liable,
        total: eur(total),
        tip: if tip.is_zero() { String::new() } else { eur(tip) },
        charge_label,
        charge,
        tendered: tendered.map(eur).unwrap_or_default(),
        change: tendered
            .filter(|t| *t >= due)
            .map(|t| eur(t - due))
            .unwrap_or_default(),
        zki: zki.unwrap_or_default(),
        jir: jir.unwrap_or_default(),
        qr_svg,
        qr_data,
        voucher_lines: vouchers.into_iter().map(|v| (v.label, v.amount, v.rest)).collect(),
        rest_label: if has_voucher && !due.is_zero() { pay.label().to_string() } else { String::new() },
        rest_amount: if has_voucher && !due.is_zero() { eur(due) } else { String::new() },
        deposit_note,
        customer_name: cust_name.unwrap_or_default(),
        customer_addr: cust_addr.unwrap_or_default(),
        customer_oib: cust_oib.map(|v| v.trim().to_string()).unwrap_or_default(),
        customer_card: cust_card.unwrap_or_default(),
    })
}

/// "Za naplatu karticom" / "Za naplatu gotovinom" + amount when a tip rides
/// along with the receipt (the terminal gets one transaction for both);
/// ("", "") without a tip.
pub fn charge_line(tip: Decimal, tip_method: Option<PaymentMethod>, due: Decimal) -> (String, String) {
    if tip.is_zero() {
        return (String::new(), String::new());
    }
    let label = match tip_method {
        Some(PaymentMethod::Card) => "Za naplatu karticom",
        Some(PaymentMethod::Transfer) => "Za naplatu (transakcijski)",
        _ => "Za naplatu gotovinom",
    };
    (label.to_string(), eur(due))
}

/// Potvrda o napojnici — the slip printed when a tip is recorded after the
/// receipt (or reprinted from the archive): ties the tip to the receipt.
#[derive(Template)]
#[template(path = "partials/tip_slip.html")]
pub struct TipSlip {
    pub company: String,
    pub company_addr: String,
    pub company_oib: String,
    pub office: String,
    pub display_number: String,
    pub issued: String,
    pub operator: String,
    pub tip: String,
    pub method: &'static str,
    pub recorded: String,
    pub jir: String,
    /// "ok" (confirmed by CIS), "pending", "error", "off".
    pub state: String,
}

pub async fn load_tip_slip(state: &AppState, invoice_id: i64) -> AppResult<TipSlip> {
    let row: Option<(String, String, String, String, String, DateTime<Utc>, String, Decimal, Option<PaymentMethod>, Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<String>, Option<String>, Option<String>, String)> =
        sqlx::query_as(
            "SELECT co.name, co.address || ', ' || co.city, co.oib, o.name, i.display_number, i.issued_at,
                    u.display_name, i.tip_amount, i.tip_method, i.tip_added_at, i.tip_fiscalized_at,
                    i.tip_error, i.jir, i.zki, co.fiscal_env
             FROM invoices i
             JOIN companies co ON co.id = i.company_id
             JOIN offices o ON o.id = i.office_id
             JOIN users u ON u.id = i.user_id
             WHERE i.id = $1 AND i.tip_amount <> 0",
        )
        .bind(invoice_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((company, company_addr, company_oib, office, display_number, issued_at, operator, tip, method, added_at, fisc_at, err, jir, zki, env)) = row
    else {
        return Err(AppError::NotFound);
    };
    let state_str = tip_state(env == "disabled" || zki.is_none(), fisc_at.is_some(), err.is_some());
    Ok(TipSlip {
        company,
        company_addr,
        company_oib: company_oib.trim().to_string(),
        office,
        display_number,
        issued: issued_at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
        operator,
        tip: eur(tip),
        method: method.unwrap_or(PaymentMethod::Cash).label(),
        recorded: added_at.unwrap_or(issued_at).with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
        jir: jir.unwrap_or_default(),
        state: state_str.to_string(),
    })
}

/// Badge state of a tip's CIS confirmation.
fn tip_state(fiscal_off: bool, confirmed: bool, has_error: bool) -> &'static str {
    if fiscal_off {
        "off"
    } else if confirmed {
        "ok"
    } else if has_error {
        "error"
    } else {
        "pending"
    }
}

#[derive(Deserialize)]
pub struct TipForm {
    #[serde(default)]
    pub amount: String,
    #[serde(default)]
    pub method: String,
}

/// POST /invoices/{id}/tip — record a napojnica given after the receipt was
/// issued (one per receipt, within CIS's 2-day window) and report it to CIS
/// right away. The card terminal charges the tip as its own transaction.
pub async fn add_tip(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(form): Form<TipForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell())?;
    let amount = form
        .amount
        .trim()
        .replace(',', ".")
        .parse::<Decimal>()
        .ok()
        .map(round2)
        .filter(|t| *t > Decimal::ZERO && *t < Decimal::from(10_000))
        .ok_or(AppError::Bad("Neispravan iznos napojnice.".into()))?;
    let method = match form.method.as_str() {
        "card" => PaymentMethod::Card,
        "cash" => PaymentMethod::Cash,
        _ => return Err(AppError::Bad("Odaberite način plaćanja napojnice.".into())),
    };
    let row: Option<(DateTime<Utc>, Decimal, bool, bool, bool)> = sqlx::query_as(
        "SELECT i.issued_at, i.tip_amount, i.is_b2b, i.reversal_of IS NOT NULL,
                EXISTS (SELECT 1 FROM invoices s WHERE s.reversal_of = i.id)
         FROM invoices i JOIN companies cx ON cx.id = i.company_id
         WHERE i.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((issued_at, existing, is_b2b, is_storno, reversed)) = row else { return Err(AppError::NotFound) };
    if is_b2b || is_storno || reversed {
        return Err(AppError::Bad("Na ovaj račun se ne može dodati napojnica.".into()));
    }
    if !existing.is_zero() {
        return Err(AppError::Bad("Račun već ima evidentiranu napojnicu.".into()));
    }
    if !crate::fiscal::tip_window_open(issued_at) {
        return Err(AppError::Bad(format!(
            "Napojnica se može prijaviti najkasnije {} dana od datuma računa — rok je istekao.",
            crate::fiscal::TIP_WINDOW_DAYS
        )));
    }
    let updated = sqlx::query(
        "UPDATE invoices SET tip_amount = $2, tip_method = $3, tip_added_at = now(), tip_error = NULL
         WHERE id = $1 AND tip_amount = 0",
    )
    .bind(id)
    .bind(amount)
    .bind(method)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::Bad("Račun već ima evidentiranu napojnicu.".into()));
    }
    tracing::info!(invoice = id, user = s.sub, amount = %amount, method = ?method, "napojnica added after sale");
    // Report now; a failure stays in tip_error and the sweeper retries.
    let msg = match crate::fiscal::fiscalize_tip(&state.pool, &state.http, id).await {
        Ok(true) => "Napojnica evidentirana i prijavljena Poreznoj upravi.".to_string(),
        Ok(false) => "Napojnica evidentirana.".to_string(),
        Err(e) => format!("Napojnica evidentirana, prijava PU nije uspjela: {e} — ponavlja se automatski."),
    };
    Ok(([("HX-Refresh", "true")], super::toast(&msg), Html(String::new())))
}

/// POST /invoices/{id}/tip/fiscalize — manual retry of the tip report.
pub async fn tip_retry(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let ok: Option<(i64,)> =
        sqlx::query_as("SELECT i.id FROM invoices i JOIN companies cx ON cx.id = i.company_id WHERE i.id = $1 AND cx.brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    if ok.is_none() {
        return Err(AppError::NotFound);
    }
    let msg = match crate::fiscal::fiscalize_tip(&state.pool, &state.http, id).await {
        Ok(true) => "Napojnica prijavljena Poreznoj upravi.".to_string(),
        Ok(false) => "Nema što prijaviti (napojnica već prijavljena, račun bez JIR-a ili fiskalizacija isključena).".to_string(),
        Err(e) => format!("Prijava nije uspjela: {e}"),
    };
    Ok(([("HX-Refresh", "true")], super::toast(&msg), Html(String::new())))
}

/// Render the printable receipt for an invoice (shared by POS checkout and archive).
pub async fn render_receipt(state: &AppState, invoice_id: i64) -> AppResult<String> {
    let tpl = load_receipt(state, invoice_id).await?;
    tpl.render().map_err(|e| AppError::Bad(e.to_string()))
}

#[derive(Template)]
#[template(path = "pages/receipt_page.html")]
struct ReceiptPage {
    receipt_html: String,
}

pub async fn receipt(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    // Scope check: the invoice must belong to the session's company.
    let ok: Option<(i64,)> =
        sqlx::query_as("SELECT i.id FROM invoices i JOIN companies cx ON cx.id = i.company_id WHERE i.id = $1 AND cx.brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    if ok.is_none() {
        return Err(AppError::NotFound);
    }
    let receipt_html = render_receipt(&state, id).await?;
    super::html(ReceiptPage { receipt_html })
}

/// Storno: a full reversal invoice (negated amounts) with its own fiscal number.
pub async fn storno(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_view_reports() || s.role.can_sell())?;
    // A web shop receipt whose order still waits in the salon is reversed by
    // cancelling the order (that also releases the reservation and keeps the
    // order ↔ receipt pair consistent).
    let open_web: Option<(String,)> =
        sqlx::query_as("SELECT order_ref FROM web_orders WHERE invoice_id = $1 AND status = 'paid'")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?;
    if let Some((order_ref,)) = open_web {
        return Err(AppError::Bad(format!(
            "Račun web narudžbe {order_ref} — stornira se otkazivanjem narudžbe (Web narudžbe → Otkaži); tada se oslobađa i rezervacija."
        )));
    }
    let (new_id, display_number) = storno_inner(&state, &s, id).await?;
    Ok(Html(format!(
        "<div class=\"alert ok\">Storno izdan: <a href=\"/invoices/{new_id}\">{display_number}</a></div>"
    )))
}

/// Issue the reversal of invoice `id` from the session's register, as the
/// session's operator. Returns the storno's id and display number. Shared by
/// the invoice page and the automatic storno of a cancelled web order.
pub async fn storno_inner(state: &AppState, s: &Session, id: i64) -> AppResult<(i64, String)> {
    // A storno is a fiscal receipt of its own — the operator needs an OIB.
    let operator_oib = s.require_fiscal_oib()?;
    let orig: Option<(i64, i64, Decimal, Decimal, PaymentMethod, Option<i64>, Option<i64>, bool, Option<String>, Decimal)> = sqlx::query_as(
        "SELECT i.company_id, i.office_id, i.total, i.discount_total, i.payment_method, i.reversal_of,
                i.customer_id, i.is_b2b, i.buyer_ref, i.voucher_amount
         FROM invoices i JOIN companies cx ON cx.id = i.company_id
         WHERE i.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((company_id, office_id, total, disc, payment, rev, customer_id, is_b2b, buyer_ref, voucher_amount)) = orig else {
        return Err(AppError::NotFound);
    };
    if rev.is_some() {
        return Err(AppError::Bad("Storno računa se ne može stornirati.".into()));
    }
    let already: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM invoices WHERE reversal_of = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?;
    if already.is_some() {
        return Err(AppError::Bad("Račun je već storniran.".into()));
    }

    let mut tx = state.pool.begin().await?;
    // Predujam: a deposit receipt's storno refunds the deposit (refused once
    // used); a service receipt's storno reopens the deposit it deducted.
    super::deposits::on_storno_in_tx(&mut tx, s, id).await?;
    let year = Utc::now().with_timezone(&Zagreb).format("%Y").to_string().parse::<i32>().unwrap();
    let (number,): (i32,) = sqlx::query_as(
        "INSERT INTO invoice_counters (register_id, year, last_number) VALUES ($1, $2, 1)
         ON CONFLICT (register_id, year)
         DO UPDATE SET last_number = invoice_counters.last_number + 1
         RETURNING last_number",
    )
    .bind(s.register_id)
    .bind(year)
    .fetch_one(&mut *tx)
    .await?;
    let (premises, device): (String, i32) = sqlx::query_as(
        "SELECT o.premises_code, r.device_code FROM registers r
         JOIN offices o ON o.id = r.office_id WHERE r.id = $1",
    )
    .bind(s.register_id)
    .fetch_one(&mut *tx)
    .await?;
    let display_number = format!("{number}/{premises}/{device}");

    let (new_id,): (i64,) = sqlx::query_as(
        "INSERT INTO invoices (company_id, office_id, register_id, user_id, number, year,
                               display_number, payment_method, total, discount_total, reversal_of,
                               customer_id, is_b2b, buyer_ref, voucher_amount)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15) RETURNING id",
    )
    .bind(company_id)
    .bind(office_id)
    .bind(s.register_id)
    .bind(s.sub)
    .bind(number)
    .bind(year)
    .bind(&display_number)
    .bind(payment)
    .bind(-total)
    .bind(-disc)
    .bind(id)
    .bind(customer_id)
    .bind(is_b2b)
    .bind(&buyer_ref)
    .bind(-voucher_amount)
    .fetch_one(&mut *tx)
    .await?;

    // The voucher part goes back on the voucher(s) (never out of the drawer).
    super::vouchers::reverse_in_tx(&mut tx, s, id, new_id).await?;

    sqlx::query(
        "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total)
         SELECT $2, product_id, name, -quantity, unit_price, discount_pct, vat_rate, -line_total
         FROM invoice_items WHERE invoice_id = $1",
    )
    .bind(id)
    .bind(new_id)
    .execute(&mut *tx)
    .await?;

    // Returned goods go back to stock (services too — their usage-tracking
    // stock must climb back so most-used ordering stays honest). A web shop
    // receipt never moved stock at its own (web) office: the goods are
    // reserved at the pickup salon and released by the order's cancellation.
    let web_sale: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM web_orders WHERE invoice_id = $1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if !web_sale {
        sqlx::query(
            "UPDATE office_products op SET stock = op.stock + ii.quantity
             FROM invoice_items ii
             WHERE ii.invoice_id = $1 AND ii.product_id IS NOT NULL
               AND op.office_id = $2 AND op.product_id = ii.product_id",
        )
        .bind(id)
        .bind(office_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, invoice_id)
             SELECT $2, ii.product_id, $3, 'storno', ii.quantity, op.stock, $4
             FROM invoice_items ii
             JOIN office_products op ON op.office_id = $2 AND op.product_id = ii.product_id
             WHERE ii.invoice_id = $1",
        )
        .bind(id)
        .bind(office_id)
        .bind(s.sub)
        .bind(new_id)
        .execute(&mut *tx)
        .await?;
    }

    // ZKI for the reversal. B2B invoices live in the eRačun world: their
    // storno goes out as a CreditNote through ePoslovanje, never to CIS.
    if let Some(ctx) = (!is_b2b)
        .then_some(crate::fiscal::FiscalContext::load(&state.pool, company_id).await?)
        .flatten()
    {
        let issued_at: (DateTime<Utc>,) =
            sqlx::query_as("SELECT issued_at FROM invoices WHERE id = $1")
                .bind(new_id)
                .fetch_one(&mut *tx)
                .await?;
        let inv = crate::fiscal::FiscalInvoice {
            issued_at: issued_at.0,
            number,
            premises_code: premises,
            device_code: device,
            total: -total,
            vat_lines: vec![],
            payment,
            operator_oib: operator_oib.clone(),
            late_delivery: false,
        };
        let zki = crate::fiscal::compute_zki(&ctx, &inv)?;
        sqlx::query("UPDATE invoices SET zki = $2 WHERE id = $1")
            .bind(new_id)
            .bind(&zki)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    if is_b2b {
        if let Err(e) = send_einvoice_core(state, new_id).await {
            tracing::warn!(invoice = new_id, error = %e, "storno eRačun failed — resend from invoice detail");
        }
    } else if let Err(e) = crate::fiscal::fiscalize_stored_invoice(&state.pool, &state.http, new_id, false).await {
        tracing::warn!(invoice = new_id, error = %e, "storno fiscalization deferred");
    }

    Ok((new_id, display_number))
}

pub async fn refiscalize(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let ok: Option<(i64,)> =
        sqlx::query_as("SELECT i.id FROM invoices i JOIN companies cx ON cx.id = i.company_id WHERE i.id = $1 AND cx.brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    if ok.is_none() {
        return Err(AppError::NotFound);
    }
    match crate::fiscal::fiscalize_stored_invoice(&state.pool, &state.http, id, true).await {
        Ok(Some(jir)) => Ok(Html(format!("<div class=\"alert ok\">Fiskalizirano. JIR: <span class=\"mono\">{jir}</span></div>"))),
        Ok(None) => Ok(Html("<div class=\"alert ok\">Račun je već fiskaliziran ili fiskalizacija nije konfigurirana.</div>".into())),
        Err(e) => Ok(Html(format!("<div class=\"alert err\">Neuspjelo: {e}</div>"))),
    }
}

// ---------- A4 PDF ----------

/// A4 PDF of an invoice (B2B veleprodaja and archive copies).
pub async fn pdf(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<axum::response::Response> {
    let (name, bytes) = invoice_pdf(&state, s.brand_id, id).await?;
    Ok(crate::pdf::response(&name, bytes))
}

/// Build the A4 invoice PDF (filename, bytes) — shared by the download route
/// and the email attachment.
pub async fn invoice_pdf(state: &AppState, brand_id: i64, id: i64) -> AppResult<(String, Vec<u8>)> {
    #[derive(sqlx::FromRow)]
    struct Head {
        co_name: String,
        co_street: String,
        co_city: String,
        co_oib: String,
        co_iban: Option<String>,
        num: String,
        at: DateTime<Utc>,
        pay: PaymentMethod,
        total: Decimal,
        disc: Decimal,
        zki: Option<String>,
        jir: Option<String>,
        oper: String,
        vat_liable: bool,
        is_b2b: bool,
        cust: Option<String>,
        cust_oib: Option<String>,
        cust_addr: Option<String>,
        buyer_ref: Option<String>,
        court: String,
        mbs: String,
        capital: String,
        board: String,
        bank: String,
        slip_flag: bool,
        voucher_amount: Decimal,
        phone: String,
        delivery_date: Option<chrono::NaiveDate>,
    }
    let head: Option<Head> = sqlx::query_as(
        "SELECT co.name AS co_name, co.address AS co_street, co.city AS co_city, co.oib AS co_oib,
                co.iban AS co_iban, co.court, co.mbs, co.capital, co.board, co.bank, co.phone,
                co.pdf_payment_slip AS slip_flag, i.voucher_amount, i.delivery_date,
                i.display_number AS num,
                i.issued_at AS at, i.payment_method AS pay, i.total, i.discount_total AS disc,
                i.zki, i.jir, u.display_name AS oper, co.vat_liable, i.is_b2b,
                c.name AS cust, c.oib AS cust_oib, c.address AS cust_addr, i.buyer_ref
         FROM invoices i
         JOIN companies co ON co.id = i.company_id
         JOIN users u ON u.id = i.user_id
         LEFT JOIN customers c ON c.id = i.customer_id
         WHERE i.id = $1 AND co.brand_id = $2",
    )
    .bind(id)
    .bind(brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some(Head { co_name, co_street, co_city, co_oib, co_iban, num, at, pay, total, disc, zki, jir, oper, vat_liable, is_b2b, cust, cust_oib, cust_addr, buyer_ref, court, mbs, capital, board, bank, slip_flag, voucher_amount, phone, delivery_date }) = head
    else {
        return Err(AppError::NotFound);
    };
    let co_addr = format!("{co_street}, {co_city}");
    let vouchers = if voucher_amount.is_zero() { vec![] } else { super::vouchers::receipt_vouchers(&state.pool, id).await? };

    let items: Vec<(String, String, Decimal, Decimal, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT ii.name, COALESCE(p.unit, 'kom'), ii.quantity, ii.unit_price, ii.vat_rate, ii.line_total, ii.discount_pct
         FROM invoice_items ii LEFT JOIN products p ON p.id = ii.product_id
         WHERE ii.invoice_id = $1 ORDER BY ii.id",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    let issued = at.with_timezone(&Zagreb);
    let mut meta = vec![
        ("Datum izdavanja".to_string(), issued.format("%d.%m.%Y. %H:%M").to_string()),
        ("Način plaćanja".to_string(), if vouchers.is_empty() { pay.label().to_string() } else { "Ostalo (poklon bon)".to_string() }),
        ("Račun izdao".to_string(), oper),
        ("Datum isporuke".to_string(), delivery_date.unwrap_or(issued.date_naive()).format("%d.%m.%Y.").to_string()),
    ];
    if pay == PaymentMethod::Transfer {
        // Rok plaćanja as on the wshp faktura — same term as the eRačun DueDate.
        meta.push(("Datum dospijeća".to_string(), (issued + chrono::Duration::days(crate::einvoice::TRANSFER_TERM_DAYS)).format("%d.%m.%Y.").to_string()));
    }
    for v in &vouchers {
        meta.push((v.label.clone(), format!("{} € (preostalo {} €)", v.amount, v.rest)));
    }
    if !vouchers.is_empty() && total - voucher_amount != Decimal::ZERO {
        meta.push((pay.label().to_string(), format!("{} €", eur(total - voucher_amount))));
    }
    if let Some(r) = buyer_ref.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
        meta.push(("Narudžba kupca".to_string(), r.to_string()));
    }
    // Bill-to block, top right (name, address, OIB).
    let mut party = vec![];
    if let Some(c) = &cust {
        party.push(c.clone());
        if let Some(a) = cust_addr.as_deref().filter(|a| !a.trim().is_empty()) {
            party.push(a.trim().to_string());
        }
        if let Some(o) = cust_oib.as_deref().map(str::trim).filter(|o| !o.is_empty()) {
            party.push(format!("OIB: {o}"));
        }
    }

    // ZTD čl. 21 small print — same data as the e-mail footer; empty fields
    // are skipped (obrt nema MBS ni kapital).
    let mut l1 = vec![];
    if !court.is_empty() {
        l1.push(court);
    }
    if !mbs.is_empty() {
        l1.push(format!("MBS: {mbs}"));
    }
    if !board.is_empty() {
        l1.push(format!("Uprava: {board}"));
    }
    let mut l2 = vec![];
    if !capital.is_empty() {
        l2.push(format!("Temeljni kapital: {capital}"));
    }
    if let Some(iban) = co_iban.as_deref().map(str::trim).filter(|i| !i.is_empty()) {
        if bank.is_empty() {
            l2.push(format!("IBAN: {iban}"));
        } else {
            l2.push(format!("IBAN: {iban} ({bank})"));
        }
    }
    let legal: Vec<String> =
        [l1, l2].into_iter().filter(|l| !l.is_empty()).map(|l| l.join(" · ")).collect();

    // Two line conventions share the table: POS sales carry gross unit
    // prices (total = Σ lines − popust), some legacy wshp fakture carry net
    // ones (total = Σ lines × 1,25). Legacy gross-line fakture also drift
    // from the item sum by a few cents of rounding, so only a gap of VAT
    // size (> 10 %) marks the lines as already "bez PDV".
    let items_sum: Decimal = items.iter().map(|i| i.5).sum();
    let lines_net = vat_liable && total > items_sum * Decimal::new(11, 1);
    let net_cols = vat_liable;
    // Net unit/line for a gross line (POS sale of a VAT company).
    let to_net = |v: Decimal, rate: Decimal| -> Decimal {
        if lines_net || !vat_liable { v } else { round2(v / (Decimal::ONE + rate / Decimal::from(100))) }
    };
    let rows = items
        .iter()
        .enumerate()
        .map(|(i, (name, unit, qty, price, vat, line, disc_pct))| {
            let unit_net = to_net(*price, *vat);
            let value = round2(unit_net * qty);
            vec![
                format!("{}.", i + 1),
                name.clone(),
                format!("{} {}", qty.normalize(), unit),
                eur(unit_net),
                eur(value),
                format!("{}%", disc_pct.normalize()),
                eur(to_net(*line, *vat)),
            ]
        })
        .collect();

    // VAT recap over the charged total (same math as the fiscal message).
    let factor = if items_sum.is_zero() { Decimal::ONE } else { total / items_sum };
    let mut by_rate: Vec<(Decimal, Decimal)> = vec![];
    for (_, _, _, _, vat, line, _) in &items {
        match by_rate.iter_mut().find(|(r, _)| r == vat) {
            Some((_, g)) => *g += *line,
            None => by_rate.push((*vat, *line)),
        }
    }
    let mut totals = vec![];
    if vat_liable {
        if lines_net {
            // Lines are net: base = item sum, PDV = the rest of the total.
            totals.push(("Ukupno bez PDV-a".to_string(), format!("{} €", eur(items_sum))));
            let rate = by_rate.first().map(|(r, _)| *r).unwrap_or(Decimal::from(25));
            totals.push((format!("PDV {}%", rate.normalize()), format!("{} €", eur(total - items_sum))));
        } else {
            if disc > Decimal::ZERO {
                totals.push(("Popust".to_string(), format!("−{} €", eur(to_net(disc, by_rate.first().map(|(r, _)| *r).unwrap_or(Decimal::from(25)))))));
            }
            let mut base_sum = Decimal::ZERO;
            let mut vat_rows = vec![];
            for (rate, gross) in &by_rate {
                let charged = round2(gross * factor);
                let (base, vat) = vat_split(charged, *rate);
                base_sum += base;
                vat_rows.push((format!("PDV {}%", rate.normalize()), format!("{} €", eur(vat))));
            }
            totals.push(("Ukupno bez PDV-a".to_string(), format!("{} €", eur(base_sum))));
            totals.extend(vat_rows);
        }
    } else if disc > Decimal::ZERO {
        totals.push(("Popust".to_string(), format!("−{} €", eur(disc))));
    }
    totals.push(("Ukupno".to_string(), format!("{} €", eur(total))));

    let mut note = String::new();
    if !vat_liable {
        note.push_str("Obveznik nije u sustavu PDV-a, PDV nije obračunat temeljem čl. 90. st. 2. Zakona o PDV-u. ");
    }
    if is_b2b {
        note.push_str("Račun se fiskalizira kao eRačun (Fiskalizacija 2.0). ");
    }

    let fiscal = zki
        .as_deref()
        .map(str::trim)
        .filter(|z| !z.is_empty())
        .map(|z| crate::pdf::FiscalBlock {
            jir: jir.clone().unwrap_or_default(),
            zki: z.to_string(),
            qr_url: crate::fiscal::qr_url(jir.as_deref(), z, at, total),
        });

    // Transfer invoices always carry the HUB3 PDF417 code at the page bottom
    // (the wshp layout); the full HUB3A slip replaces it when the company
    // opted in (the slip is also available as a standalone 1/3-A4 print).
    let slip = if pay == PaymentMethod::Transfer {
        co_iban
            .as_deref()
            .map(str::trim)
            .filter(|i| !i.is_empty())
            .map(|iban| hub3_slip(total, &num, cust.as_deref(), cust_addr.as_deref(), &co_name, &co_street, &co_city, iban))
    } else {
        None
    };
    let (payment, payment_barcode) = if slip_flag { (slip, None) } else { (None, slip) };

    let mut issuer = vec![co_name.clone(), co_addr];
    let mut ids = format!("OIB: {}", co_oib.trim());
    if !phone.trim().is_empty() {
        ids.push_str(&format!("   Tel: {}", phone.trim()));
    }
    issuer.push(ids);

    use crate::pdf::{Col, PdfDoc};
    let bytes = crate::pdf::render(&PdfDoc {
        title: format!("Račun broj {num}"),
        issuer,
        legal,
        meta,
        party_label: "Kupac".to_string(),
        party,
        columns: vec![
            Col { header: "R.br.", weight: 2, right: false },
            Col { header: "Naziv", weight: 11, right: false },
            Col { header: "Kol.", weight: 3, right: true },
            Col { header: if net_cols { "Cijena bez PDV" } else { "Cijena" }, weight: 4, right: true },
            Col { header: if net_cols { "Vrijednost bez PDV" } else { "Vrijednost" }, weight: 4, right: true },
            Col { header: "Popust", weight: 3, right: true },
            Col { header: if net_cols { "Iznos bez PDV" } else { "Iznos" }, weight: 4, right: true },
        ],
        rows,
        totals,
        note,
        fiscal,
        signatures: vec![],
        payment,
        qr: None,
        logo: crate::pdf::company_logo(&co_oib),
        payment_barcode,
    })?;
    Ok((format!("racun-{}.pdf", num.replace('/', "-")), bytes))
}

/// HUB3A payment order (nalog za plaćanje) for an invoice: model HR00 with
/// the invoice number as poziv na broj, PDF417 the banking app can scan.
fn hub3_slip(
    total: Decimal,
    num: &str,
    cust: Option<&str>,
    cust_addr: Option<&str>,
    co_name: &str,
    co_street: &str,
    co_city: &str,
    iban: &str,
) -> crate::pdf::PaymentSlip {
    use rust_decimal::prelude::ToPrimitive;
    crate::pdf::PaymentSlip {
        hub3: crate::hub3::Hub3 {
            amount_cents: (round2(total) * Decimal::from(100)).trunc().to_i64().unwrap_or(0),
            payer: [
                cust.unwrap_or("").to_string(),
                cust_addr.unwrap_or("").trim().to_string(),
                String::new(),
            ],
            receiver: [co_name.to_string(), co_street.to_string(), co_city.to_string()],
            iban: iban.to_string(),
            model: "00".into(),
            reference: num.to_string(),
            purpose: String::new(),
            description: format!("Račun {num}"),
        },
        amount: format!("={}", eur(total)),
    }
}

/// Standalone HUB3A uplatnica PDF: the slip alone in the bottom third of an
/// A4 page, cut line at 99 mm so the strip is exactly 1/3 of A4.
pub async fn hub3_pdf(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<axum::response::Response> {
    let head: Option<(String, String, String, Option<String>, String, Decimal, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT co.name, co.address, co.city, co.iban, i.display_number, i.total, c.name, c.address
             FROM invoices i
             JOIN companies co ON co.id = i.company_id
             LEFT JOIN customers c ON c.id = i.customer_id
             WHERE i.id = $1 AND co.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((co_name, co_street, co_city, co_iban, num, total, cust, cust_addr)) = head else {
        return Err(AppError::NotFound);
    };
    let Some(iban) = co_iban.as_deref().map(str::trim).filter(|i| !i.is_empty()) else {
        return Err(AppError::Bad("Tvrtka nema IBAN — unesite ga u Administraciji.".into()));
    };
    let slip = hub3_slip(total, &num, cust.as_deref(), cust_addr.as_deref(), &co_name, &co_street, &co_city, iban);
    let bytes = crate::pdf::render_slip(&format!("Uplatnica {num}"), &slip)?;
    Ok(crate::pdf::response(&format!("uplatnica-{}.pdf", num.replace('/', "-")), bytes))
}

// ---------- Slanje e-mailom ----------

#[derive(Template)]
#[template(path = "partials/invoice_email.html")]
struct EmailPanel {
    invoice_id: i64,
    configured: bool,
    to: String,
    sent_at: String,
    sent_to: String,
    error: String,
    /// Set only right after a successful send in this request.
    flash_ok: String,
}

async fn email_panel_data(state: &AppState, s: &Session, id: i64) -> AppResult<EmailPanel> {
    let row: Option<(Option<String>, Option<DateTime<Utc>>, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT i.email_to, i.email_sent_at, i.email_error, c.email
             FROM invoices i
             JOIN companies cx ON cx.id = i.company_id
             LEFT JOIN customers c ON c.id = i.customer_id
             WHERE i.id = $1 AND cx.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((email_to, sent_at, error, cust_email)) = row else {
        return Err(AppError::NotFound);
    };
    Ok(EmailPanel {
        invoice_id: id,
        configured: state.mailer.is_some(),
        to: email_to.clone().or(cust_email).unwrap_or_default(),
        sent_at: sent_at
            .map(|t| t.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string())
            .unwrap_or_default(),
        sent_to: email_to.unwrap_or_default(),
        error: error.unwrap_or_default(),
        flash_ok: String::new(),
    })
}

pub async fn email_panel(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    super::html(email_panel_data(&state, &s, id).await?)
}

#[derive(Deserialize)]
pub struct EmailForm {
    pub to: String,
}

/// Awaited send: the operator immediately sees the relay accept or reject
/// (pun sandučić je najčešći slučaj) instead of a silent background failure.
pub async fn email_send(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    axum::Form(f): axum::Form<EmailForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let to = f.to.trim().to_string();
    match send_receipt_email(&state, s.brand_id, id, &to).await? {
        Ok(resp) => {
            let mut panel = email_panel_data(&state, &s, id).await?;
            panel.flash_ok = format!("Poslužitelj je prihvatio poruku ({resp}).");
            super::html(panel)
        }
        Err(_) => {
            let mut panel = email_panel_data(&state, &s, id).await?;
            panel.to = to; // keep what the operator typed
            super::html(panel)
        }
    }
}

/// E-mail the receipt PDF to `to` and record the outcome on the invoice
/// (`email_sent_at` / `email_error`). `Ok(Err(msg))` = the relay refused it.
pub async fn send_receipt_email(state: &AppState, brand_id: i64, id: i64, to: &str) -> AppResult<Result<String, String>> {
    let to = to.trim().to_string();
    let Some(mailer) = state.mailer.as_ref() else {
        return Err(AppError::Bad("Slanje e-maila nije konfigurirano na poslužitelju.".into()));
    };
    let head: Option<(String, String, String, String, String, String, String, String, Option<String>, String, String, Decimal)> = sqlx::query_as(
        "SELECT co.name, co.address, co.city, co.oib, co.court, co.mbs, co.capital, co.board,
                co.iban, co.bank, i.display_number, i.total FROM invoices i
         JOIN companies co ON co.id = i.company_id
         WHERE i.id = $1 AND co.brand_id = $2",
    )
    .bind(id)
    .bind(brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((company, co_addr, co_city, co_oib, court, mbs, capital, board, iban, bank, number, total)) = head
    else {
        return Err(AppError::NotFound);
    };
    // ZTD čl. 21: tvrtka, sjedište, sud registra + MBS, banka i račun,
    // temeljni kapital, uprava — prazna polja se preskaču (obrt).
    let mut footer = format!("{company} · {co_addr}, {co_city} · OIB: {}", co_oib.trim());
    if !mbs.is_empty() && !court.is_empty() {
        footer.push_str(&format!(" · MBS: {mbs} ({court})"));
    }
    if let Some(iban) = iban.as_deref().map(str::trim).filter(|i| !i.is_empty()) {
        footer.push_str(&format!(" · IBAN: {iban}"));
        if !bank.is_empty() {
            footer.push_str(&format!(" ({bank})"));
        }
    }
    if !capital.is_empty() {
        footer.push_str(&format!(" · Temeljni kapital: {capital}"));
    }
    if !board.is_empty() {
        footer.push_str(&format!(" · Uprava: {board}"));
    }
    let (pdf_name, pdf) = invoice_pdf(state, brand_id, id).await?;

    let result = crate::mailer::send_invoice(
        mailer,
        &state.config.smtp_from,
        crate::mailer::InvoiceEmail {
            to: to.clone(),
            company,
            footer,
            number,
            total: eur(total),
            pdf_name,
            pdf,
        },
    )
    .await;

    match result {
        Ok(resp) => {
            sqlx::query(
                "UPDATE invoices SET email_to = $2, email_sent_at = now(), email_error = NULL WHERE id = $1",
            )
            .bind(id)
            .bind(&to)
            .execute(&state.pool)
            .await?;
            tracing::info!(invoice = id, to, "invoice email accepted: {resp}");
            Ok(Ok(resp))
        }
        Err(e) => {
            sqlx::query("UPDATE invoices SET email_error = $2 WHERE id = $1")
                .bind(id)
                .bind(&e)
                .execute(&state.pool)
                .await?;
            tracing::warn!(invoice = id, to, error = %e, "invoice email failed");
            Ok(Err(e))
        }
    }
}

// ---------- eRačun (Fiskalizacija 2.0, ePoslovanje.hr) ----------

#[derive(Template)]
#[template(path = "partials/einvoice.html")]
struct EinvoicePanel {
    invoice_id: i64,
    einvoice_id: Option<i64>,
    status: String,
    sent_at: String,
    error: String,
    can_send: bool,
    mode: &'static str, // "b2b" | "b2c" | "none"
    customer: String,
    is_b2b: bool,
    paid_on: String, // "" = unpaid
}

async fn einvoice_panel_data(state: &AppState, s: &Session, id: i64) -> AppResult<EinvoicePanel> {
    let row: Option<(Option<i64>, Option<String>, Option<DateTime<Utc>>, Option<String>, Option<String>, Option<String>, Option<String>, bool, Option<chrono::NaiveDate>)> =
        sqlx::query_as(
            "SELECT i.einvoice_id, i.einvoice_status, i.einvoice_sent_at, i.einvoice_error,
                    c.name, c.oib, c.email, i.is_b2b, i.paid_at
             FROM invoices i
             JOIN companies cx ON cx.id = i.company_id
             LEFT JOIN customers c ON c.id = i.customer_id
             WHERE i.id = $1 AND cx.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((eid, status, sent_at, error, cust_name, cust_oib, cust_email, is_b2b, paid_at)) = row else {
        return Err(AppError::NotFound);
    };
    let has_oib = cust_oib
        .as_deref()
        .map(|o| o.trim().len() == 11 && o.trim().chars().all(|c| c.is_ascii_digit()))
        .unwrap_or(false);
    let has_email = cust_email.as_deref().map(|e| e.contains('@')).unwrap_or(false);
    let mode = if cust_name.is_none() {
        "none"
    } else if has_oib {
        "b2b"
    } else if has_email {
        "b2c"
    } else {
        "none"
    };
    Ok(EinvoicePanel {
        invoice_id: id,
        einvoice_id: eid,
        status: status.unwrap_or_default(),
        sent_at: sent_at
            .map(|t| t.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string())
            .unwrap_or_default(),
        error: error.unwrap_or_default(),
        can_send: eid.is_none() && mode != "none",
        mode,
        customer: cust_name.unwrap_or_default(),
        is_b2b,
        paid_on: paid_at.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default(),
    })
}

pub async fn einvoice_panel(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    super::html(einvoice_panel_data(&state, &s, id).await?)
}

/// Build and send the eRačun for a stored invoice. Reusable by the manual
/// button and the automatic B2B path (inter-company deliveries, D-001).
/// Any failure — including our own preflight validation — is stored on the
/// invoice so the panel tells the user what to fix before the next attempt.
pub async fn send_einvoice_core(state: &AppState, id: i64) -> AppResult<()> {
    let res = send_einvoice_inner(state, id).await;
    if let Err(e) = &res {
        let _ = sqlx::query(
            "UPDATE invoices SET einvoice_error = $2 WHERE id = $1 AND einvoice_id IS NULL",
        )
        .bind(id)
        .bind(e.to_string())
        .execute(&state.pool)
        .await;
    }
    res
}

async fn send_einvoice_inner(state: &AppState, id: i64) -> AppResult<()> {
    let head: Option<(String, DateTime<Utc>, Decimal, PaymentMethod, Option<i64>, i64, Option<i64>, Option<String>, Option<chrono::NaiveDate>)> =
        sqlx::query_as(
            "SELECT i.display_number, i.issued_at, i.total, i.payment_method, i.reversal_of,
                    i.company_id, i.einvoice_id, i.buyer_ref, i.delivery_date
             FROM invoices i WHERE i.id = $1",
        )
        .bind(id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((number, issued_at, total, payment, reversal_of, company_id, already, buyer_ref, delivery_date)) = head else {
        return Err(AppError::NotFound);
    };
    let (co_name, co_oib, co_addr, co_city, co_iban, vat_liable): (String, String, String, String, Option<String>, bool) =
        sqlx::query_as(
            "SELECT name, oib, address, city, iban, vat_liable FROM companies WHERE id = $1",
        )
        .bind(company_id)
        .fetch_one(&state.pool)
        .await?;
    let (oper_name, oper_oib, cust_name, cust_oib, cust_addr, cust_email): (String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>) =
        sqlx::query_as(
            "SELECT u.display_name, u.oib, c.name, c.oib, c.address, c.email
             FROM invoices i
             JOIN users u ON u.id = i.user_id
             LEFT JOIN customers c ON c.id = i.customer_id
             WHERE i.id = $1",
        )
        .bind(id)
        .fetch_one(&state.pool)
        .await?;
    if already.is_some() {
        return Err(AppError::Bad("eRačun je već poslan za ovaj dokument.".into()));
    }
    let Some(cust_name) = cust_name else {
        return Err(AppError::Bad("Račun nema kupca — eRačun nije moguć.".into()));
    };
    let cust_oib = cust_oib
        .map(|o| o.trim().to_string())
        .filter(|o| o.len() == 11 && o.chars().all(|c| c.is_ascii_digit()));
    let send_as_email = cust_oib.is_none();
    if send_as_email && !cust_email.as_deref().map(|e| e.contains('@')).unwrap_or(false) {
        return Err(AppError::Bad("Kupac nema OIB ni e-mail — eRačun nije moguć.".into()));
    }

    // Line amounts: gross scaled by the invoice-level discount so document
    // totals match the charged amount; storno sends positive amounts as a
    // CreditNote referencing the original. KPD/unit ride along from the
    // product master; ad-hoc lines get a keyword suggestion or the generic
    // services code (HR-BR-25 rejects lines without one).
    let items: Vec<(Option<i64>, String, Decimal, Decimal, Decimal, String, String)> = sqlx::query_as(
        "SELECT ii.product_id, ii.name, ii.quantity, ii.line_total, ii.vat_rate,
                COALESCE(p.kpd, ''), COALESCE(p.unit, 'kom')
         FROM invoice_items ii LEFT JOIN products p ON p.id = ii.product_id
         WHERE ii.invoice_id = $1 ORDER BY ii.id",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    // Preflight: catch everything ePoslovanje would reject while the user
    // can still fix it here (product editor / admin), instead of a cryptic
    // CIUS validator message after the fact. Product-backed lines must carry
    // a KPD code that exists in the KPD 2025 list — no silent fallback, the
    // data should be fixed at the source.
    let mut problems: Vec<String> = Vec::new();
    if co_addr.trim().is_empty() || co_city.trim().is_empty() {
        problems.push("tvrtki nedostaje adresa ili grad (Postavke → Tvrtke)".into());
    }
    for (product_id, name, _, _, _, kpd, _) in &items {
        if product_id.is_none() {
            continue; // ad-hoc line: no product to fix, suggestion/fallback below
        }
        let k = kpd.trim();
        let problem = if k.is_empty() {
            format!("proizvod „{name}” nema KPD šifru")
        } else if crate::kpd::name_of(k).is_none() {
            format!("proizvod „{name}” ima nepoznatu KPD šifru „{k}” (nije u KPD 2025 popisu)")
        } else {
            continue;
        };
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    }
    if !problems.is_empty() {
        return Err(AppError::Bad(format!(
            "Provjera prije slanja nije prošla: {}. Ispravite pa pošaljite ponovno.",
            problems.join("; ")
        )));
    }

    let items_sum: Decimal = items.iter().map(|i| i.3).sum();
    let factor = if items_sum.is_zero() { Decimal::ONE } else { total / items_sum };
    let is_credit_note = reversal_of.is_some();
    let lines = items
        .into_iter()
        .map(|(product_id, name, qty, line_total, vat, kpd, unit)| {
            let kpd = if product_id.is_none() && kpd.trim().is_empty() {
                crate::kpd::suggest(&name, true).unwrap_or(crate::kpd::FALLBACK_SERVICE).to_string()
            } else {
                kpd
            };
            crate::einvoice::DocLine {
                name,
                quantity: qty.abs(),
                gross_total: crate::domain::round2((line_total * factor).abs()),
                vat_rate: vat,
                kpd,
                unit,
            }
        })
        .collect();

    let reference = match reversal_of {
        Some(orig) => {
            let orig_row: Option<(String, DateTime<Utc>)> =
                sqlx::query_as("SELECT display_number, issued_at FROM invoices WHERE id = $1")
                    .bind(orig)
                    .fetch_optional(&state.pool)
                    .await?;
            orig_row
        }
        None => None,
    };

    let doc = crate::einvoice::EDocument {
        is_credit_note,
        number: number.clone(),
        issued_at,
        reference,
        buyer_ref,
        delivery_date,
        supplier: crate::einvoice::DocParty {
            name: co_name,
            oib: Some(co_oib.trim().to_string()),
            street: co_addr,
            city: co_city,
            email: None,
        },
        supplier_vat_liable: vat_liable,
        supplier_iban: co_iban,
        operator_name: oper_name,
        operator_oib: oper_oib.map(|o| o.trim().to_string()).or_else(|| Some(co_oib.trim().to_string())),
        customer: crate::einvoice::DocParty {
            name: cust_name,
            oib: cust_oib,
            street: cust_addr.unwrap_or_default(),
            city: String::new(),
            email: cust_email,
        },
        payment,
        lines,
    };

    let cfg = crate::einvoice::resolve_config(&state.pool, &state.config, company_id).await?;
    let ubl = crate::einvoice::build_ubl(&doc);
    match crate::einvoice::send_document(&state.http, &cfg, &ubl, send_as_email).await {
        Ok(resp) => {
            sqlx::query(
                "UPDATE invoices SET einvoice_id = $2, einvoice_status = 'Zaprimljen',
                        einvoice_sent_at = now(), einvoice_error = NULL WHERE id = $1",
            )
            .bind(id)
            .bind(resp.id)
            .execute(&state.pool)
            .await?;
            tracing::info!(invoice = id, edoc = resp.id, "eRačun sent: {}", resp.message);
            Ok(())
        }
        Err(e) => {
            sqlx::query("UPDATE invoices SET einvoice_error = $2 WHERE id = $1")
                .bind(id)
                .bind(e.to_string())
                .execute(&state.pool)
                .await?;
            Err(e)
        }
    }
}

pub async fn einvoice_send(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let ok: Option<(i64,)> = sqlx::query_as(
        "SELECT i.id FROM invoices i JOIN companies cx ON cx.id = i.company_id
         WHERE i.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    if ok.is_none() {
        return Err(AppError::NotFound);
    }
    // Errors are stored on the invoice and shown in the panel — don't 422 here.
    if let Err(e) = send_einvoice_core(&state, id).await {
        tracing::warn!(invoice = id, error = %e, "eRačun send failed");
    }
    super::html(einvoice_panel_data(&state, &s, id).await?)
}

#[derive(Deserialize)]
pub struct PaidForm {
    /// Empty = today; a date input value otherwise. "clear" resets.
    #[serde(default)]
    pub paid_on: String,
}

/// Record the collection date (naplata) — the source for eIzvještavanje's
/// monthly payment report and the accountant CSV.
pub async fn mark_paid(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    axum::Form(f): axum::Form<PaidForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let paid_on = match f.paid_on.trim() {
        "clear" => None,
        "" => Some(chrono::Utc::now().with_timezone(&Zagreb).date_naive()),
        v => Some(v.parse().map_err(|_| AppError::Bad("Neispravan datum.".into()))?),
    };
    let updated = sqlx::query(
        "UPDATE invoices i SET paid_at = $3 FROM companies cx
         WHERE i.id = $1 AND cx.id = i.company_id AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .bind(paid_on)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    super::html(einvoice_panel_data(&state, &s, id).await?)
}

pub async fn einvoice_refresh(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let row: Option<(Option<i64>, i64)> = sqlx::query_as(
        "SELECT i.einvoice_id, i.company_id FROM invoices i
         JOIN companies cx ON cx.id = i.company_id
         WHERE i.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((Some(edoc), company_id)) = row else { return Err(AppError::NotFound) };
    let cfg = crate::einvoice::resolve_config(&state.pool, &state.config, company_id).await?;
    match crate::einvoice::fetch_status(&state.http, &cfg, edoc).await {
        Ok(label) => {
            sqlx::query("UPDATE invoices SET einvoice_status = $2, einvoice_error = NULL WHERE id = $1")
                .bind(id)
                .bind(&label)
                .execute(&state.pool)
                .await?;
        }
        Err(e) => {
            sqlx::query("UPDATE invoices SET einvoice_error = $2 WHERE id = $1")
                .bind(id)
                .bind(e.to_string())
                .execute(&state.pool)
                .await?;
        }
    }
    super::html(einvoice_panel_data(&state, &s, id).await?)
}
