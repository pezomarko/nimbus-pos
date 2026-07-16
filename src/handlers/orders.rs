use askama::Template;
use axum::extract::{Path, State};
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::error::{AppError, AppResult};
use crate::AppState;

fn status_hr(s: &str) -> &'static str {
    match s {
        "draft" => "u pripremi",
        "ordered" => "naručeno",
        "approved" => "odobreno",
        "delivered" => "isporučeno",
        "cancelled" => "otkazano",
        _ => "?",
    }
}

#[derive(Template)]
#[template(path = "pages/orders.html")]
struct OrdersPage {
    s: Session,
    active: &'static str,
    rows: Vec<(i64, String, String, String, i64, String)>, // id, office, status, status_hr, items, created
    low_stock: Vec<(i64, String, String, String)>,          // product id, name, stock, desired
}

pub async fn list(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    let rows: Vec<(i64, String, String, i64, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT o.id, ofc.name, o.status::text, COUNT(oi.product_id), o.created_at
         FROM orders o
         JOIN offices ofc ON ofc.id = o.office_id
         LEFT JOIN order_items oi ON oi.order_id = o.id
         JOIN companies cx ON cx.id = o.company_id
         WHERE cx.brand_id = $1
         GROUP BY o.id, ofc.name ORDER BY o.id DESC LIMIT 100",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    // Reorder suggestions: below desired stock in this office.
    let low_stock: Vec<(i64, String, Decimal, Decimal)> = sqlx::query_as(
        "SELECT p.id, p.name, op.stock, op.desired_stock
         FROM office_products op JOIN products p ON p.id = op.product_id
         WHERE op.office_id = $1 AND op.active AND p.active AND NOT p.is_service
           AND op.desired_stock > 0 AND op.stock < op.desired_stock
         ORDER BY (op.desired_stock - op.stock) DESC LIMIT 50",
    )
    .bind(s.office_id)
    .fetch_all(&state.pool)
    .await?;

    super::html(OrdersPage {
        s,
        active: "orders",
        rows: rows
            .into_iter()
            .map(|(id, office, st, n, at)| {
                let hr = status_hr(&st);
                (id, office, st, hr.to_string(), n, at.with_timezone(&Zagreb).format("%d.%m.%Y").to_string())
            })
            .collect(),
        low_stock: low_stock
            .into_iter()
            .map(|(id, name, stock, desired)| {
                (id, name, stock.normalize().to_string(), desired.normalize().to_string())
            })
            .collect(),
    })
}

#[derive(Deserialize)]
pub struct CreateForm {
    /// "auto" fills the order with everything below desired stock.
    #[serde(default)]
    pub auto_fill: bool,
    #[serde(default)]
    pub note: String,
}

pub async fn create(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<CreateForm>,
) -> AppResult<impl IntoResponse> {
    let mut tx = state.pool.begin().await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO orders (company_id, office_id, created_by, note, status)
         VALUES ($1, $2, $3, $4, 'draft') RETURNING id",
    )
    .bind(s.company_id)
    .bind(s.office_id)
    .bind(s.sub)
    .bind(f.note.trim())
    .fetch_one(&mut *tx)
    .await?;
    if f.auto_fill {
        sqlx::query(
            "INSERT INTO order_items (order_id, product_id, quantity)
             SELECT $1, op.product_id, op.desired_stock - op.stock
             FROM office_products op JOIN products p ON p.id = op.product_id
             WHERE op.office_id = $2 AND op.active AND p.active AND NOT p.is_service
               AND op.desired_stock > 0 AND op.stock < op.desired_stock",
        )
        .bind(id)
        .bind(s.office_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/orders/{id}")))
}

#[derive(Template)]
#[template(path = "pages/order_detail.html")]
struct DetailPage {
    s: Session,
    active: &'static str,
    id: i64,
    office: String,
    status: String,
    status_label: String,
    note: String,
    created: String,
    items: Vec<(i64, String, String, String)>, // product id, name, qty, received
    products: Vec<(i64, String)>,              // for the add-item select
    can_approve: bool,
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let head: Option<(String, String, String, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT ofc.name, o.status::text, o.note, o.created_at
         FROM orders o JOIN offices ofc ON ofc.id = o.office_id
         JOIN companies cx ON cx.id = o.company_id
         WHERE o.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((office, status, note, created)) = head else { return Err(AppError::NotFound) };

    let items: Vec<(i64, String, Decimal, Option<Decimal>)> = sqlx::query_as(
        "SELECT p.id, p.name, oi.quantity, oi.received_qty
         FROM order_items oi JOIN products p ON p.id = oi.product_id
         WHERE oi.order_id = $1 ORDER BY p.name",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    let products: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, name FROM products WHERE brand_id = $1 AND active AND NOT is_service ORDER BY name",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    super::html(DetailPage {
        s: s.clone(),
        active: "orders",
        id,
        office,
        status_label: status_hr(&status).to_string(),
        status,
        note,
        created: created.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
        items: items
            .into_iter()
            .map(|(pid, name, q, r)| {
                (pid, name, q.normalize().to_string(), r.map(|v| v.normalize().to_string()).unwrap_or_default())
            })
            .collect(),
        products,
        can_approve: s.role.can_manage_catalog(),
    })
}

#[derive(Deserialize)]
pub struct StatusForm {
    pub action: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub product_id: Option<i64>,
    #[serde(default)]
    pub quantity: String,
}

/// Order lifecycle + item edits, one endpoint:
/// add_item / remove_item / order / approve / deliver / cancel.
pub async fn set_status(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<StatusForm>,
) -> AppResult<impl IntoResponse> {
    let head: Option<(String, i64)> = sqlx::query_as(
        "SELECT o.status::text, o.office_id FROM orders o JOIN companies cx ON cx.id = o.company_id WHERE o.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((status, office_id)) = head else { return Err(AppError::NotFound) };

    match f.action.as_str() {
        "add_item" if status == "draft" || status == "ordered" => {
            let pid = f.product_id.ok_or(AppError::Bad("Odaberite proizvod.".into()))?;
            let qty: Decimal = f
                .quantity
                .trim()
                .replace(',', ".")
                .parse()
                .map_err(|_| AppError::Bad("Neispravna količina.".into()))?;
            if qty <= Decimal::ZERO {
                return Err(AppError::Bad("Količina mora biti veća od nule.".into()));
            }
            sqlx::query(
                "INSERT INTO order_items (order_id, product_id, quantity) VALUES ($1,$2,$3)
                 ON CONFLICT (order_id, product_id) DO UPDATE SET quantity = order_items.quantity + $3",
            )
            .bind(id)
            .bind(pid)
            .bind(qty)
            .execute(&state.pool)
            .await?;
        }
        "remove_item" if status == "draft" || status == "ordered" => {
            sqlx::query("DELETE FROM order_items WHERE order_id = $1 AND product_id = $2")
                .bind(id)
                .bind(f.product_id)
                .execute(&state.pool)
                .await?;
        }
        "order" if status == "draft" => {
            sqlx::query("UPDATE orders SET status = 'ordered', updated_at = now() WHERE id = $1")
                .bind(id)
                .execute(&state.pool)
                .await?;
        }
        "approve" if status == "ordered" => {
            s.require(s.role.can_manage_catalog())?;
            sqlx::query("UPDATE orders SET status = 'approved', updated_at = now() WHERE id = $1")
                .bind(id)
                .execute(&state.pool)
                .await?;
        }
        "deliver" if status == "approved" => {
            // Delivery increments office stock atomically with the status flip.
            let mut tx = state.pool.begin().await?;
            sqlx::query(
                "INSERT INTO office_products (office_id, product_id, stock)
                 SELECT $2, oi.product_id, oi.quantity FROM order_items oi WHERE oi.order_id = $1
                 ON CONFLICT (office_id, product_id)
                 DO UPDATE SET stock = office_products.stock + EXCLUDED.stock, active = true",
            )
            .bind(id)
            .bind(office_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE order_items SET received_qty = quantity WHERE order_id = $1 AND received_qty IS NULL",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            sqlx::query("UPDATE orders SET status = 'delivered', updated_at = now() WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
        "cancel" if status != "delivered" => {
            sqlx::query("UPDATE orders SET status = 'cancelled', updated_at = now() WHERE id = $1")
                .bind(id)
                .execute(&state.pool)
                .await?;
        }
        _ => return Err(AppError::Bad("Radnja nije dopuštena u ovom statusu.".into())),
    }
    Ok(Redirect::to(&format!("/orders/{id}")))
}
