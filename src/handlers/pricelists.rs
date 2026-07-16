use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::{eur, round2};
use crate::error::{AppError, AppResult};
use crate::AppState;

async fn owned_list(state: &AppState, s: &Session, id: i64) -> AppResult<String> {
    let row: Option<(String,)> =
        sqlx::query_as("SELECT name FROM price_lists WHERE id = $1 AND brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    row.map(|(n,)| n).ok_or(AppError::NotFound)
}

// ---------- overview ----------

pub struct ListRow {
    pub id: i64,
    pub name: String,
    pub items: i64,
    pub offices: String, // comma-joined office names using this list
}

#[derive(Template)]
#[template(path = "pages/pricelists.html")]
struct PricelistsPage {
    s: Session,
    active: &'static str,
    lists: Vec<ListRow>,
    offices: Vec<(i64, String, Option<i64>)>, // id, name, assigned list
}

pub async fn list(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let lists: Vec<(i64, String, i64, Option<String>)> = sqlx::query_as(
        "SELECT pl.id, pl.name, COUNT(pli.product_id),
                (SELECT string_agg(o.name, ', ' ORDER BY o.name) FROM offices o WHERE o.price_list_id = pl.id)
         FROM price_lists pl LEFT JOIN price_list_items pli ON pli.price_list_id = pl.id
         WHERE pl.brand_id = $1 GROUP BY pl.id ORDER BY pl.name",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    let offices: Vec<(i64, String, Option<i64>)> = sqlx::query_as(
        "SELECT o.id, o.name, o.price_list_id FROM offices o JOIN companies c ON c.id = o.company_id WHERE c.brand_id = $1 AND o.active ORDER BY o.name",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    super::html(PricelistsPage {
        s,
        active: "pricelists",
        lists: lists
            .into_iter()
            .map(|(id, name, items, offices)| ListRow {
                id,
                name,
                items,
                offices: offices.unwrap_or_default(),
            })
            .collect(),
        offices,
    })
}

#[derive(Deserialize)]
pub struct CreateForm {
    pub name: String,
    /// "" = empty list, "base" = fill from base prices, "<id>" = copy another list.
    #[serde(default)]
    pub source: String,
}

pub async fn create(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<CreateForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    if f.name.trim().is_empty() {
        return Err(AppError::Bad("Naziv je obavezan.".into()));
    }
    let mut tx = state.pool.begin().await?;
    let (id,): (i64,) =
        sqlx::query_as("INSERT INTO price_lists (brand_id, name) VALUES ($1,$2) RETURNING id")
            .bind(s.brand_id)
            .bind(f.name.trim())
            .fetch_one(&mut *tx)
            .await?;
    match f.source.as_str() {
        "" => {}
        "base" => {
            sqlx::query(
                "INSERT INTO price_list_items (price_list_id, product_id, price)
                 SELECT $1, id, price FROM products WHERE brand_id = $2 AND active",
            )
            .bind(id)
            .bind(s.brand_id)
            .execute(&mut *tx)
            .await?;
        }
        src => {
            let src: i64 = src.parse().map_err(|_| AppError::Bad("Neispravan izvor.".into()))?;
            sqlx::query(
                "INSERT INTO price_list_items (price_list_id, product_id, price)
                 SELECT $1, pli.product_id, pli.price FROM price_list_items pli
                 JOIN price_lists pl ON pl.id = pli.price_list_id
                 WHERE pli.price_list_id = $2 AND pl.brand_id = $3",
            )
            .bind(id)
            .bind(src)
            .bind(s.brand_id)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/pricelists/{id}")))
}

/// Assign an office to a pricelist (or back to base prices with empty value).
#[derive(Deserialize)]
pub struct AssignForm {
    pub office_id: i64,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub price_list_id: Option<i64>,
}

pub async fn assign(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<AssignForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    if let Some(pl) = f.price_list_id {
        owned_list(&state, &s, pl).await?;
    }
    let updated = sqlx::query("UPDATE offices o SET price_list_id = $3 FROM companies c WHERE o.id = $1 AND c.id = o.company_id AND c.brand_id = $2")
        .bind(f.office_id)
        .bind(s.brand_id)
        .bind(f.price_list_id)
        .execute(&state.pool)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(Html("<span class=\"badge ok\">spremljeno</span>".into()))
}

// ---------- detail / workbench ----------

pub struct ItemRow {
    pub product_id: i64,
    pub name: String,
    pub base: String,
    pub list_price: String, // "" = inherits base
}

#[derive(Template)]
#[template(path = "pages/pricelist_detail.html")]
struct DetailPage {
    s: Session,
    active: &'static str,
    id: i64,
    name: String,
    offices: String,
    other_lists: Vec<(i64, String)>,
    companies: Vec<(i64, String)>,
    rows: Vec<ItemRow>,
    q: String,
    priced: i64,
    total: i64,
}

#[derive(Deserialize)]
pub struct DetailQuery {
    #[serde(default)]
    pub q: String,
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Query(dq): Query<DetailQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let name = owned_list(&state, &s, id).await?;

    let rows: Vec<(i64, String, Decimal, Option<Decimal>)> = sqlx::query_as(
        "SELECT p.id, p.name, p.price, pli.price
         FROM products p
         LEFT JOIN price_list_items pli ON pli.product_id = p.id AND pli.price_list_id = $2
         WHERE p.brand_id = $1 AND p.active
           AND ($3 = '' OR p.name ILIKE '%' || $3 || '%' OR p.barcode = $3)
         ORDER BY p.name",
    )
    .bind(s.brand_id)
    .bind(id)
    .bind(dq.q.trim())
    .fetch_all(&state.pool)
    .await?;

    let (priced, total): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM price_list_items WHERE price_list_id = $1),
                (SELECT COUNT(*) FROM products WHERE brand_id = $2 AND active)",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_one(&state.pool)
    .await?;

    let (offices,): (Option<String>,) = sqlx::query_as(
        "SELECT string_agg(name, ', ' ORDER BY name) FROM offices WHERE price_list_id = $1",
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await?;

    let other_lists: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, name FROM price_lists WHERE brand_id = $1 AND id <> $2 ORDER BY name",
    )
    .bind(s.brand_id)
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    let companies: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, name FROM companies WHERE brand_id = $1 ORDER BY name")
            .bind(s.brand_id)
            .fetch_all(&state.pool)
            .await?;

    super::html(DetailPage {
        s,
        active: "pricelists",
        id,
        name,
        offices: offices.unwrap_or_default(),
        other_lists,
        companies,
        rows: rows
            .into_iter()
            .map(|(pid, pname, base, lp)| ItemRow {
                product_id: pid,
                name: pname,
                base: eur(base),
                list_price: lp.map(|v| format!("{v:.2}")).unwrap_or_default(),
            })
            .collect(),
        q: dq.q,
        priced,
        total,
    })
}

#[derive(Deserialize)]
pub struct ItemForm {
    pub product_id: i64,
    #[serde(default)]
    pub price: String,
}

/// Inline edit: set (or clear, when emptied) one product's price on the list.
pub async fn set_item(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<ItemForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    owned_list(&state, &s, id).await?;
    let raw = f.price.trim().replace(',', ".");
    if raw.is_empty() {
        sqlx::query("DELETE FROM price_list_items WHERE price_list_id = $1 AND product_id = $2")
            .bind(id)
            .bind(f.product_id)
            .execute(&state.pool)
            .await?;
        return Ok(Html("<span class=\"badge info\">osnovna</span>".into()));
    }
    let price: Decimal = raw.parse().map_err(|_| AppError::Bad("Neispravna cijena.".into()))?;
    if price < Decimal::ZERO {
        return Err(AppError::Bad("Cijena ne može biti negativna.".into()));
    }
    sqlx::query(
        "INSERT INTO price_list_items (price_list_id, product_id, price) VALUES ($1,$2,$3)
         ON CONFLICT (price_list_id, product_id) DO UPDATE SET price = $3",
    )
    .bind(id)
    .bind(f.product_id)
    .bind(round2(price))
    .execute(&state.pool)
    .await?;
    Ok(Html(format!("<span class=\"badge ok\">{} €</span>", eur(round2(price)))))
}

#[derive(Deserialize)]
pub struct RenameForm {
    pub name: String,
}

pub async fn rename(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<RenameForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    owned_list(&state, &s, id).await?;
    if f.name.trim().is_empty() {
        return Err(AppError::Bad("Naziv je obavezan.".into()));
    }
    sqlx::query("UPDATE price_lists SET name = $2 WHERE id = $1")
        .bind(id)
        .bind(f.name.trim())
        .execute(&state.pool)
        .await?;
    Ok(Redirect::to(&format!("/pricelists/{id}")))
}

#[derive(Deserialize)]
pub struct AdjustForm {
    /// Percent change, e.g. "5" or "-10".
    pub percent: String,
}

/// Bulk-adjust every price on the list by ±N %.
pub async fn adjust(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<AdjustForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    owned_list(&state, &s, id).await?;
    let pct: Decimal = f
        .percent
        .trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| AppError::Bad("Neispravan postotak.".into()))?;
    if pct <= Decimal::from(-100) {
        return Err(AppError::Bad("Postotak mora biti veći od -100.".into()));
    }
    sqlx::query(
        "UPDATE price_list_items SET price = ROUND(price * (1 + $2::numeric / 100), 2)
         WHERE price_list_id = $1",
    )
    .bind(id)
    .bind(pct)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to(&format!("/pricelists/{id}")))
}

/// Add every product that has no price on this list yet, at its base price —
/// turns a sparse list into a complete price sheet.
pub async fn fill_from_base(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    owned_list(&state, &s, id).await?;
    sqlx::query(
        "INSERT INTO price_list_items (price_list_id, product_id, price)
         SELECT $1, p.id, p.price FROM products p
         WHERE p.brand_id = $2 AND p.active
         ON CONFLICT (price_list_id, product_id) DO NOTHING",
    )
    .bind(id)
    .bind(s.brand_id)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to(&format!("/pricelists/{id}")))
}

