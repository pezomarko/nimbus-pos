use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::Html;
use chrono::{DateTime, Utc};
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
    pub customer: String,
    pub payment: &'static str,
    pub total: String,
    pub fiscal: &'static str, // ok | pending | off | storno
}

#[derive(Template)]
#[template(path = "pages/invoices.html")]
struct InvoicesPage {
    s: Session,
    active: &'static str,
    rows: Vec<InvoiceRow>,
    from: String,
    to: String,
    all_offices: bool,
}

#[derive(Deserialize)]
pub struct ListQuery {
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default)]
    pub all_offices: bool,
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

pub async fn list(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<ListQuery>,
) -> AppResult<Html<String>> {
    let from = q.from.filter(|v| !v.is_empty()).unwrap_or_else(|| {
        (Utc::now().with_timezone(&Zagreb).date_naive() - chrono::Duration::days(30)).to_string()
    });
    let to = q.to.filter(|v| !v.is_empty()).unwrap_or_else(|| {
        Utc::now().with_timezone(&Zagreb).date_naive().to_string()
    });
    let all = q.all_offices && s.role.can_view_reports();

    let rows: Vec<(i64, String, DateTime<Utc>, Option<String>, PaymentMethod, Decimal, Option<String>, Option<String>, Option<i64>)> =
        sqlx::query_as(
            "SELECT i.id, i.display_number, i.issued_at, c.name, i.payment_method, i.total,
                    i.zki, i.jir, i.reversal_of
             FROM invoices i LEFT JOIN customers c ON c.id = i.customer_id
             JOIN companies cx ON cx.id = i.company_id
             WHERE cx.brand_id = $1 AND ($2 OR i.office_id = $3)
               AND i.issued_at >= $4::date AND i.issued_at < ($5::date + 1)
             ORDER BY i.id DESC LIMIT 500",
        )
        .bind(s.brand_id)
        .bind(all)
        .bind(s.office_id)
        .bind(&from)
        .bind(&to)
        .fetch_all(&state.pool)
        .await?;

    let rows = rows
        .into_iter()
        .map(|(id, num, at, cust, pay, total, zki, jir, rev)| InvoiceRow {
            id,
            display_number: num,
            issued: at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
            customer: cust.unwrap_or_default(),
            payment: pay.label(),
            total: eur(total),
            fiscal: fiscal_badge(&zki, &jir, &rev),
        })
        .collect();

    super::html(InvoicesPage { s, active: "invoices", rows, from, to, all_offices: all })
}

#[derive(Template)]
#[template(path = "pages/invoice_detail.html")]
struct DetailPage {
    s: Session,
    active: &'static str,
    id: i64,
    display_number: String,
    issued: String,
    payment: &'static str,
    total: String,
    customer: String,
    operator: String,
    zki: String,
    jir: String,
    fiscal: &'static str,
    fiscal_error: String,
    is_storno: bool,
    items: Vec<(String, String, String, String)>, // name, qty, price, total
    receipt_html: String,
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let row: Option<(String, DateTime<Utc>, PaymentMethod, Decimal, Option<String>, String, Option<String>, Option<String>, Option<String>, Option<i64>)> =
        sqlx::query_as(
            "SELECT i.display_number, i.issued_at, i.payment_method, i.total, c.name,
                    u.display_name, i.zki, i.jir, i.fiscal_error, i.reversal_of
             FROM invoices i
             LEFT JOIN customers c ON c.id = i.customer_id
             JOIN users u ON u.id = i.user_id
             JOIN companies cx ON cx.id = i.company_id
             WHERE i.id = $1 AND cx.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((num, at, pay, total, cust, oper, zki, jir, ferr, rev)) = row else {
        return Err(AppError::NotFound);
    };

    let items: Vec<(String, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT name, quantity, unit_price, line_total FROM invoice_items WHERE invoice_id = $1 ORDER BY id",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    let receipt_html = render_receipt(&state, id).await?;
    super::html(DetailPage {
        s,
        active: "invoices",
        id,
        display_number: num,
        issued: at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M:%S").to_string(),
        payment: pay.label(),
        total: eur(total),
        customer: cust.unwrap_or_default(),
        operator: oper,
        fiscal: fiscal_badge(&zki, &jir, &rev),
        zki: zki.unwrap_or_default(),
        jir: jir.unwrap_or_default(),
        fiscal_error: ferr.unwrap_or_default(),
        is_storno: rev.is_some(),
        items: items
            .into_iter()
            .map(|(n, q, p, t)| (n, q.normalize().to_string(), eur(p), eur(t)))
            .collect(),
        receipt_html,
    })
}

#[derive(Template)]
#[template(path = "partials/receipt.html")]
struct Receipt {
    company: String,
    company_addr: String,
    company_oib: String,
    office: String,
    display_number: String,
    issued: String,
    operator: String,
    payment: &'static str,
    items: Vec<(String, String, String, String)>,
    subtotal: String,
    discount: String,
    has_discount: bool,
    vat_lines: Vec<(String, String, String)>, // rate, base, amount
    vat_liable: bool,
    total: String,
    zki: String,
    jir: String,
    qr_svg: String,
}

/// Render the printable receipt for an invoice (shared by POS checkout and archive).
pub async fn render_receipt(state: &AppState, invoice_id: i64) -> AppResult<String> {
    let row: Option<(String, String, String, String, String, DateTime<Utc>, PaymentMethod, Decimal, Decimal, Option<String>, Option<String>, String, bool)> =
        sqlx::query_as(
            "SELECT co.name, co.address || ', ' || co.city, co.oib, o.name, i.display_number,
                    i.issued_at, i.payment_method, i.total, i.discount_total, i.zki, i.jir,
                    u.display_name, co.vat_liable
             FROM invoices i
             JOIN companies co ON co.id = i.company_id
             JOIN offices o ON o.id = i.office_id
             JOIN users u ON u.id = i.user_id
             WHERE i.id = $1",
        )
        .bind(invoice_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((cname, caddr, coib, oname, num, at, pay, total, disc, zki, jir, oper, vat_liable)) = row
    else {
        return Err(AppError::NotFound);
    };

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
            (format!("{rate}%"), eur(base), eur(vat))
        })
        .collect();

    let qr_svg = match &zki {
        Some(z) => {
            let url = crate::fiscal::qr_url(jir.as_deref(), z, at, total);
            QrCode::new(url.as_bytes())
                .map(|code| {
                    code.render::<svg::Color>()
                        .min_dimensions(128, 128)
                        .quiet_zone(false)
                        .build()
                })
                .unwrap_or_default()
        }
        None => String::new(),
    };

    let tpl = Receipt {
        company: cname,
        company_addr: caddr,
        company_oib: coib.trim().to_string(),
        office: oname,
        display_number: num,
        issued: at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M:%S").to_string(),
        operator: oper,
        payment: pay.label(),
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
        zki: zki.unwrap_or_default(),
        jir: jir.unwrap_or_default(),
        qr_svg,
    };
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
    let orig: Option<(i64, i64, Decimal, Decimal, PaymentMethod, Option<i64>)> = sqlx::query_as(
        "SELECT i.company_id, i.office_id, i.total, i.discount_total, i.payment_method, i.reversal_of
         FROM invoices i JOIN companies cx ON cx.id = i.company_id
         WHERE i.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((company_id, office_id, total, disc, payment, rev)) = orig else {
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
                               display_number, payment_method, total, discount_total, reversal_of)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id",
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
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total)
         SELECT $2, product_id, name, -quantity, unit_price, discount_pct, vat_rate, -line_total
         FROM invoice_items WHERE invoice_id = $1",
    )
    .bind(id)
    .bind(new_id)
    .execute(&mut *tx)
    .await?;

