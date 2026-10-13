//! Loyalty API — the contract the legacy wshp app exposed under
//! `/wshp/rest/api/loyalty/…`, re-implemented on Nimbus so the website
//! (studiomarcela.hr `/loyalty`) and Nimbus Booking switch by changing one
//! base URL. Same paths, same JSON keys, same `X-API-Key` header (or
//! `?apiKey=`); keys come from `API_KEYS`. No session cookie is involved.
//!
//! Identity: `customers.user_uuid` is the key Booking stores on its users —
//! generated here on first contact when a customer has none.

use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::AppState;

use super::vouchers::norm_card;

// ---------------------------------------------------------------- errors

pub struct ApiError {
    status: StatusCode,
    msg: String,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, msg: impl Into<String>) -> Self {
        Self { status, msg: msg.into() }
    }
    pub(crate) fn bad(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, msg)
    }
    pub(crate) fn not_found(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, msg)
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        tracing::error!(error = %e, "loyalty api: database error");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Database error")
    }
}

impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        Self::bad(format!("Request body is required (JSON): {e}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.msg }))).into_response()
    }
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;

// ---------------------------------------------------------------- auth

/// Extractor: a valid API key was presented (header `X-API-Key` or `?apiKey=`).
pub struct ApiKey;

impl FromRequestParts<AppState> for ApiKey {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        if state.config.api_keys.is_empty() {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "API disabled: no API_KEYS configured on this instance.",
            ));
        }
        let from_header = parts
            .headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        let from_query = || {
            parts
                .uri
                .query()
                .and_then(|q| {
                    q.split('&').find_map(|kv| {
                        let (k, v) = kv.split_once('=')?;
                        (k == "apiKey").then(|| v.trim().to_string())
                    })
                })
                .filter(|v| !v.is_empty())
        };
        let Some(key) = from_header.or_else(from_query) else {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "API key is required. Provide it via X-API-Key header or apiKey query parameter.",
            ));
        };
        if state.config.api_keys.iter().any(|k| k == &key) {
            Ok(ApiKey)
        } else {
            Err(ApiError::new(StatusCode::UNAUTHORIZED, "Invalid or expired API key."))
        }
    }
}

// ---------------------------------------------------------------- data

#[derive(sqlx::FromRow)]
pub(crate) struct Cust {
    pub id: i64,
    pub name: String,
    pub loyalty_card_uid: Option<String>,
    pub user_uuid: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub address: String,
    pub loyalty_member: bool,
    pub created_at: DateTime<Utc>,
}

const CUST_SQL: &str = "SELECT id, name, loyalty_card_uid, user_uuid, email, phone, address,
                               loyalty_member, created_at
                        FROM customers WHERE active";

async fn by_card(pool: &PgPool, uid: &str) -> ApiResult<Option<Cust>> {
    Ok(sqlx::query_as(&format!("{CUST_SQL} AND upper(loyalty_card_uid) = $1"))
        .bind(uid)
        .fetch_optional(pool)
        .await?)
}

async fn by_id(pool: &PgPool, id: i64) -> ApiResult<Option<Cust>> {
    Ok(sqlx::query_as(&format!("{CUST_SQL} AND id = $1")).bind(id).fetch_optional(pool).await?)
}

pub(crate) async fn by_uuid(pool: &PgPool, uuid: &str) -> ApiResult<Option<Cust>> {
    Ok(sqlx::query_as(&format!("{CUST_SQL} AND user_uuid = $1")).bind(uuid).fetch_optional(pool).await?)
}

/// Members first, then the oldest row — the legacy `getByEmail` also returned one.
pub(crate) async fn by_email(pool: &PgPool, email: &str) -> ApiResult<Option<Cust>> {
    Ok(sqlx::query_as(&format!(
        "{CUST_SQL} AND lower(email) = lower($1) ORDER BY loyalty_member DESC, id LIMIT 1"
    ))
    .bind(email)
    .fetch_optional(pool)
    .await?)
}

