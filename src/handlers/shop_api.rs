//! Web shop API for studiomarcela.hr/shop — `X-API-Key` like the loyalty API,
//! no session. The site reads the catalog (products flagged *prodaj u web
//! shopu*, base price, image version, sellable stock per office), proxies the
//! images, registers paid pickup orders (which reserve stock at the pickup
//! office until the salon hands them over on the *Web narudžbe* page) and
//! issues gift vouchers (channel `web`, the brand's online issuer company),
//! linked to the buyer as holder so they show up in *Moj profil*.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::NaiveDate;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::error::AppError;
use crate::AppState;

use super::api::{by_email, by_phone, by_uuid, ApiError, ApiKey, ApiResult, Cust};
use super::vouchers::{self, format_code, verify_url, SellForm};

fn app_err(e: AppError) -> ApiError {
    match e {
        AppError::Bad(m) => ApiError::bad(m),
        AppError::NotFound => ApiError::not_found("Not found"),
        other => {
            tracing::error!(error = %other, "shop api");
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
        }
    }
}

fn num(d: Decimal) -> Value {
    json!(d.to_f64().unwrap_or(0.0))
}

fn ne(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// Stock rows above this are the legacy "unlimited" markers on service-like
/// products — never sellable quantities.
const STOCK_SANE: &str = "100000";

// ---------------------------------------------------------------- catalog

/// GET /rest/api/shop/catalog
pub async fn catalog(State(state): State<AppState>, _k: ApiKey) -> ApiResult<Json<Value>> {
    let brand = state.config.loyalty_brand_id;
    let offices: Vec<(i64, String, i64, String)> = sqlx::query_as(
        "SELECT o.id, o.name, c.id, c.name FROM offices o JOIN companies c ON c.id = o.company_id
         WHERE c.brand_id = $1 AND o.active AND NOT o.is_warehouse ORDER BY o.id",
    )
    .bind(brand)
    .fetch_all(&state.pool)
    .await?;
    let rows: Vec<(i64, String, String, Decimal, String, Option<String>, Option<i64>, Option<String>, Option<i32>, i32, Option<i64>, String)> = sqlx::query_as(
        "SELECT p.id, p.name, p.shop_blurb, p.price, p.unit, p.barcode,
                g.id, g.name, g.sort_key, p.sort_key, extract(epoch FROM pi.updated_at)::bigint, p.sku
         FROM products p
         LEFT JOIN product_groups g ON g.id = p.group_id
         LEFT JOIN product_images pi ON pi.product_id = p.id
         WHERE p.brand_id = $1 AND p.shop_visible AND p.active AND p.deleted_at IS NULL AND NOT p.is_service
         ORDER BY COALESCE(g.sort_key, 999), p.sort_key, p.name",
    )
    .bind(brand)
    .fetch_all(&state.pool)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
    // Sellable units per office: salons keyed by office id (pickup "today"), warehouses
    // (is_warehouse, e.g. the central "Webshop" stock) summed into one number — they are
    // never a pickup point, but a product only they hold is still sellable (transfer).
    let stock: Vec<(i64, i64, Decimal, bool)> = sqlx::query_as(&format!(
        "SELECT op.product_id, op.office_id, op.stock - op.reserved, o.is_warehouse
         FROM office_products op JOIN offices o ON o.id = op.office_id JOIN companies c ON c.id = o.company_id
         WHERE c.brand_id = $1 AND o.active AND op.active
           AND op.product_id = ANY($2) AND op.stock < {STOCK_SANE} AND op.stock - op.reserved > 0"
    ))
    .bind(brand)
    .bind(&ids)
    .fetch_all(&state.pool)
    .await?;
    let products: Vec<Value> = rows
        .into_iter()
        .map(|(id, name, blurb, price, unit, barcode, gid, gname, gsort, psort, img_v, sku)| {
            let mut st = serde_json::Map::new();
            let mut warehouse = 0i64;
            for (_, oid, avail, is_wh) in stock.iter().filter(|s| s.0 == id) {
                let n = avail.floor().to_i64().unwrap_or(0);
                if *is_wh {
                    warehouse += n;
                } else {
                    st.insert(oid.to_string(), json!(n));
                }
            }
            json!({
                "id": id,
                "name": name,
                "blurb": blurb,
                "price": num(price),
                "unit": unit,
                "barcode": barcode,
                "sku": sku,
                "groupId": gid,
                "groupName": gname,
                "groupSort": gsort.unwrap_or(999),
                "sort": psort,
                "image": img_v.unwrap_or(0),
                "stock": Value::Object(st),
                "warehouse": warehouse,
            })
        })
        .collect();
    Ok(Json(json!({
        "offices": offices.iter().map(|(id, name, cid, cname)| json!({"id": id, "name": name, "companyId": cid, "company": cname})).collect::<Vec<_>>(),
        "products": products,
    })))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ImageQuery {
    pub size: String,
}

/// GET /rest/api/shop/products/{id}/image?size=thumb|large
pub async fn product_image(
    State(state): State<AppState>,
    _k: ApiKey,
    Path(id): Path<i64>,
    Query(q): Query<ImageQuery>,
) -> ApiResult<Response> {
    let large = q.size != "thumb";
    let row: Option<(Vec<u8>, String)> = sqlx::query_as(
        "SELECT CASE WHEN $2 THEN large ELSE thumb END, content_type
         FROM product_images pi JOIN products p ON p.id = pi.product_id
         WHERE pi.product_id = $1 AND p.brand_id = $3 AND p.shop_visible",
    )
    .bind(id)
    .bind(large)
    .bind(state.config.loyalty_brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((bytes, ct)) = row else { return Err(ApiError::not_found("No image")) };
    Ok((
        [(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "public, max-age=86400".to_string())],
        bytes,
    )
        .into_response())
}

// ---------------------------------------------------------------- orders

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct NewOrderLine {
    product_id: i64,
    qty: i64,
    unit_price: Option<f64>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct NewOrderCustomer {
    name: Option<String>,
    email: Option<String>,
    phone: Option<String>,
    user_uuid: Option<String>,
}

/// R1: the buyer wants the receipt on a business.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct NewOrderCompany {
    name: Option<String>,
    oib: Option<String>,
    address: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct NewOrder {
    order_ref: String,
    office_id: i64,
    customer: NewOrderCustomer,
    company: Option<NewOrderCompany>,
    items: Vec<NewOrderLine>,
    total: Option<f64>,
    currency: Option<String>,
    payment_ref: Option<String>,
    note: Option<String>,
    lang: Option<String>,
}

/// The buyer's customer row. People often have several rows (legacy imports,
/// different spellings of phone/e-mail), so every key is tried and the row that
/// carries their loyalty card wins — the voucher must be found when that card is
/// scanned at the till. Then a loyalty member, then the first match.
async fn resolve_customer(pool: &PgPool, c: &NewOrderCustomer) -> ApiResult<Option<i64>> {
    let mut found: Vec<Cust> = vec![];
    if let Some(u) = ne(&c.user_uuid) {
        if let Some(x) = by_uuid(pool, u).await? {
            found.push(x);
        }
    }
    if let Some(e) = ne(&c.email) {
        if let Some(x) = by_email(pool, e).await? {
            found.push(x);
        }
    }
    if let Some(p) = ne(&c.phone) {
        if let Some(x) = by_phone(pool, p).await? {
            found.push(x);
        }
    }
    let has_card = |x: &Cust| x.loyalty_card_uid.as_deref().map(|u| !u.trim().is_empty()).unwrap_or(false);
    let best = found
        .iter()
        .find(|x| has_card(x))
        .or_else(|| found.iter().find(|x| x.loyalty_member))
        .or_else(|| found.first());
    Ok(best.map(|x| x.id))
}

/// Customer row for a web buyer we have never seen: no loyalty card, no
/// discounts — just the identity so vouchers and orders have a holder.
async fn ensure_customer(pool: &PgPool, brand: i64, c: &NewOrderCustomer) -> ApiResult<Option<i64>> {
    if let Some(id) = resolve_customer(pool, c).await? {
        return Ok(Some(id));
    }
    let (Some(name), true) = (ne(&c.name), ne(&c.email).is_some() || ne(&c.phone).is_some()) else {
        return Ok(None);
    };
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO customers (brand_id, name, email, phone, user_uuid, gdpr_consent_at)
         VALUES ($1, $2, $3, $4, gen_random_uuid()::text, now()) RETURNING id",
    )
    .bind(brand)
    .bind(name)
    .bind(ne(&c.email))
    .bind(ne(&c.phone))
    .fetch_one(pool)
    .await?;
    tracing::info!(customer = id, "shop api: customer created");
    Ok(Some(id))
}

/// Order JSON for the site, with the fiscal receipt issued at payment
/// (`invoice` = {id, number, jir} or null + `invoiceError`).
async fn order_json(state: &AppState, id: i64, order_ref: &str, status: &str, transfer_needed: bool) -> ApiResult<Value> {
    let inv: Option<(Option<i64>, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT w.invoice_id, i.display_number, i.jir, w.invoice_error
         FROM web_orders w LEFT JOIN invoices i ON i.id = w.invoice_id WHERE w.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    let (invoice_id, number, jir, error) = inv.unwrap_or_default();
    let invoice = invoice_id.map(|iid| json!({ "id": iid, "number": number, "jir": jir }));
    Ok(json!({
        "id": id,
        "orderRef": order_ref,
        "status": status,
        "transferNeeded": transfer_needed,
        "invoice": invoice,
        "invoiceError": error,
    }))
}

/// Issue the receipt of a registered order; the failure is stored on the
/// order (retry button on Web narudžbe) and reported in the JSON, never fatal.
async fn try_issue(state: &AppState, brand: i64, id: i64, order_ref: &str) {
    if let Err(e) = super::web_orders::issue_invoice(state, brand, id).await {
        tracing::error!(order = %order_ref, id, error = %e, "shop api: receipt not issued");
    }
}

/// POST /rest/api/shop/orders — a paid pickup order. Idempotent on orderRef.
/// The fiscal receipt is issued right here (card payment = cash-like, the
/// receipt is due at payment); a repeat call for an order whose receipt
/// failed tries again.
pub async fn create_order(
    State(state): State<AppState>,
    _k: ApiKey,
    body: Result<Json<NewOrder>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let Json(o) = body?;
    let brand = state.config.loyalty_brand_id;
    let order_ref = o.order_ref.trim().to_string();
    if order_ref.is_empty() {
        return Err(ApiError::bad("orderRef is required"));
    }
    if let Some((id, status, tn, inv)) = sqlx::query_as::<_, (i64, String, bool, Option<i64>)>("SELECT id, status, transfer_needed, invoice_id FROM web_orders WHERE order_ref = $1")
        .bind(&order_ref)
        .fetch_optional(&state.pool)
        .await?
    {
        if status == "paid" && inv.is_none() {
            try_issue(&state, brand, id, &order_ref).await;
        }
        return Ok((StatusCode::OK, Json(order_json(&state, id, &order_ref, &status, tn).await?)));
    }
    let office: Option<(String,)> = sqlx::query_as(
        "SELECT o.name FROM offices o JOIN companies c ON c.id = o.company_id
         WHERE o.id = $1 AND c.brand_id = $2 AND o.active AND NOT o.is_warehouse",
    )
    .bind(o.office_id)
    .bind(brand)
    .fetch_optional(&state.pool)
    .await?;
    if office.is_none() {
        return Err(ApiError::bad(format!("Unknown pickup office: {}", o.office_id)));
    }
    if o.items.is_empty() || o.items.iter().any(|l| l.qty <= 0 || l.qty > 99) {
        return Err(ApiError::bad("items must have 1..99 qty"));
    }
    let customer_id = ensure_customer(&state.pool, brand, &o.customer).await?;

    let mut tx = state.pool.begin().await?;
    let mut items: Vec<Value> = vec![];
    let mut transfer_needed = false;
    let mut total = Decimal::ZERO;
    for l in &o.items {
        let p: Option<(String, Decimal)> = sqlx::query_as(
            "SELECT name, price FROM products WHERE id = $1 AND brand_id = $2 AND shop_visible AND active AND deleted_at IS NULL AND NOT is_service",
        )
        .bind(l.product_id)
        .bind(brand)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((name, price)) = p else {
            return Err(ApiError::new(StatusCode::CONFLICT, format!("Product not sellable: {}", l.product_id)));
        };
        // Sellable anywhere in the brand — salons and warehouses (pickup office first).
        let (anywhere, here): (Option<Decimal>, Option<Decimal>) = sqlx::query_as(&format!(
            "SELECT SUM(op.stock - op.reserved) FILTER (WHERE op.stock - op.reserved > 0),
                    SUM(op.stock - op.reserved) FILTER (WHERE op.office_id = $3)
             FROM office_products op JOIN offices o ON o.id = op.office_id JOIN companies c ON c.id = o.company_id
             WHERE c.brand_id = $1 AND o.active AND op.active
               AND op.product_id = $2 AND op.stock < {STOCK_SANE}"
        ))
        .bind(brand)
        .bind(l.product_id)
        .bind(o.office_id)
        .fetch_one(&mut *tx)
        .await?;
        let qty = Decimal::from(l.qty);
        if anywhere.unwrap_or_default() < qty {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("Out of stock: {name} (product {})", l.product_id),
            ));
        }
        let at_office = here.unwrap_or_default() >= qty;
        transfer_needed |= !at_office;
        sqlx::query(
            "INSERT INTO office_products (office_id, product_id, stock, reserved, active) VALUES ($1, $2, 0, $3, true)
             ON CONFLICT (office_id, product_id) DO UPDATE SET reserved = office_products.reserved + EXCLUDED.reserved",
        )
        .bind(o.office_id)
        .bind(l.product_id)
        .bind(qty)
        .execute(&mut *tx)
        .await?;
        let unit = l.unit_price.and_then(Decimal::from_f64_retain).unwrap_or(price);
        total += unit * qty;
        items.push(json!({ "productId": l.product_id, "name": name, "qty": l.qty, "unitPrice": num(unit), "atOffice": at_office }));
    }
    let total = o.total.and_then(Decimal::from_f64_retain).unwrap_or(total);
    let company = o.company.unwrap_or_default();
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO web_orders (brand_id, order_ref, office_id, customer_id, customer_name, customer_email, customer_phone,
                                 note, lang, total, currency, payment_ref, transfer_needed, items,
                                 company_name, company_oib, company_address)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17) RETURNING id",
    )
    .bind(brand)
    .bind(&order_ref)
    .bind(o.office_id)
    .bind(customer_id)
    .bind(ne(&o.customer.name).unwrap_or(""))
    .bind(ne(&o.customer.email).unwrap_or(""))
    .bind(ne(&o.customer.phone).unwrap_or(""))
    .bind(ne(&o.note).unwrap_or(""))
    .bind(ne(&o.lang).unwrap_or("hr"))
    .bind(total)
    .bind(ne(&o.currency).unwrap_or("EUR"))
    .bind(ne(&o.payment_ref).unwrap_or(""))
    .bind(transfer_needed)
    .bind(Value::Array(items))
    .bind(ne(&company.name).unwrap_or(""))
    .bind(ne(&company.oib).unwrap_or(""))
    .bind(ne(&company.address).unwrap_or(""))
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(order = %order_ref, id, office = o.office_id, transfer_needed, "shop api: web order registered");
    // The fiscal receipt, now — the card was charged.
    try_issue(&state, brand, id, &order_ref).await;
    // Reservation slip for the pickup salon — printed by the salon tablet on its next poll.
    let label = format!("Web narudžba {order_ref} — {}", ne(&o.customer.name).unwrap_or("kupac"));
    if let Err(e) = super::print_queue::enqueue(&state.pool, o.office_id, super::print_queue::KIND_ORDER, id, &label).await {
        tracing::warn!(order = %order_ref, error = %e, "shop api: could not queue the pickup slip");
    }
    Ok((StatusCode::CREATED, Json(order_json(&state, id, &order_ref, "paid", transfer_needed).await?)))
}

