use askama::Template;
use axum::extract::{Query, State};
use axum::response::Html;
// axum_extra's Form deserializes repeated fields (loyalty checkboxes) into Vec.
use axum_extra::extract::Form;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::{decode_cart, encode_cart, eur, round2, CartLine, PaymentMethod};
use crate::error::{AppError, AppResult};
use crate::AppState;

/// Effective price: the office's pricelist → base price.
const GRID_SQL: &str = "
    SELECT p.id, p.name, p.vat_rate, p.is_service,
           COALESCE(pli.price, p.price) AS price,
           op.stock, c.name AS category
    FROM office_products op
    JOIN products p ON p.id = op.product_id
    JOIN offices o ON o.id = op.office_id
    LEFT JOIN categories c ON c.id = p.category_id
    LEFT JOIN price_list_items pli ON pli.price_list_id = o.price_list_id AND pli.product_id = p.id
    WHERE op.office_id = $1 AND op.active AND p.active
      AND (p.is_service OR op.stock > 0)
      AND ($2 = '' OR p.name ILIKE '%' || $2 || '%' OR p.barcode = $2)
    ORDER BY p.name
    LIMIT 200";

pub struct GridItem {
    pub id: i64,
    pub name: String,
    pub price_fmt: String,
    pub stock_fmt: String,
    pub is_service: bool,
}

async fn load_grid(state: &AppState, office_id: i64, q: &str) -> AppResult<Vec<GridItem>> {
    let rows: Vec<(i64, String, Decimal, bool, Decimal, Decimal, Option<String>)> =
        sqlx::query_as(GRID_SQL).bind(office_id).bind(q.trim()).fetch_all(&state.pool).await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, _vat, is_service, price, stock, _cat)| GridItem {
            id,
            name,
            price_fmt: eur(price),
            stock_fmt: if is_service { "usluga".into() } else { format!("zaliha: {stock}") },
            is_service,
        })
        .collect())
}

#[derive(Template)]
#[template(path = "pages/pos.html")]
struct PosPage {
    s: Session,
    active: &'static str,
    items: Vec<GridItem>,
    cart_html: String,
}

#[derive(Template)]
#[template(path = "partials/pos_grid.html")]
struct GridPartial {
    items: Vec<GridItem>,
}

#[derive(Template)]
#[template(path = "partials/pos_cart.html")]
pub struct CartView {
    pub cart_json: String,
    pub lines: Vec<CartLineView>,
    pub subtotal: String,
    pub discount_desc: Vec<String>,
    pub total: String,
    pub total_raw: String,
    pub customer_id: Option<i64>,
    pub customer_name: Option<String>,
    pub loyalty: Vec<LoyaltyOption>,
    pub disc_pct: String,
    pub disc_amt: String,
    pub empty: bool,
}

pub struct CartLineView {
    pub product_id: i64,
    pub name: String,
    pub qty: String,
    pub amount: String,
}

pub struct LoyaltyOption {
    pub id: i64, // -1 = virtual birthday discount
    pub label: String,
    pub checked: bool,
}

#[derive(Deserialize, Default)]
pub struct CartForm {
    #[serde(default)]
    pub cart: String,
    #[serde(default)]
    pub op: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub product_id: Option<i64>,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub customer_id: Option<i64>,
    #[serde(default)]
    pub disc_pct: String,
    #[serde(default)]
    pub disc_amt: String,
    /// Selected loyalty discount ids, comma separated (checkbox group serialized by htmx).
    #[serde(default)]
    pub loyalty: Vec<i64>,
    #[serde(default)]
    pub payment: String,
    #[serde(default)]
    pub q: String,
}

#[derive(Deserialize)]
pub struct GridQuery {
    #[serde(default)]
    pub q: String,
}

pub async fn screen(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let items = load_grid(&state, s.office_id, "").await?;
    let cart = build_cart_view(&state, &s, &CartForm::default(), vec![]).await?;
    let cart_html = cart.render().map_err(|e| AppError::Bad(e.to_string()))?;
    super::html(PosPage { s, active: "pos", items, cart_html })
}

pub async fn grid(
    State(state): State<AppState>,
    s: Session,
    Query(query): Query<GridQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let items = load_grid(&state, s.office_id, &query.q).await?;
    super::html(GridPartial { items })
}