#[derive(Deserialize)]
pub struct CopyForm {
    pub source_id: i64,
}

/// Copy all prices from another list (overwrites overlapping items).
pub async fn copy_from(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<CopyForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    owned_list(&state, &s, id).await?;
    owned_list(&state, &s, f.source_id).await?;
    sqlx::query(
        "INSERT INTO price_list_items (price_list_id, product_id, price)
         SELECT $1, product_id, price FROM price_list_items WHERE price_list_id = $2
         ON CONFLICT (price_list_id, product_id) DO UPDATE SET price = EXCLUDED.price",
    )
    .bind(id)
    .bind(f.source_id)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to(&format!("/pricelists/{id}")))
}

/// Delete a pricelist (only when no office uses it).
pub async fn delete(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    owned_list(&state, &s, id).await?;
    let (in_use,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM offices WHERE price_list_id = $1")
            .bind(id)
            .fetch_one(&state.pool)
            .await?;
    if in_use > 0 {
        return Err(AppError::Bad(format!(
            "Cjenik koristi {in_use} poslovnica — prvo ih prebacite na drugi cjenik."
        )));
    }
    sqlx::query("DELETE FROM price_lists WHERE id = $1").bind(id).execute(&state.pool).await?;
    Ok(Redirect::to("/pricelists"))
}

// ---------- printable price sheet (per legal entity) ----------

#[derive(Template)]
#[template(path = "pages/pricelist_print.html")]
struct PrintPage {
    list_name: String,
    company: String,
    company_addr: String,
    company_oib: String,
    today: String,
    rows: Vec<(String, String)>, // product, price
}

#[derive(Deserialize)]
pub struct PrintQuery {
    pub company_id: i64,
}

/// One pricelist, many legal entities: the printout is stamped with the
/// chosen company's legal data (name, address, OIB).
pub async fn print(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Query(pq): Query<PrintQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let list_name = owned_list(&state, &s, id).await?;
    let company: Option<(String, String, String)> = sqlx::query_as(
        "SELECT name, address || ', ' || city, oib FROM companies
         WHERE id = $1 AND brand_id = $2",
    )
    .bind(pq.company_id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((cname, caddr, coib)) = company else { return Err(AppError::NotFound) };

    let rows: Vec<(String, Decimal)> = sqlx::query_as(
        "SELECT p.name, COALESCE(pli.price, p.price)
         FROM products p
         LEFT JOIN price_list_items pli ON pli.product_id = p.id AND pli.price_list_id = $2
         WHERE p.brand_id = $1 AND p.active
         ORDER BY p.name",
    )
    .bind(s.brand_id)
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    super::html(PrintPage {
        list_name,
        company: cname,
        company_addr: caddr,
        company_oib: coib.trim().to_string(),
        today: chrono::Utc::now()
            .with_timezone(&chrono_tz::Europe::Zagreb)
            .format("%d.%m.%Y")
            .to_string(),
        rows: rows.into_iter().map(|(n, p)| (n, eur(p))).collect(),
    })
}