/// POST /rest/api/shop/orders/{ref}/cancel — releases the reservation.
pub async fn cancel_order(State(state): State<AppState>, _k: ApiKey, Path(order_ref): Path<String>) -> ApiResult<Json<Value>> {
    let Some((id, status, office_id)) = sqlx::query_as::<_, (i64, String, i64)>("SELECT id, status, office_id FROM web_orders WHERE order_ref = $1")
        .bind(order_ref.trim())
        .fetch_optional(&state.pool)
        .await?
    else {
        return Err(ApiError::not_found("Order not found"));
    };
    let mut storno = Value::Null;
    if status == "paid" {
        let brand = state.config.loyalty_brand_id;
        if let Some((sid, num)) = super::web_orders::cancel_with_storno(&state, brand, id).await.map_err(app_err)? {
            storno = json!({ "id": sid, "number": num });
        }
        if let Err(e) = super::print_queue::on_order_cancelled(&state.pool, office_id, id, order_ref.trim()).await {
            tracing::warn!(order = %order_ref, error = %e, "shop api: could not queue the cancellation slip");
        }
    }
    Ok(Json(json!({ "id": id, "status": if status == "paid" { "cancelled" } else { status.as_str() }, "storno": storno })))
}

// ---------------------------------------------------------------- vouchers

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct NewVoucher {
    /// Idempotency token (UUID) minted by the site per voucher line.
    token: String,
    amount: f64,
    buyer_name: Option<String>,
    buyer_email: Option<String>,
    buyer_phone: Option<String>,
    user_uuid: Option<String>,
    recipient_name: Option<String>,
    message: Option<String>,
    /// "" = order reference noted on the voucher.
    order_ref: Option<String>,
}