/// All cart mutations: add/inc/dec/remove/clear/set_customer/clear_customer/recalc.
pub async fn cart(
    State(state): State<AppState>,
    s: Session,
    Form(form): Form<CartForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let mut lines = decode_cart(&form.cart);

    match form.op.as_str() {
        "add" => {
            let pid = form.product_id.ok_or(AppError::Bad("nedostaje proizvod".into()))?;
            if let Some(line) = lines.iter_mut().find(|l| l.product_id == pid) {
                line.qty += Decimal::ONE;
            } else {
                let row: Option<(String, Decimal, Decimal, bool)> = sqlx::query_as(
                    "SELECT p.name, COALESCE(pli.price, p.price), p.vat_rate, p.is_service
                     FROM office_products op
                     JOIN products p ON p.id = op.product_id
                     JOIN offices o ON o.id = op.office_id
                     LEFT JOIN price_list_items pli ON pli.price_list_id = o.price_list_id AND pli.product_id = p.id
                     WHERE op.office_id = $1 AND op.product_id = $2 AND op.active AND p.active",
                )
                .bind(s.office_id)
                .bind(pid)
                .fetch_optional(&state.pool)
                .await?;
                let (name, price, vat_rate, is_service) =
                    row.ok_or(AppError::Bad("proizvod nije dostupan".into()))?;
                lines.push(CartLine {
                    product_id: pid,
                    name,
                    unit_price: price,
                    vat_rate,
                    qty: Decimal::ONE,
                    is_service,
                });
            }
        }
        "inc" | "dec" => {
            let pid = form.product_id.ok_or(AppError::Bad("nedostaje proizvod".into()))?;
            if let Some(pos) = lines.iter().position(|l| l.product_id == pid) {
                if form.op == "inc" {
                    lines[pos].qty += Decimal::ONE;
                } else {
                    lines[pos].qty -= Decimal::ONE;
                    if lines[pos].qty <= Decimal::ZERO {
                        lines.remove(pos);
                    }
                }
            }
        }
        "remove" => {
            if let Some(pid) = form.product_id {
                lines.retain(|l| l.product_id != pid);
            }
        }
        "clear" => {
            lines.clear();
        }
        _ => {} // recalc / customer changes: just re-render
    }

    let view = build_cart_view(&state, &s, &form, lines).await?;
    super::html(view)
}

#[derive(Template)]
#[template(path = "partials/pos_customers.html")]
struct CustomerResults {
    results: Vec<(i64, String, String)>, // id, name, hint
}

#[derive(Deserialize)]
pub struct CustomerSearch {
    #[serde(default)]
    pub customer_q: String,
}

pub async fn customer_search(
    State(state): State<AppState>,
    s: Session,
    Form(form): Form<CustomerSearch>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let q = form.customer_q.trim();
    if q.is_empty() {
        return super::html(CustomerResults { results: vec![] });
    }
    let rows: Vec<(i64, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT id, name, loyalty_card_uid, loyalty_member FROM customers
         WHERE brand_id = $1 AND active
           AND (lower(loyalty_card_uid) = lower($2) OR name ILIKE '%' || $2 || '%')
         ORDER BY (lower(loyalty_card_uid) = lower($2)) DESC, name
         LIMIT 8",
    )
    .bind(s.brand_id)
    .bind(q)
    .fetch_all(&state.pool)
    .await?;
    let results = rows
        .into_iter()
        .map(|(id, name, uid, member)| {
            let hint = match (uid, member) {
                (Some(u), _) => format!("kartica {u}"),
                (None, true) => "loyalty član".to_string(),
                _ => String::new(),
            };
            (id, name, hint)
        })
        .collect();
    super::html(CustomerResults { results })
}

/// Discount math shared by cart preview and checkout:
/// additive loyalty/manual percentages, then fixed amounts, capped at subtotal.
struct Pricing {
    subtotal: Decimal,
    total: Decimal,
    desc: Vec<String>,
    /// Loyalty discount rows consumed at checkout: (id, label, percent).
    consumed: Vec<(i64, String, Decimal)>,
}