/// Digits only, so "+385 91 123 4567", "0911234567" and "091/123-4567" meet.
pub fn phone_digits(p: &str) -> String {
    p.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// Exact match first, then the national number (digits without +385 / leading 0).
pub(crate) async fn by_phone(pool: &PgPool, phone: &str) -> ApiResult<Option<Cust>> {
    if let Some(c) = sqlx::query_as::<_, Cust>(&format!(
        "{CUST_SQL} AND trim(phone) = $1 ORDER BY loyalty_member DESC, id LIMIT 1"
    ))
    .bind(phone.trim())
    .fetch_optional(pool)
    .await?
    {
        return Ok(Some(c));
    }
    // National number without +385 / trunk 0: "+385 98 804 023" = "098804023" = "98804023".
    let digits = phone_digits(phone);
    let national = digits.strip_prefix("385").unwrap_or(&digits).trim_start_matches('0');
    if national.len() < 8 {
        return Ok(None);
    }
    Ok(sqlx::query_as(&format!(
        "{CUST_SQL} AND regexp_replace(regexp_replace(coalesce(phone, ''), '\\D', '', 'g'), '^(385)?0*', '') = $1
         ORDER BY loyalty_member DESC, id LIMIT 1"
    ))
    .bind(national)
    .fetch_optional(pool)
    .await?)
}

/// Nimbus keeps one `name`; the contract has first/last. Last token = surname.
pub fn split_name(name: &str) -> (String, String) {
    let t = name.trim();
    match t.rsplit_once(char::is_whitespace) {
        Some((first, last)) => (first.trim().to_string(), last.to_string()),
        None => (t.to_string(), String::new()),
    }
}

/// Join the contract's first/last back into Nimbus' single name.
fn join_name(first: &str, last: &str) -> String {
    format!("{} {}", first.trim(), last.trim()).trim().to_string()
}

fn iso(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

fn num(d: Decimal) -> Value {
    json!(d.to_f64().unwrap_or(0.0))
}

/// The `LoyaltyCustomerDiscountsResponseDTO` shape (plus `joinDate`).
async fn customer_json(pool: &PgPool, c: &Cust) -> ApiResult<Value> {
    // Same availability rule as the till (pos.rs): active/permanent, started, not expired.
    let rows: Vec<(i64, String, Decimal, String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT id, description, percent, status::text, earned_at, expires_at
         FROM customer_discounts
         WHERE customer_id = $1 AND status IN ('available', 'permanent')
           AND earned_at <= now() AND (expires_at IS NULL OR expires_at > now())
         ORDER BY earned_at DESC",
    )
    .bind(c.id)
    .fetch_all(pool)
    .await?;
    let discounts: Vec<Value> = rows
        .into_iter()
        .map(|(id, description, percent, status, earned, expires)| {
            let permanent = status == "permanent";
            json!({
                "id": id,
                "description": description,
                "discountPercentage": num(percent),
                "discountAmount": 0.0,
                "discountType": if permanent { "PERMANENT" } else { "AVAILABLE" },
                "earnedDate": iso(earned),
                "expiryDate": expires.map(iso),
                "activityType": if permanent && description == "Loyalty" { Some("LOYALTY_BASE") } else { None },
            })
        })
        .collect();
    let (first, last) = split_name(&c.name);
    Ok(json!({
        "customerId": c.id,
        "customerName": first,
        "customerLastName": last,
        "loyaltyCardUID": c.loyalty_card_uid,
        "userUuid": c.user_uuid,
        "email": c.email,
        "phone": c.phone,
        "address": c.address,
        "joinDate": iso(c.created_at),
        "discountCount": discounts.len(),
        "discounts": discounts,
    }))
}

// ---------------------------------------------------------------- endpoints

/// GET /rest/api/loyalty/health — configured-key smoke test for the runbook.
pub async fn health(State(state): State<AppState>, _k: ApiKey) -> ApiResult<Json<Value>> {
    let (customers, members): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(*) FILTER (WHERE loyalty_member) FROM customers WHERE active",
    )
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({ "ok": true, "customers": customers, "loyaltyMembers": members })))
}

