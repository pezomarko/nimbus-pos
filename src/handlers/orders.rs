use askama::Template;
use axum::extract::{Path, State};
use axum::response::{Html, IntoResponse, Redirect};
// axum_extra's Form deserializes repeated fields (per-item receive inputs) into Vec.
use axum_extra::extract::Form;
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

/// One supplier of the brand, rendered in the suppliers card (htmx fragment).
pub struct SupplierRow {
    pub id: i64,
    pub name: String,
    pub oib: String,
    pub email: String,
    pub phone: String,
    pub address: String,
    pub active: bool,
}

/// The suppliers card re-renders in place after every save — no page reload.
#[derive(Template)]
#[template(path = "partials/orders_suppliers.html")]
struct SuppliersCard {
    suppliers: Vec<SupplierRow>,
}

async fn load_suppliers(state: &AppState, brand_id: i64) -> AppResult<Vec<SupplierRow>> {
    let rows: Vec<(i64, String, Option<String>, Option<String>, Option<String>, String, bool)> =
        sqlx::query_as(
            "SELECT id, name, oib, email, phone, address, active
             FROM suppliers WHERE brand_id = $1 ORDER BY active DESC, name",
        )
        .bind(brand_id)
        .fetch_all(&state.pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, oib, email, phone, address, active)| SupplierRow {
            id,
            name,
            oib: oib.unwrap_or_default(),
            email: email.unwrap_or_default(),
            phone: phone.unwrap_or_default(),
            address,
            active,
        })
        .collect())
}

#[derive(Template)]
#[template(path = "pages/orders.html")]
struct OrdersPage {
    s: Session,
    active: &'static str,
    rows: Vec<(i64, String, String, String, i64, String, String)>, // id, office, status, status_hr, items, created, source label
    low_stock: Vec<(i64, String, String, String)>,          // product id, name, stock, desired
    suppliers: Vec<SupplierRow>,
    /// Internal sources for restocking: (office id, label, is_warehouse).
    sources: Vec<(i64, String, bool)>,
    /// Active status filter ("" = all).
    st: String,
    /// Office filter: 0 = all offices of the brand.
    office: i64,
    offices: Vec<(i64, String)>,
    count: i64,
    page: i64,
    pages: i64,
    qs: String,
}

#[derive(Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub st: String,
    /// "" = this office (default), "all" = every office, or an office id.
    #[serde(default)]
    pub office: String,
    #[serde(default)]
    pub page: i64,
}