async fn price_cart(
    state: &AppState,
    _s: &Session,
    form: &CartForm,
    lines: &[CartLine],
) -> AppResult<(Pricing, Vec<LoyaltyOption>)> {
    let subtotal: Decimal = lines.iter().map(|l| l.line_total()).sum();
    let mut desc = vec![];
    let mut consumed = vec![];
    let mut pct = Decimal::ZERO;
    let mut amt = Decimal::ZERO;

    // Manual discount, entered by the cashier.
    if let Ok(p) = form.disc_pct.trim().replace(',', ".").parse::<Decimal>() {
        if p > Decimal::ZERO {
            pct += p;
            desc.push(format!("Ručni popust {p}%"));
        }
    }
    if let Ok(a) = form.disc_amt.trim().replace(',', ".").parse::<Decimal>() {
        if a > Decimal::ZERO {
            amt += a;
            desc.push(format!("Popust {} €", eur(a)));
        }
    }

    // Loyalty options for the selected customer.
    let mut options = vec![];
    if let Some(cid) = form.customer_id {
        let rows: Vec<(i64, String, Decimal, String)> = sqlx::query_as(
            "SELECT id, description, percent, status::text FROM customer_discounts
             WHERE customer_id = $1 AND status IN ('available', 'permanent')
               AND (expires_at IS NULL OR expires_at > now())
               AND earned_at <= now()
             ORDER BY percent DESC",
        )
        .bind(cid)
        .fetch_all(&state.pool)
        .await?;
        for (id, description, percent, status) in rows {
            let checked = form.loyalty.contains(&id);
            if checked {
                pct += percent;
                desc.push(format!("{description} {percent}%"));
                if status == "available" {
                    consumed.push((id, description.clone(), percent));
                }
            }
            options.push(LoyaltyOption {
                id,
                label: format!("{description} — {}%", percent.normalize()),
                checked,
            });
        }
        // Virtual birthday discount: ±7 days around the birthday, once per year.
        let birthday_ok: Option<(bool,)> = sqlx::query_as(
            "SELECT true FROM customers c WHERE c.id = $1 AND c.birthday IS NOT NULL
               AND abs((to_char(now(), 'MMDD')::int) - (to_char(c.birthday, 'MMDD')::int)) <= 7
               AND NOT EXISTS (
                   SELECT 1 FROM customer_discounts d
                   WHERE d.customer_id = c.id AND d.description = 'Rođendanski popust'
                     AND d.status = 'used'
                     AND date_part('year', d.used_at) = date_part('year', now()))",
        )
        .bind(cid)
        .fetch_optional(&state.pool)
        .await?;
        if birthday_ok.is_some() {
            let checked = form.loyalty.contains(&-1);
            if checked {
                pct += Decimal::from(10);
                desc.push("Rođendanski popust 10%".into());
                consumed.push((-1, "Rođendanski popust".into(), Decimal::from(10)));
            }
            options.push(LoyaltyOption { id: -1, label: "🎂 Rođendanski popust — 10%".into(), checked });
        }
    }

    if pct > Decimal::from(100) {
        pct = Decimal::from(100);
    }
    let after_pct = round2(subtotal * (Decimal::ONE - pct / Decimal::from(100)));
    let total = (after_pct - amt).max(Decimal::ZERO);
    Ok((Pricing { subtotal, total, desc, consumed }, options))
}

async fn build_cart_view(
    state: &AppState,
    s: &Session,
    form: &CartForm,
    lines: Vec<CartLine>,
) -> AppResult<CartView> {
    let (pricing, loyalty) = price_cart(state, s, form, &lines).await?;
    let customer_name = match form.customer_id {
        Some(cid) => sqlx::query_as::<_, (String,)>(
            "SELECT name FROM customers WHERE id = $1 AND brand_id = $2",
        )
        .bind(cid)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?
        .map(|(n,)| n),
        None => None,
    };
    Ok(CartView {
        cart_json: encode_cart(&lines),
        lines: lines
            .iter()
            .map(|l| CartLineView {
                product_id: l.product_id,
                name: l.name.clone(),
                qty: l.qty.normalize().to_string(),
                amount: eur(l.line_total()),
            })
            .collect(),
        subtotal: eur(pricing.subtotal),
        discount_desc: pricing.desc,
        total: eur(pricing.total),
        total_raw: pricing.total.to_string(),
        customer_id: if customer_name.is_some() { form.customer_id } else { None },
        customer_name,
        loyalty,
        disc_pct: form.disc_pct.clone(),
        disc_amt: form.disc_amt.clone(),
        empty: lines.is_empty(),
    })
}

#[derive(Template)]
#[template(path = "partials/checkout_done.html")]
struct CheckoutDone {
    invoice_id: i64,
    display_number: String,
    total: String,
    jir_state: String, // "ok" | "pending" | "off"
    receipt_html: String,
}

