use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::AppState;

#[derive(Template)]
#[template(path = "pages/customers.html")]
struct CustomersPage {
    s: Session,
    active: &'static str,
    rows: Vec<(i64, String, String, String, bool)>, // id, name, card, contact, loyalty
    q: String,
}

#[derive(Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub q: String,
}

pub async fn list(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<ListQuery>,
) -> AppResult<Html<String>> {
    let rows: Vec<(i64, String, Option<String>, Option<String>, Option<String>, bool)> =
        sqlx::query_as(
            "SELECT id, name, loyalty_card_uid, email, phone, loyalty_member FROM customers
             WHERE brand_id = $1 AND active
               AND ($2 = '' OR name ILIKE '%' || $2 || '%' OR lower(loyalty_card_uid) = lower($2) OR oib = $2)
             ORDER BY name LIMIT 300",
        )
        .bind(s.brand_id)
        .bind(q.q.trim())
        .fetch_all(&state.pool)
        .await?;
    super::html(CustomersPage {
        s,
        active: "customers",
        rows: rows
            .into_iter()
            .map(|(id, name, card, email, phone, member)| {
                let contact = [email, phone].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                (id, name, card.unwrap_or_default(), contact, member)
            })
            .collect(),
        q: q.q,
    })
}

#[derive(Deserialize)]
pub struct CustomerForm {
    pub name: String,
    #[serde(default)]
    pub oib: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub loyalty_card_uid: String,
    #[serde(default)]
    pub birthday: String,
    #[serde(default)]
    pub is_company: bool,
    /// Platform partner (GoCierge model): offered as a POS checkout path that
    /// issues an immediate B2B eRačun. Needs an OIB to actually show up.
    #[serde(default)]
    pub is_partner: bool,
    #[serde(default)]
    pub gdpr_consent: bool,
}

fn norm(v: &str) -> Option<&str> {
    let t = v.trim();
    if t.is_empty() { None } else { Some(t) }
}

pub async fn create(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<CustomerForm>,
) -> AppResult<impl IntoResponse> {
    if f.name.trim().is_empty() {
        return Err(AppError::Bad("Ime je obavezno.".into()));
    }
    let birthday = chrono::NaiveDate::parse_from_str(&f.birthday, "%Y-%m-%d").ok();
    let card = norm(&f.loyalty_card_uid);
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO customers (brand_id, name, oib, email, phone, address, loyalty_card_uid,
                                loyalty_member, birthday, is_company, is_partner, gdpr_consent_at, user_uuid)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11, CASE WHEN $12 THEN now() END, gen_random_uuid()::text)
         RETURNING id",
    )
    .bind(s.brand_id)
    .bind(f.name.trim())
    .bind(norm(&f.oib))
    .bind(norm(&f.email))
    .bind(norm(&f.phone))
    .bind(f.address.trim())
    .bind(card)
    .bind(card.is_some())
    .bind(birthday)
    .bind(f.is_company)
    .bind(f.is_partner)
    .bind(f.gdpr_consent)
    .fetch_one(&state.pool)
    .await?;

    // The card joins the registry (printed batches are imported in Postavke; a
    // card typed here that isn't in the pool is still a real card).
    if let Some(c) = card {
        sqlx::query("INSERT INTO loyalty_cards (uid, brand_id, source) VALUES ($1, $2, 'customer') ON CONFLICT DO NOTHING")
            .bind(super::vouchers::norm_card(c))
            .bind(s.brand_id)
            .execute(&state.pool)
            .await?;
    }
    // Legacy rule worth keeping: enrolling with a card grants the permanent 10% base discount.
    if card.is_some() {
        sqlx::query(
            "INSERT INTO customer_discounts (customer_id, description, percent, status)
             VALUES ($1, 'Loyalty', 10, 'permanent')",
        )
        .bind(id)
        .execute(&state.pool)
        .await?;
    }
    Ok(Redirect::to(&format!("/customers/{id}")))
}