pub async fn list(
    State(state): State<AppState>,
    s: Session,
    axum::extract::Query(q): axum::extract::Query<ListQuery>,
) -> AppResult<Html<String>> {
    let st = match q.st.as_str() {
        "draft" | "ordered" | "approved" | "delivered" | "cancelled" => q.st.as_str(),
        _ => "",
    };
    let office: i64 = match q.office.as_str() {
        "all" => 0,
        "" => s.office_id,
        v => v.parse().unwrap_or(s.office_id),
    };
    const PAGE: i64 = 30;
    let page = q.page.max(1);
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM orders o JOIN companies cx ON cx.id = o.company_id
         WHERE cx.brand_id = $1 AND ($2 = '' OR o.status::text = $2) AND ($3::bigint = 0 OR o.office_id = $3::bigint)",
    )
    .bind(s.brand_id).bind(st).bind(office)
    .fetch_one(&state.pool)
    .await?;
    let pages = ((count + PAGE - 1) / PAGE).max(1);
    let page = page.min(pages);
    let rows: Vec<(i64, String, String, i64, chrono::DateTime<chrono::Utc>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT o.id, ofc.name, o.status::text, COUNT(oi.product_id), o.created_at, sup.name, src.name
         FROM orders o
         JOIN offices ofc ON ofc.id = o.office_id
         LEFT JOIN order_items oi ON oi.order_id = o.id
         LEFT JOIN suppliers sup ON sup.id = o.supplier_id
         LEFT JOIN offices src ON src.id = o.source_office_id
         JOIN companies cx ON cx.id = o.company_id
         WHERE cx.brand_id = $1 AND ($2 = '' OR o.status::text = $2) AND ($3::bigint = 0 OR o.office_id = $3::bigint)
         GROUP BY o.id, ofc.name, sup.name, src.name ORDER BY o.id DESC LIMIT $4 OFFSET $5",
    )
    .bind(s.brand_id)
    .bind(st)
    .bind(office)
    .bind(PAGE)
    .bind((page - 1) * PAGE)
    .fetch_all(&state.pool)
    .await?;
    let offices: Vec<(i64, String)> = sqlx::query_as(
        "SELECT o.id, o.name FROM offices o JOIN companies c ON c.id = o.company_id WHERE c.brand_id = $1 AND o.active ORDER BY o.name",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    // Internal sources: every other active office of the brand, warehouses first.
    let sources: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT o.id, o.name || ' (' || c.name || ')', o.is_warehouse
         FROM offices o JOIN companies c ON c.id = o.company_id
         WHERE c.brand_id = $1 AND o.active AND o.id <> $2
         ORDER BY o.is_warehouse DESC, o.name",
    )
    .bind(s.brand_id)
    .bind(s.office_id)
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

    let suppliers = load_suppliers(&state, s.brand_id).await?;

    super::html(OrdersPage {
        s,
        active: "orders",
        rows: rows
            .into_iter()
            .map(|(id, office, status, n, at, sup, src)| {
                let hr = status_hr(&status);
                let source = src.map(|v| format!("🏬 {v}")).or(sup).unwrap_or_default();
                (id, office, status, hr.to_string(), n, at.with_timezone(&Zagreb).format("%d.%m.%Y").to_string(), source)
            })
            .collect(),
        low_stock: low_stock
            .into_iter()
            .map(|(id, name, stock, desired)| {
                (id, name, stock.normalize().to_string(), desired.normalize().to_string())
            })
            .collect(),
        suppliers,
        sources,
        st: st.into(),
        office,
        offices,
        count,
        page,
        pages,
        qs: format!("st={}&office={}", st, if office == 0 { "all".to_string() } else { office.to_string() }),
    })
}

#[derive(Deserialize)]
pub struct CreateForm {
    /// "auto" fills the order with everything below desired stock.
    #[serde(default)]
    pub auto_fill: bool,
    #[serde(default)]
    pub note: String,
    /// One chooser for both worlds: "o:<office id>" = internal source,
    /// "s:<supplier id>" = external supplier, "" = neither yet.
    #[serde(default)]
    pub source: String,
}