async fn voucher_json(state: &AppState, id: i64) -> ApiResult<Value> {
    let v = vouchers::load_voucher(&state.pool, state.config.loyalty_brand_id, id).await.map_err(app_err)?;
    Ok(json!({
        "id": v.id,
        "displayNumber": v.display_number,
        "code": v.code,
        "codeFormatted": format_code(&v.code),
        "faceValue": num(v.face_value),
        "balance": num(v.balance),
        "status": v.status,
        "validUntil": v.valid_until.format("%Y-%m-%d").to_string(),
        "issuer": v.issuer_name,
        "recipientName": v.recipient_name,
        "label": v.label,
        "verifyUrl": verify_url(state, &v.code),
        "emailSentAt": v.email_sent_at.map(|t| t.to_rfc3339()),
    }))
}

/// POST /rest/api/shop/vouchers — a paid web voucher: active at once, holder =
/// the buyer (found or created by e-mail/phone), PDF with QR e-mailed to the buyer.
pub async fn create_voucher(
    State(state): State<AppState>,
    _k: ApiKey,
    body: Result<Json<NewVoucher>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let Json(v) = body?;
    let brand = state.config.loyalty_brand_id;
    let token: uuid::Uuid = v.token.trim().parse().map_err(|_| ApiError::bad("token must be a UUID"))?;
    if let Some((id,)) = sqlx::query_as::<_, (i64,)>("SELECT id FROM vouchers WHERE sale_token = $1")
        .bind(token)
        .fetch_optional(&state.pool)
        .await?
    {
        return Ok((StatusCode::OK, Json(voucher_json(&state, id).await?)));
    }
    let issuer: Option<(Option<i64>,)> = sqlx::query_as("SELECT voucher_online_issuer_company_id FROM brands WHERE id = $1")
        .bind(brand)
        .fetch_optional(&state.pool)
        .await?;
    let Some((Some(issuer),)) = issuer else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Online voucher issuer is not configured (brands.voucher_online_issuer_company_id)",
        ));
    };
    let cust = NewOrderCustomer {
        name: v.buyer_name.clone(),
        email: v.buyer_email.clone(),
        phone: v.buyer_phone.clone(),
        user_uuid: v.user_uuid.clone(),
    };
    let holder = ensure_customer(&state.pool, brand, &cust).await?;
    let amount = if v.amount.fract() == 0.0 { format!("{:.0}", v.amount) } else { format!("{:.2}", v.amount) };
    let form = SellForm {
        amount,
        label: ne(&v.order_ref).map(|r| format!("Web narudžba {r}")).unwrap_or_default(),
        recipient_name: ne(&v.recipient_name).unwrap_or("").to_string(),
        message: ne(&v.message).unwrap_or("").to_string(),
        buyer_name: ne(&v.buyer_name).unwrap_or("").to_string(),
        buyer_email: ne(&v.buyer_email).unwrap_or("").to_string(),
        token: token.to_string(),
        holder_customer_id: holder,
        ..Default::default()
    };
    let id = vouchers::create_voucher(&state, brand, None, &form, issuer, None, None, "web", None, true)
        .await
        .map_err(app_err)?;
    let mut email_ok = false;
    if !form.buyer_email.is_empty() && state.mailer.is_some() {
        match vouchers::email_voucher(&state, brand, id, &form.buyer_email).await {
            Ok(_) => email_ok = true,
            Err(e) => tracing::warn!(voucher = id, error = %e, "shop api: voucher e-mail failed"),
        }
    }
    tracing::info!(voucher = id, token = %token, holder = ?holder, "shop api: web voucher issued");
    let mut out = voucher_json(&state, id).await?;
    out["emailSent"] = json!(email_ok);
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct HolderQuery {
    phone: Option<String>,
    email: Option<String>,
    user_uuid: Option<String>,
    /// A scanned loyalty card (bare UID or the https://…/loyalty/<UID> QR URL):
    /// vouchers loaded on it are listed too, whoever holds them — a poklon bon
    /// on a pool card is a bearer instrument and may be anonymous.
    card_uid: Option<String>,
}