pub async fn checkout(
    State(state): State<AppState>,
    s: Session,
    Form(form): Form<CartForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let lines = decode_cart(&form.cart);
    if lines.is_empty() {
        return Err(AppError::Bad("Košarica je prazna.".into()));
    }
    let payment = PaymentMethod::parse(&form.payment)
        .ok_or(AppError::Bad("Nepoznat način plaćanja.".into()))?;

    // Re-read authoritative prices; the cart JSON is client-round-tripped.
    let ids: Vec<i64> = lines.iter().map(|l| l.product_id).collect();
    let rows: Vec<(i64, String, Decimal, Decimal, bool)> = sqlx::query_as(
        "SELECT p.id, p.name, COALESCE(pli.price, p.price), p.vat_rate, p.is_service
         FROM office_products op
         JOIN products p ON p.id = op.product_id
         JOIN offices o ON o.id = op.office_id
         LEFT JOIN price_list_items pli ON pli.price_list_id = o.price_list_id AND pli.product_id = p.id
         WHERE op.office_id = $1 AND op.product_id = ANY($2)",
    )
    .bind(s.office_id)
    .bind(&ids)
    .fetch_all(&state.pool)
    .await?;
    let mut lines: Vec<CartLine> = lines
        .into_iter()
        .filter_map(|l| {
            rows.iter().find(|r| r.0 == l.product_id).map(|(id, name, price, vat, svc)| CartLine {
                product_id: *id,
                name: name.clone(),
                unit_price: *price,
                vat_rate: *vat,
                qty: l.qty,
                is_service: *svc,
            })
        })
        .collect();
    lines.retain(|l| l.qty > Decimal::ZERO);
    if lines.is_empty() {
        return Err(AppError::Bad("Proizvodi više nisu dostupni.".into()));
    }

    let (pricing, _) = price_cart(&state, &s, &form, &lines).await?;
    let discount_total = round2(pricing.subtotal - pricing.total);

    let mut tx = state.pool.begin().await?;

    // Atomic per-register-per-year sequence.
    let year = chrono::Utc::now()
        .with_timezone(&chrono_tz::Europe::Zagreb)
        .format("%Y")
        .to_string()
        .parse::<i32>()
        .unwrap_or(2026);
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

    let (invoice_id,): (i64,) = sqlx::query_as(
        "INSERT INTO invoices (company_id, office_id, register_id, user_id, customer_id,
                               number, year, display_number, payment_method, total, discount_total)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id",
    )
    .bind(s.company_id)
    .bind(s.office_id)
    .bind(s.register_id)
    .bind(s.sub)
    .bind(form.customer_id)
    .bind(number)
    .bind(year)
    .bind(&display_number)
    .bind(payment)
    .bind(pricing.total)
    .bind(discount_total)
    .fetch_one(&mut *tx)
    .await?;

    for l in &lines {
        sqlx::query(
            "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total)
             VALUES ($1,$2,$3,$4,$5,0,$6,$7)",
        )
        .bind(invoice_id)
        .bind(l.product_id)
        .bind(&l.name)
        .bind(l.qty)
        .bind(l.unit_price)
        .bind(l.vat_rate)
        .bind(l.line_total())
        .execute(&mut *tx)
        .await?;
        if !l.is_service {
            sqlx::query(
                "UPDATE office_products SET stock = stock - $3 WHERE office_id = $1 AND product_id = $2",
            )
            .bind(s.office_id)
            .bind(l.product_id)
            .bind(l.qty)
            .execute(&mut *tx)
            .await?;
        }
    }

    // Consume loyalty discounts (atomically with the sale).
    for (id, label, percent) in &pricing.consumed {
        if *id == -1 {
            sqlx::query(
                "INSERT INTO customer_discounts (customer_id, description, percent, status, used_at, used_invoice_id)
                 VALUES ($1, $2, $3, 'used', now(), $4)",
            )
            .bind(form.customer_id)
            .bind(label)
            .bind(percent)
            .bind(invoice_id)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE customer_discounts SET status = 'used', used_at = now(), used_invoice_id = $2
                 WHERE id = $1 AND status = 'available'",
            )
            .bind(id)
            .bind(invoice_id)
            .execute(&mut *tx)
            .await?;
        }
    }

    // ZKI before commit: the receipt must carry it even if CIS is down.
    let fiscal_ctx = crate::fiscal::FiscalContext::load(&state.pool, s.company_id).await;
    let mut jir_state = "off";
    if let Ok(Some(ctx)) = &fiscal_ctx {
        let issued_at: (chrono::DateTime<chrono::Utc>,) =
            sqlx::query_as("SELECT issued_at FROM invoices WHERE id = $1")
                .bind(invoice_id)
                .fetch_one(&mut *tx)
                .await?;
        let inv = crate::fiscal::FiscalInvoice {
            issued_at: issued_at.0,
            number,
            premises_code: premises.clone(),
            device_code: device,
            total: pricing.total,
            vat_lines: vec![],
            payment,
            operator_oib: s.oib.clone().unwrap_or_else(|| ctx.company_oib.clone()),
            late_delivery: false,
        };
        let zki = crate::fiscal::compute_zki(ctx, &inv)?;
        sqlx::query("UPDATE invoices SET zki = $2 WHERE id = $1")
            .bind(invoice_id)
            .bind(&zki)
            .execute(&mut *tx)
            .await?;
        jir_state = "pending";
    }

    tx.commit().await?;

    // Try CIS right away; failure is fine — the sweeper retries with NakDost.
    if jir_state == "pending" {
        match crate::fiscal::fiscalize_stored_invoice(&state.pool, &state.http, invoice_id, false).await {
            Ok(Some(_)) => jir_state = "ok",
            Ok(None) => {}
            Err(e) => tracing::warn!(invoice = invoice_id, error = %e, "immediate fiscalization failed"),
        }
    }

    let receipt_html = super::invoices::render_receipt(&state, invoice_id).await?;
    super::html(CheckoutDone {
        invoice_id,
        display_number,
        total: eur(pricing.total),
        jir_state: jir_state.to_string(),
        receipt_html,
    })
}