pub async fn create(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<CreateForm>,
) -> AppResult<impl IntoResponse> {
    let bad = || AppError::Bad("Neispravan izvor narudžbe.".into());
    let (supplier_id, source_office_id) = match f.source.trim().split_once(':') {
        Some(("o", id)) => (None, Some(id.parse::<i64>().map_err(|_| bad())?)),
        Some(("s", id)) => (Some(id.parse::<i64>().map_err(|_| bad())?), None),
        None if f.source.trim().is_empty() => (None, None),
        _ => return Err(bad()),
    };
    if let Some(sup) = supplier_id {
        let ok: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM suppliers WHERE id = $1 AND brand_id = $2 AND active")
                .bind(sup)
                .bind(s.brand_id)
                .fetch_optional(&state.pool)
                .await?;
        if ok.is_none() {
            return Err(AppError::NotFound);
        }
    }
    if let Some(src) = source_office_id {
        if src == s.office_id {
            return Err(AppError::Bad("Izvor ne može biti ista poslovnica.".into()));
        }
        let ok: Option<(i64,)> = sqlx::query_as(
            "SELECT o.id FROM offices o JOIN companies c ON c.id = o.company_id
             WHERE o.id = $1 AND c.brand_id = $2 AND o.active",
        )
        .bind(src)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
        if ok.is_none() {
            return Err(AppError::NotFound);
        }
    }
    let mut tx = state.pool.begin().await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO orders (company_id, office_id, created_by, note, status, supplier_id, source_office_id)
         VALUES ($1, $2, $3, $4, 'draft', $5, $6) RETURNING id",
    )
    .bind(s.company_id)
    .bind(s.office_id)
    .bind(s.sub)
    .bind(f.note.trim())
    .bind(supplier_id)
    .bind(source_office_id)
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
    supplier: String,
    source: String,
    is_internal: bool,
    status: String,
    status_label: String,
    note: String,
    created: String,
    invoice: Option<(i64, String)>, // B2B invoice issued with the delivery
    items: Vec<(i64, String, String, String)>, // product id, name, qty, received
    products: Vec<(i64, String)>,              // for the add-item select
    can_approve: bool,
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let head: Option<(String, String, String, chrono::DateTime<chrono::Utc>, Option<String>, Option<String>, Option<i64>)> = sqlx::query_as(
        "SELECT ofc.name, o.status::text, o.note, o.created_at, sup.name, src.name, o.invoice_id
         FROM orders o JOIN offices ofc ON ofc.id = o.office_id
         LEFT JOIN suppliers sup ON sup.id = o.supplier_id
         LEFT JOIN offices src ON src.id = o.source_office_id
         JOIN companies cx ON cx.id = o.company_id
         WHERE o.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((office, status, note, created, supplier, source, invoice_id)) = head else {
        return Err(AppError::NotFound);
    };
    let invoice = match invoice_id {
        Some(iid) => sqlx::query_as::<_, (String,)>("SELECT display_number FROM invoices WHERE id = $1")
            .bind(iid)
            .fetch_optional(&state.pool)
            .await?
            .map(|(n,)| (iid, n)),
        None => None,
    };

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
        supplier: supplier.unwrap_or_default(),
        is_internal: source.is_some(),
        source: source.unwrap_or_default(),
        status_label: status_hr(&status).to_string(),
        status,
        note,
        created: created.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
        invoice,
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
    /// Goods receipt: parallel arrays of product id + actually received qty
    /// (defaults to the ordered qty when absent).
    #[serde(default)]
    pub rp: Vec<i64>,
    #[serde(default)]
    pub rq: Vec<String>,
    /// Net unit costs (nabavne cijene) parallel to `rp` — external orders only.
    #[serde(default)]
    pub rc: Vec<String>,
}