/// GET /rest/api/loyalty/discounts/card/{cardNumber}
pub async fn discounts_by_card(
    State(state): State<AppState>,
    _k: ApiKey,
    Path(card): Path<String>,
) -> ApiResult<Json<Value>> {
    let uid = norm_card(&card);
    if uid.is_empty() {
        return Err(ApiError::bad("Card number is required"));
    }
    let Some(c) = by_card(&state.pool, &uid).await? else {
        if card_registry(&state.pool, state.config.loyalty_brand_id, &uid).await?.map(|r| r.retired).unwrap_or(false) {
            return Err(ApiError::new(StatusCode::GONE, format!("card_retired: loyalty card {uid} was reported lost or replaced")));
        }
        return Err(ApiError::not_found(format!("Customer not found with loyalty card number: {}", card.trim())));
    };
    Ok(Json(customer_json(&state.pool, &c).await?))
}

// ---------------------------------------------------------------- cards

struct CardRow {
    source: String,
    retired: bool,
}

/// Registry facts about a card of the loyalty brand (None = not a printed/known card).
async fn card_registry(pool: &PgPool, brand_id: i64, uid: &str) -> ApiResult<Option<CardRow>> {
    let row: Option<(String, bool)> =
        sqlx::query_as("SELECT source, retired_at IS NOT NULL FROM loyalty_cards WHERE uid = $1 AND brand_id = $2")
            .bind(uid)
            .bind(brand_id)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(source, retired)| CardRow { source, retired }))
}

