use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::AppState;

pub struct ProductRow {
    pub id: i64,
    pub name: String,
    pub barcode: String,
    pub category: String,
    pub price: String,
    pub price_raw: String,
    pub vat: String,
    pub stock: String,
    pub desired: String,
    pub is_service: bool,
    pub in_office: bool,
    pub active: bool,
}

#[derive(Template)]
#[template(path = "pages/products.html")]
struct ProductsPage {
    s: Session,
    active: &'static str,
    rows: Vec<ProductRow>,
    categories: Vec<(i64, String)>,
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
    s.require(s.role.can_manage_catalog())?;
    let rows: Vec<(i64, String, Option<String>, Option<String>, Decimal, Decimal, bool, bool, Option<Decimal>, Option<Decimal>, bool)> =
        sqlx::query_as(
            "SELECT p.id, p.name, p.barcode, c.name, p.price, p.vat_rate, p.is_service, p.active,
                    op.stock, op.desired_stock, (op.product_id IS NOT NULL)
             FROM products p
             LEFT JOIN categories c ON c.id = p.category_id
             LEFT JOIN office_products op ON op.product_id = p.id AND op.office_id = $2
             WHERE p.company_id = $1 AND ($3 = '' OR p.name ILIKE '%' || $3 || '%' OR p.barcode = $3)
             ORDER BY p.name LIMIT 500",
        )
        .bind(s.company_id)
        .bind(s.office_id)
        .bind(q.q.trim())
        .fetch_all(&state.pool)
        .await?;
    let rows = rows
        .into_iter()
        .map(|(id, name, bc, cat, price, vat, svc, active, stock, desired, in_office)| ProductRow {
            id,
            name,
            barcode: bc.unwrap_or_default(),
            category: cat.unwrap_or_default(),
            price: eur(price),
            price_raw: format!("{price:.2}"),
            vat: format!("{}", vat.normalize()),
            stock: stock.map(|v| v.normalize().to_string()).unwrap_or_default(),
            desired: desired.map(|v| v.normalize().to_string()).unwrap_or_default(),
            is_service: svc,
            in_office,
            active,
        })
        .collect();

    let categories: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, name FROM categories WHERE company_id = $1 ORDER BY name")
            .bind(s.company_id)
            .fetch_all(&state.pool)
            .await?;

    super::html(ProductsPage { s, active: "products", rows, categories, q: q.q })
}

fn parse_dec(v: &str, field: &str) -> AppResult<Decimal> {
    v.trim()
        .replace(',', ".")
        .parse()
        .map_err(|_| AppError::Bad(format!("Neispravna vrijednost: {field}")))
}

#[derive(Deserialize)]
pub struct ProductForm {
    pub name: String,
    #[serde(default)]
    pub barcode: String,
    pub price: String,
    #[serde(default = "default_vat")]
    pub vat_rate: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub category_id: Option<i64>,
    #[serde(default)]
    pub is_service: bool,
    #[serde(default = "yes")]
    pub active: bool,
    /// Also add to the current office assortment with this starting stock.
    #[serde(default)]
    pub add_to_office: bool,
    #[serde(default)]
    pub stock: String,
}
fn default_vat() -> String { "25".into() }
fn yes() -> bool { true }

pub async fn create(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<ProductForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    if f.name.trim().is_empty() {
        return Err(AppError::Bad("Naziv je obavezan.".into()));
    }
    let price = parse_dec(&f.price, "cijena")?;
    let vat = parse_dec(&f.vat_rate, "PDV")?;
    let barcode = if f.barcode.trim().is_empty() { None } else { Some(f.barcode.trim()) };

    let (pid,): (i64,) = sqlx::query_as(
        "INSERT INTO products (company_id, category_id, name, barcode, price, vat_rate, is_service)
         VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id",
    )
    .bind(s.company_id)
    .bind(f.category_id)
    .bind(f.name.trim())
    .bind(barcode)
    .bind(price)
    .bind(vat)
    .bind(f.is_service)
    .fetch_one(&state.pool)
    .await?;

    if f.add_to_office || f.is_service {
        let stock = parse_dec(if f.stock.trim().is_empty() { "0" } else { &f.stock }, "zaliha")?;
        sqlx::query(
            "INSERT INTO office_products (office_id, product_id, stock) VALUES ($1,$2,$3)
             ON CONFLICT DO NOTHING",
        )
        .bind(s.office_id)
        .bind(pid)
        .bind(stock)
        .execute(&state.pool)
        .await?;
    }
    Ok(Redirect::to("/products"))
}

#[derive(Deserialize)]
pub struct UpdateForm {
    pub name: String,
    #[serde(default)]
    pub barcode: String,
    pub price: String,
    pub vat_rate: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub category_id: Option<i64>,
    #[serde(default)]
    pub active: bool,
}

pub async fn update(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<UpdateForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    let price = parse_dec(&f.price, "cijena")?;
    let vat = parse_dec(&f.vat_rate, "PDV")?;
    let barcode = if f.barcode.trim().is_empty() { None } else { Some(f.barcode.trim()) };
    sqlx::query(
        "UPDATE products SET name=$3, barcode=$4, price=$5, vat_rate=$6, category_id=$7, active=$8
         WHERE id = $1 AND company_id = $2",
    )
    .bind(id)
    .bind(s.company_id)
    .bind(f.name.trim())
    .bind(barcode)
    .bind(price)
    .bind(vat)
    .bind(f.category_id)
    .bind(f.active)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to("/products"))
}

#[derive(Deserialize)]
pub struct StockForm {
    pub stock: String,
    #[serde(default)]
    pub desired: String,
}

/// Set the current office's stock/desired stock for a product (adds it to the
/// office assortment if missing).
pub async fn set_stock(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<StockForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    let stock = parse_dec(&f.stock, "zaliha")?;
    let desired = parse_dec(if f.desired.trim().is_empty() { "0" } else { &f.desired }, "željena zaliha")?;
    // Guard against cross-company product ids.
    let owned: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM products WHERE id = $1 AND company_id = $2")
            .bind(id)
            .bind(s.company_id)
            .fetch_optional(&state.pool)
            .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }
    sqlx::query(
        "INSERT INTO office_products (office_id, product_id, stock, desired_stock)
         VALUES ($1,$2,$3,$4)
         ON CONFLICT (office_id, product_id)
         DO UPDATE SET stock = $3, desired_stock = $4, active = true",
    )
    .bind(s.office_id)
    .bind(id)
    .bind(stock)
    .bind(desired)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to("/products"))
}

#[derive(Deserialize)]
pub struct CategoryForm {
    pub name: String,
}

pub async fn create_category(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<CategoryForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    if f.name.trim().is_empty() {
        return Err(AppError::Bad("Naziv kategorije je obavezan.".into()));
    }
    sqlx::query("INSERT INTO categories (company_id, name) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(s.company_id)
        .bind(f.name.trim())
        .execute(&state.pool)
        .await?;
    Ok(Redirect::to("/products"))
}