/// Order lifecycle + item edits, one endpoint:
/// add_item / remove_item / order / approve / deliver / cancel.
pub async fn set_status(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<StatusForm>,
) -> AppResult<impl IntoResponse> {
    let head: Option<(String, i64, i64, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT o.status::text, o.office_id, o.company_id, o.supplier_id, o.source_office_id
         FROM orders o JOIN companies cx ON cx.id = o.company_id WHERE o.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((status, office_id, company_id, supplier_id, source_office_id)) = head else {
        return Err(AppError::NotFound);
    };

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
            deliver(&state, &s, id, office_id, company_id, supplier_id, source_office_id, &f).await?;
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

// ---------- goods receipt / internal transfer ----------

struct DeliverLine {
    product_id: i64,
    name: String,
    unit: String,
    vat_rate: Decimal,
    qty: Decimal,
    unit_cost: Option<Decimal>,   // net (external receipt / transfer net)
    dest_retail: Option<Decimal>, // gross MPC at the destination (knjiga popisa)
}

/// Deliver an approved order.
///  * External supplier → destination stock +, ledger 'delivery', **Primka**
///    with net costs; the latest cost updates products.purchase_price.
///  * Internal source, same company → source −/destination +, **Međuskladišnica**.
///  * Internal source, different company → same movements + **Otpremnica** and
///    an automatic **B2B invoice** (is_b2b, eRačun-fiscalized) per D-001.
#[allow(clippy::too_many_arguments)]
async fn deliver(
    state: &AppState,
    s: &Session,
    order_id: i64,
    office_id: i64,
    _company_id: i64,
    supplier_id: Option<i64>,
    source_office_id: Option<i64>,
    f: &StatusForm,
) -> AppResult<()> {
    // Per-line received qty (short deliveries allowed) + optional net cost.
    let mut received = std::collections::HashMap::new();
    for (i, (pid, raw)) in f.rp.iter().zip(f.rq.iter()).enumerate() {
        let qty: Decimal = raw
            .trim()
            .replace(',', ".")
            .parse()
            .map_err(|_| AppError::Bad(format!("Neispravna primljena količina: {raw}")))?;
        if qty < Decimal::ZERO {
            return Err(AppError::Bad("Primljena količina ne može biti negativna.".into()));
        }
        let cost = f
            .rc
            .get(i)
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .map(|c| {
                c.replace(',', ".")
                    .parse::<Decimal>()
                    .map_err(|_| AppError::Bad(format!("Neispravna nabavna cijena: {c}")))
            })
            .transpose()?;
        received.insert(*pid, (qty, cost));
    }

    let mut tx = state.pool.begin().await?;
    let items: Vec<(i64, Decimal, String, String, Decimal)> = sqlx::query_as(
        "SELECT oi.product_id, oi.quantity, p.name, p.unit, p.vat_rate
         FROM order_items oi JOIN products p ON p.id = oi.product_id
         WHERE oi.order_id = $1 ORDER BY p.name",
    )
    .bind(order_id)
    .fetch_all(&mut *tx)
    .await?;

    // Destination company + retail prices (for the knjiga popisa value).
    let (dest_company_id,): (i64,) =
        sqlx::query_as("SELECT company_id FROM offices WHERE id = $1")
            .bind(office_id)
            .fetch_one(&mut *tx)
            .await?;

    let mut lines: Vec<DeliverLine> = vec![];
    for (pid, ordered, name, unit, vat) in items {
        let (qty, cost) = received.get(&pid).copied().unwrap_or((ordered, None));
        sqlx::query(
            "UPDATE order_items SET received_qty = $3, unit_cost = $4
             WHERE order_id = $1 AND product_id = $2",
        )
        .bind(order_id)
        .bind(pid)
        .bind(qty)
        .bind(cost)
        .execute(&mut *tx)
        .await?;
        if qty.is_zero() {
            continue;
        }
        let dest_retail: Option<(Decimal,)> = sqlx::query_as(
            "SELECT COALESCE(pli.price, p.price) FROM products p
             JOIN offices o ON o.id = $1
             LEFT JOIN price_list_items pli ON pli.price_list_id = o.price_list_id AND pli.product_id = p.id
             WHERE p.id = $2",
        )
        .bind(office_id)
        .bind(pid)
        .fetch_optional(&mut *tx)
        .await?;
        lines.push(DeliverLine {
            product_id: pid,
            name,
            unit,
            vat_rate: vat,
            qty,
            unit_cost: cost,
            dest_retail: dest_retail.map(|(p,)| p),
        });
    }
    if lines.is_empty() {
        return Err(AppError::Bad("Ništa nije primljeno — sve količine su 0.".into()));
    }

    let mut b2b_invoice: Option<i64> = None;

    if let Some(src) = source_office_id {
        // --- internal transfer: source stock down, destination up -----------
        let (src_company_id,): (i64,) =
            sqlx::query_as("SELECT company_id FROM offices WHERE id = $1")
                .bind(src)
                .fetch_one(&mut *tx)
                .await?;
        // Transfer price = source office's effective price (assign the
        // warehouse a wholesale pricelist to control it).
        for l in &mut lines {
            let transfer: Option<(Decimal,)> = sqlx::query_as(
                "SELECT COALESCE(pli.price, p.price) FROM products p
                 JOIN offices o ON o.id = $1
                 LEFT JOIN price_list_items pli ON pli.price_list_id = o.price_list_id AND pli.product_id = p.id
                 WHERE p.id = $2",
            )
            .bind(src)
            .bind(l.product_id)
            .fetch_optional(&mut *tx)
            .await?;
            // Net transfer price becomes the destination's cost.
            if let Some((gross,)) = transfer {
                let (net, _) = crate::domain::vat_split(gross, l.vat_rate);
                l.unit_cost = Some(net);
            }
        }
        for l in &lines {
            let src_stock: Option<(Decimal,)> = sqlx::query_as(
                "SELECT stock FROM office_products WHERE office_id = $1 AND product_id = $2 FOR UPDATE",
            )
            .bind(src)
            .bind(l.product_id)
            .fetch_optional(&mut *tx)
            .await?;
            let have = src_stock.map(|(v,)| v).unwrap_or_default();
            if have < l.qty {
                return Err(AppError::Bad(format!(
                    "Nedovoljna zaliha u izvoru za „{}“: ima {}, traženo {}.",
                    l.name,
                    have.normalize(),
                    l.qty.normalize()
                )));
            }
            let (src_after,): (Decimal,) = sqlx::query_as(
                "UPDATE office_products SET stock = stock - $3
                 WHERE office_id = $1 AND product_id = $2 RETURNING stock",
            )
            .bind(src)
            .bind(l.product_id)
            .bind(l.qty)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, order_id)
                 VALUES ($1, $2, $3, 'transfer_out', $4, $5, $6)",
            )
            .bind(src)
            .bind(l.product_id)
            .bind(s.sub)
            .bind(-l.qty)
            .bind(src_after)
            .bind(order_id)
            .execute(&mut *tx)
            .await?;
            let (after,): (Decimal,) = sqlx::query_as(
                "INSERT INTO office_products (office_id, product_id, stock) VALUES ($1, $2, $3)
                 ON CONFLICT (office_id, product_id)
                 DO UPDATE SET stock = office_products.stock + EXCLUDED.stock, active = true
                 RETURNING stock",
            )
            .bind(office_id)
            .bind(l.product_id)
            .bind(l.qty)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, order_id)
                 VALUES ($1, $2, $3, 'transfer_in', $4, $5, $6)",
            )
            .bind(office_id)
            .bind(l.product_id)
            .bind(s.sub)
            .bind(l.qty)
            .bind(after)
            .bind(order_id)
            .execute(&mut *tx)
            .await?;
        }

        let doc_items: Vec<super::docs::DocItemInput> = lines
            .iter()
            .map(|l| super::docs::DocItemInput {
                product_id: Some(l.product_id),
                name: l.name.clone(),
                unit: l.unit.clone(),
                quantity: l.qty,
                unit_cost: l.unit_cost,
                unit_price: l.dest_retail,
                vat_rate: Some(l.vat_rate),
                expected_qty: None,
            })
            .collect();

        if src_company_id == dest_company_id {
            let (_, _) = super::docs::create_doc(
                &mut tx,
                super::docs::NewDoc {
                    kind: "medjuskladisnica",
                    company_id: src_company_id,
                    from_office_id: Some(src),
                    to_office_id: Some(office_id),
                    supplier_id: None,
                    order_id: Some(order_id),
                    invoice_id: None,
                    note: "",
                    created_by: s.sub,
                },
                &doc_items,
            )
            .await?;
        } else {
            // Cross-company (D-001 model A): B2B invoice from the source
            // company + otpremnica referencing it. eRačun goes out after
            // commit (fiscalization 2.0 path — no CIS for B2B).
            let invoice_id =
                create_b2b_invoice(&mut tx, s, src, src_company_id, dest_company_id, &lines).await?;
            b2b_invoice = Some(invoice_id);
            sqlx::query("UPDATE orders SET invoice_id = $2 WHERE id = $1")
                .bind(order_id)
                .bind(invoice_id)
                .execute(&mut *tx)
                .await?;
            let (_, _) = super::docs::create_doc(
                &mut tx,
                super::docs::NewDoc {
                    kind: "otpremnica",
                    company_id: src_company_id,
                    from_office_id: Some(src),
                    to_office_id: Some(office_id),
                    supplier_id: None,
                    order_id: Some(order_id),
                    invoice_id: Some(invoice_id),
                    note: "",
                    created_by: s.sub,
                },
                &doc_items,
            )
            .await?;
        }
    } else {
        // --- external supplier: destination stock up + Primka ---------------
        for l in &lines {
            let (after,): (Decimal,) = sqlx::query_as(
                "INSERT INTO office_products (office_id, product_id, stock) VALUES ($1, $2, $3)
                 ON CONFLICT (office_id, product_id)
                 DO UPDATE SET stock = office_products.stock + EXCLUDED.stock, active = true
                 RETURNING stock",
            )
            .bind(office_id)
            .bind(l.product_id)
            .bind(l.qty)
            .fetch_one(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, order_id)
                 VALUES ($1, $2, $3, 'delivery', $4, $5, $6)",
            )
            .bind(office_id)
            .bind(l.product_id)
            .bind(s.sub)
            .bind(l.qty)
            .bind(after)
            .bind(order_id)
            .execute(&mut *tx)
            .await?;
            // The latest purchase cost becomes the product's reference cost.
            if let Some(cost) = l.unit_cost {
                sqlx::query("UPDATE products SET purchase_price = $2 WHERE id = $1")
                    .bind(l.product_id)
                    .bind(cost)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        let doc_items: Vec<super::docs::DocItemInput> = lines
            .iter()
            .map(|l| super::docs::DocItemInput {
                product_id: Some(l.product_id),
                name: l.name.clone(),
                unit: l.unit.clone(),
                quantity: l.qty,
                unit_cost: l.unit_cost,
                unit_price: l.dest_retail,
                vat_rate: Some(l.vat_rate),
                expected_qty: None,
            })
            .collect();
        let (_, _) = super::docs::create_doc(
            &mut tx,
            super::docs::NewDoc {
                kind: "primka",
                company_id: dest_company_id,
                from_office_id: None,
                to_office_id: Some(office_id),
                supplier_id,
                order_id: Some(order_id),
                invoice_id: None,
                note: "",
                created_by: s.sub,
            },
            &doc_items,
        )
        .await?;
    }

    sqlx::query("UPDATE orders SET status = 'delivered', updated_at = now() WHERE id = $1")
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    // Auto-eRačun for the B2B invoice (best effort — errors land on the
    // invoice's eRačun panel, the invoice itself is committed either way).
    if let Some(iid) = b2b_invoice {
        let (auto,): (bool,) =
            sqlx::query_as("SELECT c.einvoice_auto FROM companies c JOIN invoices i ON i.company_id = c.id WHERE i.id = $1")
                .bind(iid)
                .fetch_one(&state.pool)
                .await?;
        if auto {
            if let Err(e) = super::invoices::send_einvoice_core(state, iid).await {
                tracing::warn!(invoice = iid, error = %e, "auto eRačun failed");
            }
        }
    }
    Ok(())
}