// ---------- fast operator switching ----------

#[derive(Template)]
#[template(path = "partials/pos_operators.html")]
struct OperatorsPartial {
    operators: Vec<(i64, String, bool)>, // id, name, has_pin
}

/// Fragment: operators of this brand available for switching.
pub async fn operators(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let operators: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT id, display_name, (pin_hash IS NOT NULL) FROM users
         WHERE brand_id = $1 AND active AND id <> $2
           AND role IN ('owner', 'manager', 'cashier')
         ORDER BY display_name",
    )
    .bind(s.brand_id)
    .bind(s.sub)
    .fetch_all(&state.pool)
    .await?;
    super::html(OperatorsPartial { operators })
}

#[derive(Deserialize)]
pub struct SwitchForm {
    pub user_id: i64,
    #[serde(default)]
    pub pin: String,
}

/// Switch the POS to another operator: requires an already-authenticated
/// device session plus the target operator's PIN (or full password when no
/// PIN is set). Mints a fresh JWT — receipts then carry the new operator.
pub async fn switch_operator(
    State(state): State<AppState>,
    s: Session,
    jar: axum_extra::extract::CookieJar,
    Form(f): Form<SwitchForm>,
) -> AppResult<axum::response::Response> {
    use axum::response::IntoResponse;
    s.require(s.role.can_sell())?;
    let row: Option<(String, crate::auth::Role, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT display_name, role, oib, pin_hash, password_hash FROM users
             WHERE id = $1 AND brand_id = $2 AND active
               AND role IN ('owner', 'manager', 'cashier')",
        )
        .bind(f.user_id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((name, role, oib, pin_hash, password_hash)) = row else {
        return Err(AppError::Bad("Operater nije dostupan.".into()));
    };
    let secret = f.pin.trim();
    let ok = match &pin_hash {
        Some(h) => crate::auth::verify_password(secret, h),
        None => password_hash
            .as_deref()
            .map(|h| crate::auth::verify_password(secret, h))
            .unwrap_or(false),
    };
    if !ok {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        return Err(AppError::Bad("Pogrešan PIN.".into()));
    }

    let session = crate::auth::Session {
        sub: f.user_id,
        name,
        role,
        oib: oib.map(|v| v.trim().to_string()),
        ..s
    };
    let cookie = crate::auth::issue_cookie(&state, session)?;
    let mut resp = Html(String::new()).into_response();
    resp.headers_mut()
        .insert("HX-Refresh", axum::http::HeaderValue::from_static("true"));
    Ok((jar.add(cookie), resp).into_response())
}