    // Returned goods go back to stock.
    sqlx::query(
        "UPDATE office_products op SET stock = op.stock + ii.quantity
         FROM invoice_items ii
         JOIN products p ON p.id = ii.product_id
         WHERE ii.invoice_id = $1 AND NOT p.is_service
           AND op.office_id = $2 AND op.product_id = ii.product_id",
    )
    .bind(id)
    .bind(office_id)
    .execute(&mut *tx)
    .await?;

    // ZKI for the reversal.
    if let Some(ctx) = crate::fiscal::FiscalContext::load(&state.pool, company_id).await? {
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
            operator_oib: s.oib.clone().unwrap_or_else(|| ctx.company_oib.clone()),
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

    if let Err(e) = crate::fiscal::fiscalize_stored_invoice(&state.pool, &state.http, new_id, false).await {
        tracing::warn!(invoice = new_id, error = %e, "storno fiscalization deferred");
    }

    Ok(Html(format!(
        "<div class=\"alert ok\">Storno izdan: <a href=\"/invoices/{new_id}\">{display_number}</a></div>"
    )))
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
}

async fn einvoice_panel_data(state: &AppState, s: &Session, id: i64) -> AppResult<EinvoicePanel> {
    let row: Option<(Option<i64>, Option<String>, Option<DateTime<Utc>>, Option<String>, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT i.einvoice_id, i.einvoice_status, i.einvoice_sent_at, i.einvoice_error,
                    c.name, c.oib, c.email
             FROM invoices i
             JOIN companies cx ON cx.id = i.company_id
             LEFT JOIN customers c ON c.id = i.customer_id
             WHERE i.id = $1 AND cx.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((eid, status, sent_at, error, cust_name, cust_oib, cust_email)) = row else {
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
    })
}

pub async fn einvoice_panel(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    super::html(einvoice_panel_data(&state, &s, id).await?)
}

pub async fn einvoice_send(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;

    let head: Option<(String, DateTime<Utc>, Decimal, PaymentMethod, Option<i64>, i64, Option<i64>)> =
        sqlx::query_as(
            "SELECT i.display_number, i.issued_at, i.total, i.payment_method, i.reversal_of,
                    i.company_id, i.einvoice_id
             FROM invoices i JOIN companies co ON co.id = i.company_id
             WHERE i.id = $1 AND co.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((number, issued_at, total, payment, reversal_of, company_id, already)) = head else {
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
    // CreditNote referencing the original.
    let items: Vec<(String, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT name, quantity, line_total, vat_rate FROM invoice_items WHERE invoice_id = $1 ORDER BY id",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    let items_sum: Decimal = items.iter().map(|i| i.2).sum();
    let factor = if items_sum.is_zero() { Decimal::ONE } else { total / items_sum };
    let is_credit_note = reversal_of.is_some();
    let lines = items
        .into_iter()
        .map(|(name, qty, line_total, vat)| crate::einvoice::DocLine {
            name,
            quantity: qty.abs(),
            gross_total: crate::domain::round2((line_total * factor).abs()),
            vat_rate: vat,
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