/// Issue the wholesale (B2B) invoice source company → destination company.
/// Numbered from the source office's first register; fiscalized through
/// eRačun (is_b2b ⇒ CIS is skipped).
async fn create_b2b_invoice(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    s: &Session,
    src_office: i64,
    src_company: i64,
    dest_company: i64,
    lines: &[DeliverLine],
) -> AppResult<i64> {
    let reg: Option<(i64, String, i32)> = sqlx::query_as(
        "SELECT r.id, o.premises_code, r.device_code FROM registers r
         JOIN offices o ON o.id = r.office_id
         WHERE r.office_id = $1 AND r.active ORDER BY r.device_code LIMIT 1",
    )
    .bind(src_office)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((register_id, premises, device)) = reg else {
        return Err(AppError::Bad(
            "Izvorna poslovnica/skladište nema naplatni uređaj (Postavke → Blagajne) — potreban je za numeraciju B2B računa.".into(),
        ));
    };

    // Buyer = destination legal entity, kept as a brand customer row.
    let (dc_name, dc_oib, dc_addr, dc_city, brand_id): (String, String, String, String, i64) =
        sqlx::query_as("SELECT name, oib, address, city, brand_id FROM companies WHERE id = $1")
            .bind(dest_company)
            .fetch_one(&mut **tx)
            .await?;
    let customer: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM customers WHERE brand_id = $1 AND oib = $2 AND is_company")
            .bind(brand_id)
            .bind(&dc_oib)
            .fetch_optional(&mut **tx)
            .await?;
    let customer_id = match customer {
        Some((cid,)) => cid,
        None => {
            let (cid,): (i64,) = sqlx::query_as(
                "INSERT INTO customers (brand_id, name, oib, address, is_company) VALUES ($1,$2,$3,$4,true) RETURNING id",
            )
            .bind(brand_id)
            .bind(&dc_name)
            .bind(&dc_oib)
            .bind(format!("{}, {}", dc_addr.trim(), dc_city.trim()).trim_matches([',', ' ']).to_string())
            .fetch_one(&mut **tx)
            .await?;
            cid
        }
    };

    let year: i32 = chrono::Utc::now().with_timezone(&Zagreb).format("%Y").to_string().parse().unwrap_or(2026);
    let (number,): (i32,) = sqlx::query_as(
        "INSERT INTO invoice_counters (register_id, year, last_number) VALUES ($1, $2, 1)
         ON CONFLICT (register_id, year)
         DO UPDATE SET last_number = invoice_counters.last_number + 1
         RETURNING last_number",
    )
    .bind(register_id)
    .bind(year)
    .fetch_one(&mut **tx)
    .await?;
    let display_number = format!("{number}/{premises}/{device}");

    // Gross line = net transfer cost + VAT of the *source* company's regime.
    let mut total = Decimal::ZERO;
    let mut item_rows: Vec<(i64, String, Decimal, Decimal, Decimal, Decimal)> = vec![];
    for l in lines {
        let net = l.unit_cost.unwrap_or_default();
        let gross_unit = crate::domain::round2(net * (Decimal::ONE + l.vat_rate / Decimal::from(100)));
        let line_total = crate::domain::round2(gross_unit * l.qty);
        total += line_total;
        item_rows.push((l.product_id, l.name.clone(), l.qty, gross_unit, l.vat_rate, line_total));
    }

    let (invoice_id,): (i64,) = sqlx::query_as(
        "INSERT INTO invoices (company_id, office_id, register_id, user_id, customer_id,
                               number, year, display_number, payment_method, total, discount_total, is_b2b)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'transfer',$9,0,true) RETURNING id",
    )
    .bind(src_company)
    .bind(src_office)
    .bind(register_id)
    .bind(s.sub)
    .bind(customer_id)
    .bind(number)
    .bind(year)
    .bind(&display_number)
    .bind(total)
    .fetch_one(&mut **tx)
    .await?;
    for (pid, name, qty, unit_price, vat, line_total) in &item_rows {
        sqlx::query(
            "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total)
             VALUES ($1,$2,$3,$4,$5,0,$6,$7)",
        )
        .bind(invoice_id)
        .bind(pid)
        .bind(name)
        .bind(qty)
        .bind(unit_price)
        .bind(vat)
        .bind(line_total)
        .execute(&mut **tx)
        .await?;
    }
    Ok(invoice_id)
}