/// GET /rest/api/loyalty/cards/{uid} — what the registry knows about one card
/// (bare UID or the QR URL); never any owner data.
pub async fn card_info(State(state): State<AppState>, _k: ApiKey, Path(raw): Path<String>) -> ApiResult<Json<Value>> {
    let uid = super::shop_api::scanned_card_uid(&raw);
    if uid.is_empty() {
        return Err(ApiError::bad("Card UID is required"));
    }
    let reg = card_registry(&state.pool, state.config.loyalty_brand_id, &uid).await?;
    let registered = by_card(&state.pool, &uid).await?.is_some();
    Ok(Json(json!({
        "uid": uid,
        "known": reg.is_some(),
        "registered": registered,
        "source": reg.as_ref().map(|r| r.source.as_str()),
        "retired": reg.as_ref().map(|r| r.retired).unwrap_or(false),
    })))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct LinkCard {
    card_uid: Option<String>,
    user_uuid: Option<String>,
    name: Option<String>,
    last_name: Option<String>,
    email: Option<String>,
    phone: Option<String>,
    /// The person already has a printed card and confirmed it is lost/stolen: retire it
    /// and move its vouchers onto the new card. Not needed when the old card is a
    /// 'generated' (online-only) one — a printed card simply supersedes it.
    replace: bool,
}

/// POST /rest/api/loyalty/cards/link — a signed-in website customer scanned a
/// printed card: attach it to her (found by userUuid, e-mail, phone — or created).
/// Errors carry a machine code first: `card_unknown`, `card_retired`,
/// `card_taken` (registered to someone else), `has_card` (needs `replace`),
/// `name_required` (new customer without a name).
pub async fn link_card(
    State(state): State<AppState>,
    _k: ApiKey,
    body: Result<Json<LinkCard>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body?;
    let brand_id = state.config.loyalty_brand_id;
    let uid = ne(&req.card_uid).map(super::shop_api::scanned_card_uid).unwrap_or_default();
    if uid.is_empty() {
        return Err(ApiError::bad("Card UID is required"));
    }
    let Some(card) = card_registry(&state.pool, brand_id, &uid).await? else {
        return Err(ApiError::not_found(format!("card_unknown: {uid} is not in the card registry")));
    };
    if card.retired {
        return Err(ApiError::new(StatusCode::GONE, format!("card_retired: {uid} was reported lost or replaced")));
    }

    // The person, the same way lookup-sync finds her.
    let mut person = None;
    if let Some(u) = ne(&req.user_uuid) {
        person = by_uuid(&state.pool, u).await?;
    }
    if person.is_none() {
        if let Some(e) = ne(&req.email) {
            person = by_email(&state.pool, e).await?;
        }
    }
    if person.is_none() {
        if let Some(p) = ne(&req.phone) {
            person = by_phone(&state.pool, p).await?;
        }
    }

    if let Some(holder) = by_card(&state.pool, &uid).await? {
        if person.as_ref().map(|p| p.id) == Some(holder.id) {
            let mut out = customer_json(&state.pool, &holder).await?;
            out["result"] = json!("already");
            return Ok(Json(out));
        }
        return Err(ApiError::new(StatusCode::CONFLICT, format!("card_taken: {uid} is registered to another customer")));
    }

    let (customer_id, result) = match person {
        None => {
            let Some(first) = ne(&req.name) else { return Err(ApiError::bad("name_required: new customer needs a name")) };
            let last = ne(&req.last_name).unwrap_or("");
            let mut tx = state.pool.begin().await?;
            let (id,): (i64,) = sqlx::query_as(
                "INSERT INTO customers (brand_id, name, email, phone, address, loyalty_card_uid, loyalty_member,
                                        user_uuid, gdpr_consent_at)
                 VALUES ($1, $2, $3, $4, '', $5, true, COALESCE($6, gen_random_uuid()::text), now())
                 RETURNING id",
            )
            .bind(brand_id)
            .bind(if last.is_empty() { first.to_string() } else { join_name(first, last) })
            .bind(ne(&req.email))
            .bind(ne(&req.phone))
            .bind(&uid)
            .bind(ne(&req.user_uuid))
            .fetch_one(&mut *tx)
            .await?;
            base_discount(&mut tx, id).await?;
            tx.commit().await?;
            (id, "created")
        }
        Some(p) => {
            let old = p.loyalty_card_uid.as_deref().map(norm_card).filter(|u| !u.is_empty());
            let mut tx = state.pool.begin().await?;
            let result = match old {
                None => "linked",
                Some(old) => {
                    let old_reg = card_registry(&state.pool, brand_id, &old).await?;
                    // A printed card is replaced only on the holder's say-so; an online-only
                    // 'generated' card (or a UID outside the registry) is simply superseded.
                    let printed = old_reg.as_ref().map(|r| r.source == "pool").unwrap_or(false);
                    if printed && !req.replace {
                        return Err(ApiError::new(
                            StatusCode::CONFLICT,
                            format!("has_card: customer already holds card {old}; send replace=true after she confirms it is lost"),
                        ));
                    }
                    let reason = if printed { format!("lost, replaced by {uid}") } else { format!("superseded by {uid}") };
                    sqlx::query("UPDATE loyalty_cards SET retired_at = now(), retired_reason = $2 WHERE uid = $1 AND brand_id = $3")
                        .bind(&old)
                        .bind(&reason)
                        .bind(brand_id)
                        .execute(&mut *tx)
                        .await?;
                    let moved = sqlx::query("UPDATE vouchers SET card_uid = $2 WHERE card_uid = $1")
                        .bind(&old)
                        .bind(&uid)
                        .execute(&mut *tx)
                        .await?
                        .rows_affected();
                    tracing::info!(customer = p.id, old = %old, new = %uid, moved, "loyalty api: card replaced");
                    "replaced"
                }
            };
            sqlx::query(
                "UPDATE customers SET loyalty_card_uid = $2, loyalty_member = true,
                        email = COALESCE(NULLIF(trim(email), ''), $3),
                        phone = COALESCE(NULLIF(trim(phone), ''), $4),
                        user_uuid = COALESCE(user_uuid, gen_random_uuid()::text)
                 WHERE id = $1",
            )
            .bind(p.id)
            .bind(&uid)
            .bind(ne(&req.email))
            .bind(ne(&req.phone))
            .execute(&mut *tx)
            .await?;
            base_discount(&mut tx, p.id).await?;
            tx.commit().await?;
            (p.id, result)
        }
    };
    tracing::info!(customer = customer_id, card = %uid, result, "loyalty api: card linked from the website");
    let c = by_id(&state.pool, customer_id).await?.ok_or_else(|| ApiError::not_found("Customer vanished"))?;
    let mut out = customer_json(&state.pool, &c).await?;
    out["result"] = json!(result);
    Ok(Json(out))
}

