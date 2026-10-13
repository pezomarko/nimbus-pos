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

pub struct CustomerRow {
    pub id: i64,
    pub name: String,
    pub card: String,
    pub phone: String,
    pub email: String,
    pub member: bool,
    pub is_company: bool,
    pub birthday_soon: bool,
    pub last_visit: String,
    pub visits: i64,
    pub spent: String,
}

#[derive(Template)]
#[template(path = "pages/customers.html")]
struct CustomersPage {
    s: Session,
    active: &'static str,
    rows: Vec<CustomerRow>,
    q: String,
    f: String,
    sort: String,
    count: i64,
    page: i64,
    pages: i64,
    qs: String,
    open_new: bool,
}

#[derive(Deserialize, Default)]
pub struct ListQuery {
    #[serde(default)]
    pub q: String,
    /// "" | loyalty | company | birthday
    #[serde(default)]
    pub f: String,
    /// recent (default) | name | spent
    #[serde(default)]
    pub sort: String,
    #[serde(default)]
    pub page: i64,
    #[serde(default)]
    pub new: String,
}

const CUSTOMER_PAGE: i64 = 50;

pub async fn list(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<ListQuery>,
) -> AppResult<Html<String>> {
    let f = match q.f.as_str() { "loyalty" | "company" | "birthday" => q.f.clone(), _ => String::new() };
    let sort = match q.sort.as_str() { "name" | "spent" => q.sort.clone(), _ => "recent".to_string() };
    let query = q.q.trim().to_string();
    let page = q.page.max(1);
    let filter_sql = "
        FROM customers c
        LEFT JOIN LATERAL (
            SELECT MAX(issued_at) AS last_at, COUNT(*) AS n, COALESCE(SUM(total), 0) AS spent
            FROM invoices i WHERE i.customer_id = c.id AND i.reversal_of IS NULL) st ON true
        WHERE c.brand_id = $1 AND c.active
          AND ($2 = '' OR c.name ILIKE '%' || $2 || '%' OR lower(c.loyalty_card_uid) = lower($2) OR c.oib = $2
               OR c.email ILIKE '%' || $2 || '%' OR regexp_replace(c.phone, '[^0-9]', '', 'g') LIKE '%' || regexp_replace($2, '[^0-9]', '', 'g') || '%' AND $2 ~ '[0-9]{3,}')
          AND ($3 = '' OR ($3 = 'loyalty' AND c.loyalty_member) OR ($3 = 'company' AND c.is_company)
               OR ($3 = 'birthday' AND c.birthday IS NOT NULL AND to_char(c.birthday, 'MM') = to_char(now() AT TIME ZONE 'Europe/Zagreb', 'MM')))";
    let (count,): (i64,) = sqlx::query_as(&format!("SELECT COUNT(*) {filter_sql}"))
        .bind(s.brand_id).bind(&query).bind(&f)
        .fetch_one(&state.pool)
        .await?;
    let pages = ((count + CUSTOMER_PAGE - 1) / CUSTOMER_PAGE).max(1);
    let page = page.min(pages);
    let order = match sort.as_str() {
        "name" => "c.name",
        "spent" => "st.spent DESC, c.name",
        _ => "st.last_at DESC NULLS LAST, c.created_at DESC",
    };
    let rows: Vec<(i64, String, Option<String>, Option<String>, Option<String>, bool, bool, Option<chrono::NaiveDate>, Option<chrono::DateTime<chrono::Utc>>, i64, Decimal)> =
        sqlx::query_as(&format!(
            "SELECT c.id, c.name, c.loyalty_card_uid, c.phone, c.email, c.loyalty_member, c.is_company, c.birthday,
                    st.last_at, st.n, st.spent
             {filter_sql} ORDER BY {order} LIMIT $4 OFFSET $5"
        ))
        .bind(s.brand_id).bind(&query).bind(&f).bind(CUSTOMER_PAGE).bind((page - 1) * CUSTOMER_PAGE)
        .fetch_all(&state.pool)
        .await?;
    let today = chrono::Utc::now().with_timezone(&Zagreb).date_naive();
    let rows = rows
        .into_iter()
        .map(|(id, name, card, phone, email, member, is_company, birthday, last_at, visits, spent)| {
            let birthday_soon = birthday
                .map(|b| {
                    use chrono::Datelike;
                    let bd = b.with_year(today.year()).unwrap_or(b);
                    let d = (bd - today).num_days();
                    (-7..=7).contains(&d)
                })
                .unwrap_or(false);
            CustomerRow {
                id,
                name,
                card: card.unwrap_or_default(),
                phone: phone.unwrap_or_default(),
                email: email.unwrap_or_default(),
                member,
                is_company,
                birthday_soon,
                last_visit: last_at.map(|t| t.with_timezone(&Zagreb).format("%d.%m.%Y.").to_string()).unwrap_or_default(),
                visits,
                spent: if spent.is_zero() { String::new() } else { eur(spent) },
            }
        })
        .collect();
    let qs = format!("q={}&f={}&sort={}", super::invoices::urlenc(&query), f, sort);
    super::html(CustomersPage {
        s,
        active: "customers",
        rows,
        q: query,
        f,
        sort,
        count,
        page,
        pages,
        qs,
        open_new: q.new == "1",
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
    #[serde(default)]
    pub note: String,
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
                                loyalty_member, birthday, is_company, is_partner, gdpr_consent_at, user_uuid, note)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11, CASE WHEN $12 THEN now() END, gen_random_uuid()::text, $13)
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
    .bind(f.note.trim())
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
    birthday_label: String,
    is_company: bool,
    is_partner: bool,
    gdpr: String,
    note: String,
    member: bool,
    created: String,
    discounts: Vec<(i64, String, String, String, String)>, // id, desc, percent, status, dates
    /// id, number, date, total, items summary
    purchases: Vec<(i64, String, String, String, String)>,
    total_spent: String,
    visits: i64,
    last_visit: String,
    avg_ticket: String,
    /// Poklon bonovi on this person's card: id, number, issuer, balance, status, valid until.
    vouchers: Vec<(i64, String, String, String, &'static str, String)>,
    voucher_balance: String,
    /// Predujmovi of this customer (open first) + open sum for the stat tile.
    deposits: Vec<super::deposits::DepositRow>,
    deposit_open: String,
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let row: Option<(String, Option<String>, Option<String>, Option<String>, String, Option<String>, Option<chrono::NaiveDate>, bool, bool, Option<chrono::DateTime<chrono::Utc>>, String, bool, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as(
            "SELECT name, oib, email, phone, address, loyalty_card_uid, birthday, is_company, is_partner, gdpr_consent_at, note, loyalty_member, created_at
             FROM customers WHERE id = $1 AND brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((name, oib, email, phone, address, card, birthday, is_company, is_partner, gdpr, note, member, created)) = row else {
        return Err(AppError::NotFound);
    };

    let discounts: Vec<(i64, String, Decimal, String, chrono::DateTime<chrono::Utc>, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>)> =
        sqlx::query_as(
            "SELECT id, description, percent, status::text, earned_at, used_at, expires_at
             FROM customer_discounts WHERE customer_id = $1 ORDER BY id DESC LIMIT 50",
        )
        .bind(id)
        .fetch_all(&state.pool)
        .await?;

    let purchases: Vec<(i64, String, chrono::DateTime<chrono::Utc>, Decimal, Option<String>)> = sqlx::query_as(
        "SELECT i.id, i.display_number, i.issued_at, i.total,
                (SELECT CASE WHEN length(x.t) > 140 THEN left(x.t, 137) || '…' ELSE x.t END FROM
                   (SELECT string_agg(CASE WHEN ii.quantity <> 1 THEN trim(trailing '.' FROM trim(trailing '0' FROM ii.quantity::text)) || '× ' ELSE '' END || ii.name, ', ' ORDER BY ii.id) AS t
                    FROM invoice_items ii WHERE ii.invoice_id = i.id) x)
         FROM invoices i WHERE i.customer_id = $1 ORDER BY i.id DESC LIMIT 20",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    let (total_spent, visits, last_visit): (Option<Decimal>, i64, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT SUM(total), COUNT(*), MAX(issued_at) FROM invoices WHERE customer_id = $1 AND reversal_of IS NULL")
            .bind(id)
            .fetch_one(&state.pool)
            .await?;
    let total_spent = total_spent.unwrap_or_default();
    let avg_ticket = if visits > 0 { total_spent / Decimal::from(visits) } else { Decimal::ZERO };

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
    let deposits = super::deposits::customer_rows(&state.pool, s.brand_id, id).await?;
    let (deposit_open,): (Option<Decimal>,) =
        sqlx::query_as("SELECT SUM(amount) FROM deposits WHERE customer_id = $1 AND status = 'open'")
            .bind(id)
            .fetch_one(&state.pool)
            .await?;
    let birthday_label = birthday.map(|b| b.format("%d.%m.%Y.").to_string()).unwrap_or_default();
    super::html(DetailPage {
        vouchers: vouchers
            .into_iter()
            .map(|(vid, num, issuer, bal, st, vu)| {
                (vid, num, issuer, eur(bal), super::vouchers::status_hr(&st), vu.format("%d.%m.%Y.").to_string())
            })
            .collect(),
        voucher_balance: eur(voucher_balance),
        deposits,
        deposit_open: eur(deposit_open.unwrap_or_default()),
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
        birthday_label,
        is_company,
        is_partner,
        gdpr: gdpr
            .map(|t| t.with_timezone(&Zagreb).format("%d.%m.%Y.").to_string())
            .unwrap_or_default(),
        note,
        member,
        created: created.with_timezone(&Zagreb).format("%d.%m.%Y.").to_string(),
        discounts: discounts
            .into_iter()
            .map(|(did, d, p, st, earned, used, expires)| {
                let now = chrono::Utc::now();
                let expired = expires.map(|e| e < now).unwrap_or(false) && st != "used";
                let status_hr = match st.as_str() {
                    _ if expired => "istekao",
                    "available" => "dostupan",
                    "used" => "iskorišten",
                    "permanent" => "trajni",
                    _ => "istekao",
                };
                let dates = match (used, expires) {
                    (Some(u), _) => format!("iskorišten {}", u.with_timezone(&Zagreb).format("%d.%m.%Y.")),
                    (None, Some(e)) => format!("vrijedi do {}", e.with_timezone(&Zagreb).format("%d.%m.%Y.")),
                    (None, None) => format!("od {}", earned.with_timezone(&Zagreb).format("%d.%m.%Y.")),
                };
                (did, d, p.normalize().to_string(), status_hr.to_string(), dates)
            })
            .collect(),
        purchases: purchases
            .into_iter()
            .map(|(pid, num, at, total, items)| {
                (pid, num, at.with_timezone(&Zagreb).format("%d.%m.%Y.").to_string(), eur(total), items.unwrap_or_default())
            })
            .collect(),
        total_spent: eur(total_spent),
        visits,
        last_visit: last_visit.map(|t| t.with_timezone(&Zagreb).format("%d.%m.%Y.").to_string()).unwrap_or_default(),
        avg_ticket: eur(avg_ticket),
    })
}

/// Soft-delete: the customer disappears from search and the till; invoices keep the link.
pub async fn deactivate(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    sqlx::query("UPDATE customers SET active = false WHERE id = $1 AND brand_id = $2")
        .bind(id)
        .bind(s.brand_id)
        .execute(&state.pool)
        .await?;
    Ok(Redirect::to("/customers"))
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
                gdpr_consent_at = CASE WHEN $13 AND gdpr_consent_at IS NULL THEN now() ELSE gdpr_consent_at END,
                note = $14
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
    .bind(f.note.trim())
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

#[derive(Deserialize)]
pub struct DiscountEditForm {
    /// "save" (new percent) or "delete".
    pub action: String,
    #[serde(default)]
    pub percent: String,
}

/// Change the percentage of an unused discount row (e.g. the permanent Loyalty
/// 10 % → 20 % for a favoured customer) or remove it. Used rows are frozen —
/// they document a receipt. wshp allowed exactly this on its loyalty page.
pub async fn edit_discount(
    State(state): State<AppState>,
    s: Session,
    Path((id, did)): Path<(i64, i64)>,
    Form(f): Form<DiscountEditForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT d.status::text FROM customer_discounts d
         JOIN customers c ON c.id = d.customer_id
         WHERE d.id = $1 AND d.customer_id = $2 AND c.brand_id = $3",
    )
    .bind(did)
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((status,)) = row else {
        return Err(AppError::NotFound);
    };
    if status == "used" {
        return Err(AppError::Bad("Iskorišteni popust se ne može mijenjati.".into()));
    }
    match f.action.as_str() {
        "delete" => {
            sqlx::query("DELETE FROM customer_discounts WHERE id = $1")
                .bind(did)
                .execute(&state.pool)
                .await?;
        }
        _ => {
            let percent: Decimal = f
                .percent
                .trim()
                .replace(',', ".")
                .parse()
                .map_err(|_| AppError::Bad("Neispravan postotak.".into()))?;
            if percent <= Decimal::ZERO || percent > Decimal::from(100) {
                return Err(AppError::Bad("Postotak mora biti između 0 i 100.".into()));
            }
            sqlx::query("UPDATE customer_discounts SET percent = $2 WHERE id = $1")
                .bind(did)
                .bind(percent)
                .execute(&state.pool)
                .await?;
        }
    }
    Ok(Redirect::to(&format!("/customers/{id}")))
}