#[derive(Template)]
#[template(path = "pages/customer_detail.html")]
struct DetailPage {
    s: Session,
    active: &'static str,
    id: i64,
    name: String,
    oib: String,
    email: String,
    phone: String,
    address: String,
    card: String,
    birthday: String,
    is_company: bool,
    is_partner: bool,
    gdpr: String,
    discounts: Vec<(String, String, String, String)>, // desc, percent, status, dates
    purchases: Vec<(i64, String, String, String)>,    // id, number, date, total
    total_spent: String,
    /// Poklon bonovi on this person's card: id, number, issuer, balance, status, valid until.
    vouchers: Vec<(i64, String, String, String, &'static str, String)>,
    voucher_balance: String,
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let row: Option<(String, Option<String>, Option<String>, Option<String>, String, Option<String>, Option<chrono::NaiveDate>, bool, bool, Option<chrono::DateTime<chrono::Utc>>)> =
        sqlx::query_as(
            "SELECT name, oib, email, phone, address, loyalty_card_uid, birthday, is_company, is_partner, gdpr_consent_at
             FROM customers WHERE id = $1 AND brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((name, oib, email, phone, address, card, birthday, is_company, is_partner, gdpr)) = row else {
        return Err(AppError::NotFound);
    };

    let discounts: Vec<(String, Decimal, String, chrono::DateTime<chrono::Utc>, Option<chrono::DateTime<chrono::Utc>>)> =
        sqlx::query_as(
            "SELECT description, percent, status::text, earned_at, used_at
             FROM customer_discounts WHERE customer_id = $1 ORDER BY id DESC LIMIT 50",
        )
        .bind(id)
        .fetch_all(&state.pool)
        .await?;

    let purchases: Vec<(i64, String, chrono::DateTime<chrono::Utc>, Decimal)> = sqlx::query_as(
        "SELECT id, display_number, issued_at, total FROM invoices
         WHERE customer_id = $1 ORDER BY id DESC LIMIT 30",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    let (total_spent,): (Option<Decimal>,) =
        sqlx::query_as("SELECT SUM(total) FROM invoices WHERE customer_id = $1")
            .bind(id)
            .fetch_one(&state.pool)
            .await?;

    let vouchers: Vec<(i64, String, String, Decimal, String, chrono::NaiveDate)> = sqlx::query_as(
        "SELECT v.id, v.display_number, c.name, v.balance, v.status::text, v.valid_until
         FROM vouchers v JOIN companies c ON c.id = v.issuer_company_id
         WHERE v.holder_customer_id = $1
            OR ($2::text <> '' AND v.card_uid = $2)
         ORDER BY (v.status = 'active') DESC, v.valid_until, v.id",
    )
    .bind(id)
    .bind(super::vouchers::norm_card(card.as_deref().unwrap_or("")))
    .fetch_all(&state.pool)
    .await?;
    let voucher_balance: Decimal = vouchers.iter().filter(|v| v.4 == "active").map(|v| v.3).sum();
    super::html(DetailPage {
        vouchers: vouchers
            .into_iter()
            .map(|(vid, num, issuer, bal, st, vu)| {
                (vid, num, issuer, eur(bal), super::vouchers::status_hr(&st), vu.format("%d.%m.%Y.").to_string())
            })
            .collect(),
        voucher_balance: eur(voucher_balance),
        s,
        active: "customers",
        id,
        name,
        oib: oib.map(|v| v.trim().to_string()).unwrap_or_default(),
        email: email.unwrap_or_default(),
        phone: phone.unwrap_or_default(),
        address,
        card: card.unwrap_or_default(),
        birthday: birthday.map(|d| d.to_string()).unwrap_or_default(),
        is_company,
        is_partner,
        gdpr: gdpr
            .map(|t| t.with_timezone(&Zagreb).format("%d.%m.%Y").to_string())
            .unwrap_or_default(),
        discounts: discounts
            .into_iter()
            .map(|(d, p, st, earned, used)| {
                let status_hr = match st.as_str() {
                    "available" => "dostupan",
                    "used" => "iskorišten",
                    "permanent" => "trajni",
                    _ => "istekao",
                };
                let dates = match used {
                    Some(u) => format!("iskorišten {}", u.with_timezone(&Zagreb).format("%d.%m.%Y")),
                    None => format!("od {}", earned.with_timezone(&Zagreb).format("%d.%m.%Y")),
                };
                (d, format!("{}%", p.normalize()), status_hr.to_string(), dates)
            })
            .collect(),
        purchases: purchases
            .into_iter()
            .map(|(pid, num, at, total)| {
                (pid, num, at.with_timezone(&Zagreb).format("%d.%m.%Y").to_string(), eur(total))
            })
            .collect(),
        total_spent: eur(total_spent.unwrap_or_default()),
    })
}

pub async fn update(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<CustomerForm>,
) -> AppResult<impl IntoResponse> {
    let birthday = chrono::NaiveDate::parse_from_str(&f.birthday, "%Y-%m-%d").ok();
    let card = norm(&f.loyalty_card_uid);
    let had_card: Option<(Option<String>,)> =
        sqlx::query_as("SELECT loyalty_card_uid FROM customers WHERE id = $1 AND brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    let Some((old_card,)) = had_card else { return Err(AppError::NotFound) };

    sqlx::query(
        "UPDATE customers SET name=$3, oib=$4, email=$5, phone=$6, address=$7,
                loyalty_card_uid=$8, loyalty_member=$9, birthday=$10, is_company=$11, is_partner=$12,
                gdpr_consent_at = CASE WHEN $13 AND gdpr_consent_at IS NULL THEN now() ELSE gdpr_consent_at END
         WHERE id = $1 AND brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .bind(f.name.trim())
    .bind(norm(&f.oib))
    .bind(norm(&f.email))
    .bind(norm(&f.phone))
    .bind(f.address.trim())
    .bind(card)
    .bind(card.is_some())
    .bind(birthday)
    .bind(f.is_company)
    .bind(f.is_partner)
    .bind(f.gdpr_consent)
    .execute(&state.pool)
    .await?;

    if let Some(c) = card {
        sqlx::query("INSERT INTO loyalty_cards (uid, brand_id, source) VALUES ($1, $2, 'customer') ON CONFLICT DO NOTHING")
            .bind(super::vouchers::norm_card(c))
            .bind(s.brand_id)
            .execute(&state.pool)
            .await?;
    }
    if card.is_some() && old_card.is_none() {
        sqlx::query(
            "INSERT INTO customer_discounts (customer_id, description, percent, status)
             SELECT $1, 'Loyalty', 10, 'permanent'
             WHERE NOT EXISTS (SELECT 1 FROM customer_discounts
                               WHERE customer_id = $1 AND description = 'Loyalty' AND status = 'permanent')",
        )
        .bind(id)
        .execute(&state.pool)
        .await?;
    }
    Ok(Redirect::to(&format!("/customers/{id}")))
}

#[derive(Deserialize)]
pub struct DiscountForm {
    pub description: String,
    pub percent: String,
    #[serde(default)]
    pub permanent: bool,
    #[serde(default)]
    pub expires: String,
}

pub async fn add_discount(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<DiscountForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    let owned: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM customers WHERE id = $1 AND brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }
    let percent: Decimal = f
        .percent
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| AppError::Bad("Neispravan postotak.".into()))?;
    if percent <= Decimal::ZERO || percent > Decimal::from(100) {
        return Err(AppError::Bad("Postotak mora biti između 0 i 100.".into()));
    }
    let expires = chrono::NaiveDate::parse_from_str(&f.expires, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(23, 59, 59))
        .map(|dt| dt.and_utc());
    let status = if f.permanent { "permanent" } else { "available" };
    sqlx::query(
        "INSERT INTO customer_discounts (customer_id, description, percent, status, expires_at)
         VALUES ($1, $2, $3, $4::discount_status, $5)",
    )
    .bind(id)
    .bind(f.description.trim())
    .bind(percent)
    .bind(status)
    .bind(expires)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to(&format!("/customers/{id}")))
}