/// The permanent 10 % member discount, once (what registration at the till / website grants).
async fn base_discount(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, customer_id: i64) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO customer_discounts (customer_id, description, percent, status)
         SELECT $1, 'Loyalty', 10, 'permanent'
         WHERE NOT EXISTS (SELECT 1 FROM customer_discounts WHERE customer_id = $1 AND status = 'permanent' AND description = 'Loyalty')",
    )
    .bind(customer_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// GET /rest/api/loyalty/discounts/customer/{customerId}
pub async fn discounts_by_customer(
    State(state): State<AppState>,
    _k: ApiKey,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let Some(c) = by_id(&state.pool, id).await? else {
        return Err(ApiError::not_found(format!("Customer not found with ID: {id}")));
    };
    if !c.loyalty_member {
        return Err(ApiError::bad("Customer is not enrolled in loyalty program"));
    }
    Ok(Json(customer_json(&state.pool, &c).await?))
}

/// GET /rest/api/loyalty/customers/uuid/{userUuid}
pub async fn customer_by_uuid(
    State(state): State<AppState>,
    _k: ApiKey,
    Path(uuid): Path<String>,
) -> ApiResult<Json<Value>> {
    let uuid = uuid.trim();
    if uuid.is_empty() {
        return Err(ApiError::bad("User UUID is required"));
    }
    let Some(c) = by_uuid(&state.pool, uuid).await? else {
        return Err(ApiError::not_found(format!("Customer not found with user UUID: {uuid}")));
    };
    Ok(Json(customer_json(&state.pool, &c).await?))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct DepositsQuery {
    user_uuid: Option<String>,
    phone: Option<String>,
}

/// Open predujmovi (deposits) of a customer, for the booking appointment popup:
/// `GET /rest/api/loyalty/deposits?userUuid=…&phone=…` → the customer (by uuid,
/// then phone) and the deposits that a service receipt will deduct. Unknown
/// customer → `customerId: null`, empty list (not an error).
pub async fn deposits(
    State(state): State<AppState>,
    _k: ApiKey,
    Query(q): Query<DepositsQuery>,
) -> ApiResult<Json<Value>> {
    let mut found: Option<Cust> = None;
    if let Some(u) = ne(&q.user_uuid) {
        found = by_uuid(&state.pool, u).await?;
    }
    if found.is_none() {
        if let Some(p) = ne(&q.phone) {
            found = by_phone(&state.pool, p).await?;
        }
    }
    let Some(c) = found else {
        return Ok(Json(json!({ "customerId": null, "open": [], "openTotal": "0.00" })));
    };
    let open = super::deposits::open_for_customer_any(&state.pool, c.id)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let total: rust_decimal::Decimal = open.iter().map(|d| d.amount).sum();
    Ok(Json(json!({
        "customerId": c.id,
        "customerName": c.name,
        "openTotal": format!("{total:.2}"),
        "open": open.iter().map(|d| json!({
            "id": d.id,
            "amount": format!("{:.2}", d.amount),
            "purpose": d.purpose,
            "receipt": d.receipt,
            "date": d.date,
            "company": d.company_name,
        })).collect::<Vec<_>>(),
    })))
}

fn ne(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct LookupSync {
    user_uuid: Option<String>,
    name: Option<String>,
    last_name: Option<String>,
    email: Option<String>,
    phone: Option<String>,
}

/// POST /rest/api/loyalty/customers/lookup-sync — by userUuid first, else (or when
/// Booking's stored uuid no longer matches a row — merged/deleted customer) by e-mail,
/// then phone. Non-empty request fields are written back (Booking's customer edit
/// form); a customer without a uuid gets one here.
pub async fn lookup_sync(
    State(state): State<AppState>,
    _k: ApiKey,
    body: Result<Json<LookupSync>, JsonRejection>,
) -> ApiResult<Json<Value>> {
    let Json(req) = body?;
    let by_uuid_hit = match ne(&req.user_uuid) {
        Some(uuid) => by_uuid(&state.pool, uuid).await?,
        None => None,
    };
    let c = if let Some(c) = by_uuid_hit {
        c
    } else {
        let (email, phone) = (ne(&req.email), ne(&req.phone));
        if email.is_none() && phone.is_none() {
            return Err(if ne(&req.user_uuid).is_some() {
                ApiError::not_found("No customer found with the given user UUID")
            } else {
                ApiError::bad("At least one of userUuid, email or phone is required for lookup")
            });
        }
        let mut found = None;
        if let Some(e) = email {
            found = by_email(&state.pool, e).await?;
        }
        if found.is_none() {
            if let Some(p) = phone {
                found = by_phone(&state.pool, p).await?;
            }
        }
        found.ok_or_else(|| ApiError::not_found("No customer found with the given email or phone"))?
    };

    // Sync: only non-empty values, never blank a field.
    let new_name = match (ne(&req.name), ne(&req.last_name)) {
        (Some(f), Some(l)) => Some(join_name(f, l)),
        (Some(f), None) => Some(f.to_string()),
        (None, Some(l)) => Some(l.to_string()),
        (None, None) => None,
    };
    let new_email = ne(&req.email).map(str::to_string);
    let new_phone = ne(&req.phone).map(str::to_string);
    sqlx::query(
        "UPDATE customers SET
            name = COALESCE($2, name),
            email = COALESCE($3, email),
            phone = COALESCE($4, phone),
            user_uuid = COALESCE(user_uuid, gen_random_uuid()::text)
         WHERE id = $1",
    )
    .bind(c.id)
    .bind(new_name)
    .bind(new_email)
    .bind(new_phone)
    .execute(&state.pool)
    .await?;
    let c = by_id(&state.pool, c.id).await?.ok_or_else(|| ApiError::not_found("Customer vanished"))?;
    Ok(Json(customer_json(&state.pool, &c).await?))
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct CreateCustomer {
    name: Option<String>,
    last_name: Option<String>,
    card_number: Option<String>,
    email: Option<String>,
    phone: Option<String>,
    address: Option<String>,
    date_of_birth: Option<String>,
}

/// "2001-05-17T00:00:00Z" | "2001-05-17" → date; anything else → None.
pub fn parse_dob(v: &str) -> Option<NaiveDate> {
    let v = v.trim();
    if v.len() < 10 {
        return None;
    }
    NaiveDate::parse_from_str(&v[..10], "%Y-%m-%d").ok()
}

/// POST /rest/api/loyalty/customers — card registration from the website
/// (QR on the printed card) or from Booking's admin UI. The card joins the
/// registry, the customer gets the permanent 10 % base discount, like the till.
pub async fn create_customer(
    State(state): State<AppState>,
    _k: ApiKey,
    body: Result<Json<CreateCustomer>, JsonRejection>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let Json(req) = body?;
    let Some(first) = ne(&req.name) else { return Err(ApiError::bad("Name is required")) };
    let Some(last) = ne(&req.last_name) else { return Err(ApiError::bad("Last name is required")) };
    let Some(card) = ne(&req.card_number) else { return Err(ApiError::bad("Card number is required")) };
    let uid = norm_card(card);
    if by_card(&state.pool, &uid).await?.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("Customer with loyalty card number '{card}' already exists"),
        ));
    }
    if card_registry(&state.pool, state.config.loyalty_brand_id, &uid).await?.map(|r| r.retired).unwrap_or(false) {
        return Err(ApiError::new(StatusCode::GONE, format!("card_retired: loyalty card '{card}' was reported lost or replaced")));
    }
    // A printed (registry) card knows its brand; anything else lands in the configured brand.
    let brand: Option<(i64,)> = sqlx::query_as("SELECT brand_id FROM loyalty_cards WHERE uid = $1")
        .bind(&uid)
        .fetch_optional(&state.pool)
        .await?;
    let brand_id = brand.map(|b| b.0).unwrap_or(state.config.loyalty_brand_id);
    let address = ne(&req.address).filter(|a| *a != "no_address").unwrap_or("");
    let birthday = ne(&req.date_of_birth).and_then(parse_dob);

    let mut tx = state.pool.begin().await?;
    let (id, user_uuid): (i64, String) = sqlx::query_as(
        "INSERT INTO customers (brand_id, name, email, phone, address, loyalty_card_uid, loyalty_member,
                                birthday, user_uuid, gdpr_consent_at)
         VALUES ($1, $2, $3, $4, $5, $6, true, $7, gen_random_uuid()::text, now())
         RETURNING id, user_uuid",
    )
    .bind(brand_id)
    .bind(join_name(first, last))
    .bind(ne(&req.email))
    .bind(ne(&req.phone))
    .bind(address)
    .bind(&uid)
    .bind(birthday)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query("INSERT INTO loyalty_cards (uid, brand_id, source) VALUES ($1, $2, 'customer') ON CONFLICT DO NOTHING")
        .bind(&uid)
        .bind(brand_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO customer_discounts (customer_id, description, percent, status)
         VALUES ($1, 'Loyalty', 10, 'permanent')",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(customer = id, card = %uid, "loyalty api: customer created");

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "customerId": id,
            "customerName": first,
            "customerLastName": last,
            "loyaltyCardUID": uid,
            "userUuid": user_uuid,
            "email": ne(&req.email),
            "phone": ne(&req.phone),
            "address": address,
            "dateOfBirth": birthday.map(|d| format!("{d}T00:00:00Z")),
            "loyaltyProgram": true,
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_split_and_join() {
        assert_eq!(split_name("Ana Marija Horvat"), ("Ana Marija".into(), "Horvat".into()));
        assert_eq!(split_name("  Ana "), ("Ana".into(), String::new()));
        assert_eq!(join_name(" Ana ", " Horvat "), "Ana Horvat");
        assert_eq!(join_name("Ana", ""), "Ana");
    }

    #[test]
    fn phone_and_dob() {
        assert_eq!(phone_digits("+385 91/123-4567"), "385911234567");
        assert_eq!(parse_dob("2001-05-17T00:00:00Z"), NaiveDate::from_ymd_opt(2001, 5, 17));
        assert_eq!(parse_dob("2001-05-17"), NaiveDate::from_ymd_opt(2001, 5, 17));
        assert_eq!(parse_dob(""), None);
        assert_eq!(parse_dob("17.05.2001"), None);
    }

    #[test]
    fn iso_dates_parse_on_both_consumers() {
        // Booking: replace T/Z, substring(0,19); site: split at 'T'.
        let t = chrono::DateTime::parse_from_rfc3339("2026-03-04T09:26:12.121Z").unwrap().with_timezone(&Utc);
        let s = iso(t);
        assert_eq!(s, "2026-03-04T09:26:12.121Z");
        assert_eq!(&s.replace('T', " ").replace('Z', "")[..19], "2026-03-04 09:26:12");
    }
}


// ---------------------------------------------------------------- website price list

/// `GET /rest/api/office/pricelist/{office_id}` — the legacy wshp
/// `OfficePricelistResource`: every web-visible product of an office with
/// its effective (pricelist) price, in POS group order. The website's
/// cjenik page and the booking deep links (`productUuid`) consume this.
pub async fn office_pricelist(
    State(state): State<AppState>,
    _k: ApiKey,
    Path(office_id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let exists: Option<(i64,)> = sqlx::query_as("SELECT id FROM offices WHERE id = $1 AND active")
        .bind(office_id)
        .fetch_optional(&state.pool)
        .await?;
    if exists.is_none() {
        return Err(ApiError::not_found(format!("Office not found: {office_id}")));
    }
    let rows: Vec<(i64, Option<String>, String, Decimal, i32, Option<i64>, Option<String>, bool)> = sqlx::query_as(
        "SELECT p.id, p.service_uuid, p.name, COALESCE(pli.price, p.price), COALESCE(p.sort_key, 0),
                g.id, g.name, p.is_service
         FROM office_products op
         JOIN products p ON p.id = op.product_id
         JOIN offices o ON o.id = op.office_id
         LEFT JOIN office_price_items pli ON pli.office_id = o.id AND pli.product_id = p.id
         LEFT JOIN product_groups g ON g.id = p.group_id
         WHERE op.office_id = $1 AND op.active AND p.active AND p.deleted_at IS NULL AND p.web_visible
           AND (o.price_list_id IS NULL OR pli.product_id IS NOT NULL)
         ORDER BY COALESCE(g.sort_key, 999), p.sort_key, p.name",
    )
    .bind(office_id)
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, uuid, name, price, prio, gid, gname, is_service)| {
            json!({
                "productId": id,
                "productUuid": uuid,
                "productName": name,
                "listPrice": price.to_f64().unwrap_or(0.0),
                "priority": prio,
                "productCategoryId": gid,
                "productCategoryName": gname,
                "service": is_service,
            })
        })
        .collect();
    Ok(Json(Value::Array(items)))
}