// ---------- suppliers ----------

#[derive(Deserialize)]
pub struct SupplierForm {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub id: Option<i64>,
    pub name: String,
    #[serde(default)]
    pub oib: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub address: String,
    #[serde(default = "default_true")]
    pub active: bool,
}
fn default_true() -> bool { true }

/// Create or update a supplier; responds with the re-rendered suppliers card
/// so the orders page keeps its scroll position (playbook rule 1).
pub async fn save_supplier(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<SupplierForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    if f.name.trim().is_empty() {
        return Err(AppError::Bad("Naziv dobavljača je obavezan.".into()));
    }
    let none_if_empty = |v: &str| {
        let t = v.trim().to_string();
        if t.is_empty() { None } else { Some(t) }
    };
    match f.id {
        Some(id) => {
            sqlx::query(
                "UPDATE suppliers SET name=$3, oib=$4, email=$5, phone=$6, address=$7, active=$8
                 WHERE id=$1 AND brand_id=$2",
            )
            .bind(id)
            .bind(s.brand_id)
            .bind(f.name.trim())
            .bind(none_if_empty(&f.oib))
            .bind(none_if_empty(&f.email))
            .bind(none_if_empty(&f.phone))
            .bind(f.address.trim())
            .bind(f.active)
            .execute(&state.pool)
            .await?;
        }
        None => {
            sqlx::query(
                "INSERT INTO suppliers (brand_id, name, oib, email, phone, address)
                 VALUES ($1,$2,$3,$4,$5,$6)",
            )
            .bind(s.brand_id)
            .bind(f.name.trim())
            .bind(none_if_empty(&f.oib))
            .bind(none_if_empty(&f.email))
            .bind(none_if_empty(&f.phone))
            .bind(f.address.trim())
            .execute(&state.pool)
            .await?;
        }
    }
    let suppliers = load_suppliers(&state, s.brand_id).await?;
    Ok((super::toast("Dobavljač je spremljen."), super::html(SuppliersCard { suppliers })?))
}