/// A scanned card's UID from the raw QR content (URL or bare UID).
pub(crate) fn scanned_card_uid(raw: &str) -> String {
    let raw = raw.trim();
    let uid = match raw.rfind("/loyalty/") {
        Some(i) => raw[i + 9..].trim_matches('/'),
        None => raw,
    };
    vouchers::norm_card(uid)
}

/// GET /rest/api/shop/vouchers?phone=&email=&userUuid=&cardUid= — the holder's
/// usable vouchers (active or expired-but-reactivatable, with balance) plus the
/// ones on a scanned card, newest first. `card` reports whether the scanned
/// card exists in the registry (no personal data about its owner).
pub async fn list_vouchers(State(state): State<AppState>, _k: ApiKey, Query(q): Query<HolderQuery>) -> ApiResult<Json<Value>> {
    let pool = &state.pool;
    let card = ne(&q.card_uid).map(scanned_card_uid).filter(|u| !u.is_empty());
    let mut card_json = Value::Null;
    if let Some(uid) = &card {
        let known: Option<(bool, bool)> = sqlx::query_as(
            "SELECT EXISTS(SELECT 1 FROM customers c WHERE c.active AND upper(trim(c.loyalty_card_uid)) = lc.uid),
                    lc.retired_at IS NOT NULL
             FROM loyalty_cards lc WHERE lc.uid = $1 AND lc.brand_id = $2",
        )
        .bind(uid)
        .bind(state.config.loyalty_brand_id)
        .fetch_optional(pool)
        .await?;
        card_json = json!({
            "uid": uid,
            "known": known.is_some(),
            "registered": known.map(|k| k.0).unwrap_or(false),
            "retired": known.map(|k| k.1).unwrap_or(false),
        });
    }
    let mut ids: Vec<i64> = vec![];
    if let Some(u) = ne(&q.user_uuid) {
        if let Some(c) = by_uuid(pool, u).await? {
            ids.push(c.id);
        }
    }
    if let Some(p) = ne(&q.phone) {
        if let Some(c) = by_phone(pool, p).await? {
            ids.push(c.id);
        }
    }
    if let Some(e) = ne(&q.email) {
        if let Some(c) = by_email(pool, e).await? {
            ids.push(c.id);
        }
    }
    // Widen to every row of the same person (duplicates), see vouchers::person_ids.
    let mut all: Vec<i64> = vec![];
    for id in &ids {
        all.extend(vouchers::person_ids(pool, state.config.loyalty_brand_id, *id).await.map_err(app_err)?);
    }
    let mut ids = all;
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() && card.is_none() {
        return Ok(Json(json!({ "vouchers": [], "card": card_json })));
    }
    let rows: Vec<(i64, String, String, Decimal, Decimal, String, NaiveDate, String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT v.id, v.display_number, v.code, v.face_value, v.balance, v.status::text, v.valid_until,
                c.name, v.recipient_name, v.label, v.card_uid
         FROM vouchers v JOIN companies c ON c.id = v.issuer_company_id
         WHERE v.brand_id = $1 AND v.balance > 0 AND v.status IN ('active', 'expired')
           AND (v.holder_customer_id = ANY($2)
                OR v.card_uid IN (SELECT upper(trim(loyalty_card_uid)) FROM customers WHERE id = ANY($2) AND loyalty_card_uid IS NOT NULL)
                OR ($3::text IS NOT NULL AND v.card_uid = $3))
         ORDER BY v.id DESC",
    )
    .bind(state.config.loyalty_brand_id)
    .bind(&ids)
    .bind(&card)
    .fetch_all(pool)
    .await?;
    let list: Vec<Value> = rows
        .into_iter()
        .map(|(id, num_, code, face, bal, status, until, issuer, recipient, label, card_uid)| {
            json!({
                "cardUid": card_uid,
                "onScannedCard": card.as_deref().is_some() && card.as_deref() == card_uid.as_deref(),
                "id": id,
                "displayNumber": num_,
                "code": code,
                "codeFormatted": format_code(&code),
                "faceValue": num(face),
                "balance": num(bal),
                "status": status,
                "validUntil": until.format("%Y-%m-%d").to_string(),
                "issuer": issuer,
                "recipientName": recipient,
                "label": label,
                "verifyUrl": verify_url(&state, &code),
            })
        })
        .collect();
    Ok(Json(json!({ "vouchers": list, "card": card_json })))
}

