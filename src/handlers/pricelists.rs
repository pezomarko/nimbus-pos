use askama::Template;
use axum::extract::{Path, State};
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::AppState;

#[derive(Template)]
#[template(path = "pages/pricelists.html")]
struct PricelistsPage {
    s: Session,
    active: &'static str,
    lists: Vec<(i64, String, String, String, i64)>, // id, name, from, to, items
    offices: Vec<(i64, String, Option<i64>)>,       // office, name, assigned list
}

pub async fn list(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let lists: Vec<(i64, String, Option<chrono::NaiveDate>, Option<chrono::NaiveDate>, i64)> =
        sqlx::query_as(
            "SELECT pl.id, pl.name, pl.valid_from, pl.valid_to, COUNT(pli.product_id)
             FROM price_lists pl LEFT JOIN price_list_items pli ON pli.price_list_id = pl.id
             WHERE pl.company_id = $1 GROUP BY pl.id ORDER BY pl.id DESC",
        )
        .bind(s.company_id)
        .fetch_all(&state.pool)
        .await?;
    let offices: Vec<(i64, String, Option<i64>)> = sqlx::query_as(
        "SELECT id, name, price_list_id FROM offices WHERE company_id = $1 AND active ORDER BY name",
    )
    .bind(s.company_id)
    .fetch_all(&state.pool)
    .await?;
    super::html(PricelistsPage {
        s,
        active: "pricelists",
        lists: lists
            .into_iter()
            .map(|(id, n, f, t, c)| {
                (
                    id,
                    n,
                    f.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_else(|| "—".into()),
                    t.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_else(|| "—".into()),
                    c,
                )
            })
            .collect(),
        offices,
    })
}

#[derive(Deserialize)]
pub struct CreateForm {
    pub name: String,
    #[serde(default)]
    pub valid_from: String,
    #[serde(default)]
    pub valid_to: String,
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
    let from = chrono::NaiveDate::parse_from_str(&f.valid_from, "%Y-%m-%d").ok();
    let to = chrono::NaiveDate::parse_from_str(&f.valid_to, "%Y-%m-%d").ok();
    sqlx::query("INSERT INTO price_lists (company_id, name, valid_from, valid_to) VALUES ($1,$2,$3,$4)")
        .bind(s.company_id)
        .bind(f.name.trim())
        .bind(from)
        .bind(to)
        .execute(&state.pool)
        .await?;
    Ok(Redirect::to("/pricelists"))
}

#[derive(Template)]
#[template(path = "pages/pricelist_detail.html")]
struct DetailPage {
    s: Session,
    active: &'static str,
    id: i64,
    name: String,
    rows: Vec<(i64, String, String, String)>, // product id, name, base price, list price
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let head: Option<(String,)> =
        sqlx::query_as("SELECT name FROM price_lists WHERE id = $1 AND company_id = $2")
            .bind(id)
            .bind(s.company_id)
            .fetch_optional(&state.pool)
            .await?;
    let Some((name,)) = head else { return Err(AppError::NotFound) };

    let rows: Vec<(i64, String, Decimal, Option<Decimal>)> = sqlx::query_as(
        "SELECT p.id, p.name, p.price, pli.price
         FROM products p
         LEFT JOIN price_list_items pli ON pli.product_id = p.id AND pli.price_list_id = $2
         WHERE p.company_id = $1 AND p.active ORDER BY p.name",
    )
    .bind(s.company_id)
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    super::html(DetailPage {
        s,
        active: "pricelists",
        id,
        name,
        rows: rows
            .into_iter()
            .map(|(pid, pname, base, lp)| {
                (pid, pname, eur(base), lp.map(|v| format!("{v:.2}")).unwrap_or_default())
            })
            .collect(),
    })
}

#[derive(Deserialize)]
pub struct ItemForm {
    pub product_id: i64,
    #[serde(default)]
    pub price: String,
}

/// Set (or clear, when empty) one product's price on a pricelist.
pub async fn set_item(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<ItemForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let owned: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM price_lists WHERE id = $1 AND company_id = $2")
            .bind(id)
            .bind(s.company_id)
            .fetch_optional(&state.pool)
            .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }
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
    sqlx::query(
        "INSERT INTO price_list_items (price_list_id, product_id, price) VALUES ($1,$2,$3)
         ON CONFLICT (price_list_id, product_id) DO UPDATE SET price = $3",
    )
    .bind(id)
    .bind(f.product_id)
    .bind(price)
    .execute(&state.pool)
    .await?;
    Ok(Html(format!("<span class=\"badge ok\">{} €</span>", eur(price))))
}

#[derive(Deserialize)]
pub struct AssignForm {
    pub office_id: i64,
    /// Empty = detach the pricelist from the office.
    #[serde(default)]
    pub assign: bool,
}

pub async fn assign(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<AssignForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    let list_id = if f.assign { Some(id) } else { None };
    sqlx::query("UPDATE offices SET price_list_id = $3 WHERE id = $1 AND company_id = $2")
        .bind(f.office_id)
        .bind(s.company_id)
        .bind(list_id)
        .execute(&state.pool)
        .await?;
    Ok(Redirect::to("/pricelists"))
}