// ---------- printable order (A4, for the supplier) ----------

#[derive(Template)]
#[template(path = "pages/order_print.html")]
struct OrderPrintPage {
    id: i64,
    company: String,
    office: String,
    supplier: String,
    created: String,
    note: String,
    status_label: String,
    items: Vec<(String, String)>, // name, qty
}

/// A4 PDF narudžbenica (for e-mailing to the supplier).
pub async fn pdf(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<axum::response::Response> {
    let head: Option<(String, String, String, chrono::DateTime<chrono::Utc>, String, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT cx.name, ofc.name, o.status::text, o.created_at, o.note, sup.name, src.name
             FROM orders o
             JOIN offices ofc ON ofc.id = o.office_id
             LEFT JOIN suppliers sup ON sup.id = o.supplier_id
             LEFT JOIN offices src ON src.id = o.source_office_id
             JOIN companies cx ON cx.id = o.company_id
             WHERE o.id = $1 AND cx.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((company, office, status, created, note, supplier, source)) = head else {
        return Err(AppError::NotFound);
    };
    let items: Vec<(String, String, Decimal)> = sqlx::query_as(
        "SELECT p.name, p.unit, oi.quantity FROM order_items oi
         JOIN products p ON p.id = oi.product_id
         WHERE oi.order_id = $1 ORDER BY p.name",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    let mut meta = vec![
        ("Datum".to_string(), created.with_timezone(&Zagreb).format("%d.%m.%Y").to_string()),
        ("Za poslovnicu".to_string(), office),
        ("Status".to_string(), status_hr(&status).to_string()),
    ];
    if let Some(sup) = supplier {
        meta.push(("Dobavljač".to_string(), sup));
    }
    if let Some(src) = source {
        meta.push(("Iz skladišta".to_string(), src));
    }

    use crate::pdf::{Col, PdfDoc};
    let bytes = crate::pdf::render(&PdfDoc {
        title: format!("Narudžbenica #{id}"),
        issuer: vec![company],
        meta,
        columns: vec![
            Col { header: "R.br.", weight: 2, right: false },
            Col { header: "Naziv proizvoda", weight: 14, right: false },
            Col { header: "JM", weight: 2, right: false },
            Col { header: "Količina", weight: 3, right: true },
        ],
        rows: items
            .iter()
            .enumerate()
            .map(|(i, (n, u, q))| {
                vec![format!("{}.", i + 1), n.clone(), u.clone(), q.normalize().to_string()]
            })
            .collect(),
        totals: vec![],
        note,
        signatures: vec!["Izdao", "Primio"],
        ..Default::default()
    })?;
    Ok(crate::pdf::response(&format!("narudzbenica-{id}.pdf"), bytes))
}

pub async fn print_view(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    let head: Option<(String, String, String, chrono::DateTime<chrono::Utc>, String, Option<String>)> =
        sqlx::query_as(
            "SELECT cx.name, ofc.name, o.status::text, o.created_at, o.note, sup.name
             FROM orders o
             JOIN offices ofc ON ofc.id = o.office_id
             LEFT JOIN suppliers sup ON sup.id = o.supplier_id
             JOIN companies cx ON cx.id = o.company_id
             WHERE o.id = $1 AND cx.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((company, office, status, created, note, supplier)) = head else {
        return Err(AppError::NotFound);
    };
    let items: Vec<(String, Decimal)> = sqlx::query_as(
        "SELECT p.name, oi.quantity FROM order_items oi
         JOIN products p ON p.id = oi.product_id
         WHERE oi.order_id = $1 ORDER BY p.name",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    super::html(OrderPrintPage {
        id,
        company,
        office,
        supplier: supplier.unwrap_or_default(),
        created: created.with_timezone(&Zagreb).format("%d.%m.%Y").to_string(),
        note,
        status_label: status_hr(&status).to_string(),
        items: items.into_iter().map(|(n, q)| (n, q.normalize().to_string())).collect(),
    })
}