/// GET /rest/api/shop/vouchers/check/{code} — the legacy wshp `voucher/{code}`
/// JSON shape, so the site's /bon/{kod} page switches by base URL.
pub async fn check_voucher(State(state): State<AppState>, _k: ApiKey, Path(code): Path<String>) -> ApiResult<Json<Value>> {
    let canon = vouchers::normalize_code(&code);
    let row: Option<(String, String, Decimal, Decimal, String, NaiveDate, NaiveDate, chrono::DateTime<chrono::Utc>, String, String, String)> =
        if vouchers::code_checks(&canon) {
            sqlx::query_as(
                "SELECT v.display_number, v.code, v.face_value, v.balance, v.status::text, v.valid_until, v.reactivation_until,
                        v.sold_at, c.name, c.oib, v.recipient_name
                 FROM vouchers v JOIN companies c ON c.id = v.issuer_company_id
                 WHERE v.code = $1 AND v.brand_id = $2",
            )
            .bind(&canon)
            .bind(state.config.loyalty_brand_id)
            .fetch_optional(&state.pool)
            .await?
        } else {
            None
        };
    let Some((number, code, face, bal, status, until, react, sold_at, issuer, oib, recipient)) = row else {
        return Err(ApiError::not_found("Voucher not found"));
    };
    let status = match status.as_str() {
        "active" if until < vouchers::today_zg() => "EXPIRED",
        "active" => "ACTIVE",
        "used" => "USED",
        "expired" => "EXPIRED",
        "lapsed" => "EXPIRED",
        "refunded" => "REFUNDED",
        "void" => "CANCELLED",
        "pending" => "PENDING",
        _ => "UNKNOWN",
    };
    Ok(Json(json!({
        "code": format_code(&code),
        "number": number,
        "issuer": issuer,
        "issuerOib": oib.trim(),
        "value": num(face),
        "balance": num(bal),
        "status": status,
        "issuedAt": sold_at.format("%Y-%m-%d").to_string(),
        "expiresAt": until.format("%Y-%m-%d").to_string(),
        "reactivatableUntil": react.format("%Y-%m-%d").to_string(),
        "recipientName": recipient,
    })))
}
