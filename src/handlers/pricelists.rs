use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::{Role, Session};
use crate::domain::{eur, round2};
use crate::error::{AppError, AppResult};
use crate::AppState;

/// Pricelist names render in tables and selects everywhere — reject anything
/// that isn't a sane single-line label (a pasted page once ended up as a name).
fn clean_name(raw: &str) -> AppResult<&str> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(AppError::Bad("Naziv je obavezan.".into()));
    }
    if name.len() > 120 || name.contains('\n') {
        return Err(AppError::Bad("Naziv smije imati najviše 120 znakova u jednom retku.".into()));
    }
    Ok(name)
}

/// A pricelist within reach: the session's brand, or any brand for the global
/// admin (so pricelists can be managed without switching office context).
/// Returns the list's name and its brand — brand-scoped queries must use the
/// latter, not the session brand.
async fn owned_list(state: &AppState, s: &Session, id: i64) -> AppResult<(String, i64)> {
    let row: Option<(String, i64)> = sqlx::query_as(
        "SELECT name, brand_id FROM price_lists WHERE id = $1 AND ($2 OR brand_id = $3)",
    )
    .bind(id)
    .bind(s.role == Role::Admin)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    row.ok_or(AppError::NotFound)
}

// ---------- overview ----------

pub struct ListRow {
    pub id: i64,
    pub name: String,
    pub items: i64,
    pub offices: String, // comma-joined office names using this list
}

pub struct OfficeRow {
    pub id: i64,
    pub name: String,
    pub company: String,
    pub list_id: Option<i64>,
    /// Second list layered over the base one (its items win). Used by the
    /// Dubrovnik hotels: shared base list + MODERNI/hotel-specials list.
    pub extra_list_id: Option<i64>,
}

/// One brand's pricelists + offices; the global admin sees a section per
/// brand and manages all of them from this one page.
pub struct BrandSection {
    pub brand_id: i64,
    pub brand_name: String,
    pub lists: Vec<ListRow>,
    pub offices: Vec<OfficeRow>,
}

#[derive(Template)]
#[template(path = "pages/pricelists.html")]
struct PricelistsPage {
    s: Session,
    active: &'static str,
    sections: Vec<BrandSection>,
    is_admin: bool,
}

pub async fn list(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let global = s.role == Role::Admin;

    let brands: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, name FROM brands WHERE $1 OR id = $2 ORDER BY name")
            .bind(global)
            .bind(s.brand_id)
            .fetch_all(&state.pool)
            .await?;
    let lists: Vec<(i64, String, i64, i64, Option<String>)> = sqlx::query_as(
        "SELECT pl.id, pl.name, pl.brand_id, COUNT(p.id),
                (SELECT string_agg(o.name || CASE WHEN o.price_list_id = pl.id THEN '' ELSE ' (dodatni)' END, ', ' ORDER BY o.name)
                 FROM offices o WHERE o.price_list_id = pl.id OR o.extra_price_list_id = pl.id)
         FROM price_lists pl
         LEFT JOIN price_list_items pli ON pli.price_list_id = pl.id
         LEFT JOIN products p ON p.id = pli.product_id AND p.active
         WHERE $1 OR pl.brand_id = $2 GROUP BY pl.id ORDER BY pl.name",
    )
    .bind(global)
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    let offices: Vec<(i64, String, String, i64, Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT o.id, o.name, c.name, c.brand_id, o.price_list_id, o.extra_price_list_id
         FROM offices o JOIN companies c ON c.id = o.company_id
         WHERE ($1 OR c.brand_id = $2) AND o.active ORDER BY o.name",
    )
    .bind(global)
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    let sections = brands
        .into_iter()
        .map(|(brand_id, brand_name)| BrandSection {
            brand_id,
            brand_name,
            lists: lists
                .iter()
                .filter(|l| l.2 == brand_id)
                .map(|(id, name, _, items, offices)| ListRow {
                    id: *id,
                    name: name.clone(),
                    items: *items,
                    offices: offices.clone().unwrap_or_default(),
                })
                .collect(),
            offices: offices
                .iter()
                .filter(|o| o.3 == brand_id)
                .map(|(id, name, company, _, list_id, extra_list_id)| OfficeRow {
                    id: *id,
                    name: name.clone(),
                    company: company.clone(),
                    list_id: *list_id,
                    extra_list_id: *extra_list_id,
                })
                .collect(),
        })
        .collect();
    super::html(PricelistsPage { s, active: "pricelists", sections, is_admin: global })
}

#[derive(Deserialize)]
pub struct CreateForm {
    pub name: String,
    /// "" = empty list, "base" = fill from base prices, "<id>" = copy another list.
    #[serde(default)]
    pub source: String,
    /// Target brand; only the global admin may create outside the own brand.
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub brand_id: Option<i64>,
}

pub async fn create(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<CreateForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    let name = clean_name(&f.name)?;
    let brand = match f.brand_id {
        Some(b) if s.role == Role::Admin => b,
        _ => s.brand_id,
    };
    let mut tx = state.pool.begin().await?;
    let (id,): (i64,) =
        sqlx::query_as("INSERT INTO price_lists (brand_id, name) VALUES ($1,$2) RETURNING id")
            .bind(brand)
            .bind(name)
            .fetch_one(&mut *tx)
            .await?;
    match f.source.as_str() {
        "" => {}
        // All brand products, following their base price (NULL) — the full
        // offer that tracks base-price changes automatically.
        "base" => {
            sqlx::query(
                "INSERT INTO price_list_items (price_list_id, product_id, price)
                 SELECT $1, id, NULL FROM products WHERE brand_id = $2 AND active",
            )
            .bind(id)
            .bind(brand)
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
            .bind(brand)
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
    /// "extra" = set the layered second list instead of the base one.
    #[serde(default)]
    pub kind: String,
}

pub async fn assign(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<AssignForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    // Office must be in reach (own brand, or any for the global admin) and the
    // pricelist must belong to the *office's* brand — never cross-brand.
    let sql = if f.kind == "extra" {
        "UPDATE offices o SET extra_price_list_id = $3
         FROM companies c
         WHERE o.id = $1 AND c.id = o.company_id
           AND ($4 OR c.brand_id = $2)
           AND ($3::bigint IS NULL OR EXISTS
                (SELECT 1 FROM price_lists pl WHERE pl.id = $3 AND pl.brand_id = c.brand_id))"
    } else {
        "UPDATE offices o SET price_list_id = $3
         FROM companies c
         WHERE o.id = $1 AND c.id = o.company_id
           AND ($4 OR c.brand_id = $2)
           AND ($3::bigint IS NULL OR EXISTS
                (SELECT 1 FROM price_lists pl WHERE pl.id = $3 AND pl.brand_id = c.brand_id))"
    };
    let updated = sqlx::query(sql)
    .bind(f.office_id)
    .bind(s.brand_id)
    .bind(f.price_list_id)
    .bind(s.role == Role::Admin)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok((super::toast("Spremljeno — vrijedi odmah."), Html("<span class=\"badge ok\">✓</span>".to_string())))
}

// ---------- detail / workbench ----------

pub struct ItemRow {
    pub product_id: i64,
    pub name: String,
    pub base: String,
    pub list_price: String, // "" = follows base price
    pub in_list: bool,      // off the list = not offered in POS
    pub is_service: bool,
    pub icon: String,
    pub img_v: Option<i64>,
}

/// One `<tr>` of the item table; HTMX row endpoints re-render just this.
#[derive(Template)]
#[template(path = "partials/pricelist_row.html")]
struct RowPartial {
    id: i64,
    r: ItemRow,
}

async fn load_row(state: &AppState, list_id: i64, brand: i64, product_id: i64) -> AppResult<ItemRow> {
    let row: Option<(String, Decimal, Option<Decimal>, bool, bool, String, Option<i64>)> = sqlx::query_as(
        "SELECT p.name, p.price, pli.price, (pli.product_id IS NOT NULL),
                p.is_service, p.icon, extract(epoch FROM pi.updated_at)::bigint
         FROM products p
         LEFT JOIN price_list_items pli ON pli.product_id = p.id AND pli.price_list_id = $2
         LEFT JOIN product_images pi ON pi.product_id = p.id
         WHERE p.id = $1 AND p.brand_id = $3",
    )
    .bind(product_id)
    .bind(list_id)
    .bind(brand)
    .fetch_optional(&state.pool)
    .await?;
    let (name, base, lp, in_list, is_service, icon, img_v) = row.ok_or(AppError::NotFound)?;
    Ok(ItemRow {
        product_id,
        name,
        base: eur(base),
        list_price: lp.map(|v| format!("{v:.2}")).unwrap_or_default(),
        in_list,
        is_service,
        icon,
        img_v,
    })
}

async fn row_response(state: &AppState, list_id: i64, brand: i64, product_id: i64) -> AppResult<Html<String>> {
    let r = load_row(state, list_id, brand, product_id).await?;
    super::html(RowPartial { id: list_id, r })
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
    show: String,
    g: i64,
    groups: Vec<super::products::GroupRow>,
    priced: i64,
    total: i64,
    count: i64,
    page: i64,
    pages: i64,
    qs: String,
}

#[derive(Deserialize)]
pub struct DetailQuery {
    #[serde(default)]
    pub q: String,
    /// "" = all products, "in" = only on the list, "out" = only off the list.
    #[serde(default)]
    pub show: String,
    #[serde(default)]
    pub g: i64,
    #[serde(default)]
    pub page: i64,
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Query(dq): Query<DetailQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let (name, brand) = owned_list(&state, &s, id).await?;

    let show = match dq.show.as_str() {
        "in" | "out" => dq.show.as_str(),
        _ => "",
    };
    const PAGE: i64 = 60;
    let page = dq.page.max(1);
    let filter = "FROM products p
         LEFT JOIN price_list_items pli ON pli.product_id = p.id AND pli.price_list_id = $2
         LEFT JOIN product_groups g ON g.id = p.group_id
         WHERE p.brand_id = $1 AND p.active AND p.deleted_at IS NULL
           AND ($3 = '' OR p.name ILIKE '%' || $3 || '%' OR p.barcode = $3 OR EXISTS (SELECT 1 FROM product_codes pc WHERE pc.product_id = p.id AND pc.kind = 'unit' AND pc.code = $3))
           AND ($4 = '' OR ($4 = 'in') = (pli.product_id IS NOT NULL))
           AND ($5::bigint = 0 OR ($5::bigint = -1 AND p.group_id IS NULL) OR p.group_id = $5::bigint)";
    let (count,): (i64,) = sqlx::query_as(&format!("SELECT COUNT(*) {filter}"))
        .bind(brand).bind(id).bind(dq.q.trim()).bind(show).bind(dq.g)
        .fetch_one(&state.pool)
        .await?;
    let pages = ((count + PAGE - 1) / PAGE).max(1);
    let page = page.min(pages);
    let rows: Vec<(i64, String, Decimal, Option<Decimal>, bool, bool, String, Option<i64>)> = sqlx::query_as(&format!(
        "SELECT p.id, p.name, p.price, pli.price, (pli.product_id IS NOT NULL),
                p.is_service, p.icon, (SELECT extract(epoch FROM pi.updated_at)::bigint FROM product_images pi WHERE pi.product_id = p.id)
         {filter}
         ORDER BY COALESCE(g.sort_key, 999), p.sort_key, p.name LIMIT $6 OFFSET $7"
    ))
    .bind(brand).bind(id).bind(dq.q.trim()).bind(show).bind(dq.g).bind(PAGE).bind((page - 1) * PAGE)
    .fetch_all(&state.pool)
    .await?;
    let groups = super::products::load_groups(&state.pool, brand).await?;

    let (priced, total): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM price_list_items pli
                 JOIN products p ON p.id = pli.product_id AND p.active
                 WHERE pli.price_list_id = $1),
                (SELECT COUNT(*) FROM products WHERE brand_id = $2 AND active)",
    )
    .bind(id)
    .bind(brand)
    .fetch_one(&state.pool)
    .await?;

    let (offices,): (Option<String>,) = sqlx::query_as(
        "SELECT string_agg(name || CASE WHEN price_list_id = $1 THEN '' ELSE ' (dodatni)' END, ', ' ORDER BY name)
         FROM offices WHERE price_list_id = $1 OR extra_price_list_id = $1",
    )
    .bind(id)
    .fetch_one(&state.pool)
    .await?;

    let other_lists: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, name FROM price_lists WHERE brand_id = $1 AND id <> $2 ORDER BY name",
    )
    .bind(brand)
    .bind(id)
    .fetch_all(&state.pool)
    .await?;

    let companies: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, name FROM companies WHERE brand_id = $1 ORDER BY name")
            .bind(brand)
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
            .map(|(pid, pname, base, lp, in_list, is_service, icon, img_v)| ItemRow {
                product_id: pid,
                name: pname,
                base: eur(base),
                list_price: lp.map(|v| format!("{v:.2}")).unwrap_or_default(),
                in_list,
                is_service,
                icon,
                img_v,
            })
            .collect(),
        qs: format!("q={}&show={}&g={}", super::invoices::urlenc(dq.q.trim()), show, dq.g),
        q: dq.q,
        show: show.into(),
        g: dq.g,
        groups,
        priced,
        total,
        count,
        page,
        pages,
    })
}

#[derive(Deserialize)]
pub struct ItemForm {
    pub product_id: i64,
    #[serde(default)]
    pub price: String,
}

/// Inline edit: set one item's fixed price, or clear it (empty = follow the
/// base price). The item stays on the list either way — leaving the offer is
/// the explicit `remove_item` action.
pub async fn set_item(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<ItemForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let (_, brand) = owned_list(&state, &s, id).await?;
    let raw = f.price.trim().replace(',', ".");
    let price = if raw.is_empty() {
        None
    } else {
        let p: Decimal = raw.parse().map_err(|_| AppError::Bad("Neispravna cijena.".into()))?;
        if p < Decimal::ZERO {
            return Err(AppError::Bad("Cijena ne može biti negativna.".into()));
        }
        Some(round2(p))
    };
    sqlx::query(
        "INSERT INTO price_list_items (price_list_id, product_id, price)
         SELECT $1, id, $3 FROM products WHERE id = $2 AND brand_id = $4
         ON CONFLICT (price_list_id, product_id) DO UPDATE SET price = $3",
    )
    .bind(id)
    .bind(f.product_id)
    .bind(price)
    .bind(brand)
    .execute(&state.pool)
    .await?;
    row_response(&state, id, brand, f.product_id).await
}

#[derive(Deserialize)]
pub struct ProductRef {
    pub product_id: i64,
}

/// Put a product on the list (offered, following base price until priced).
pub async fn add_item(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<ProductRef>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let (_, brand) = owned_list(&state, &s, id).await?;
    sqlx::query(
        "INSERT INTO price_list_items (price_list_id, product_id, price)
         SELECT $1, id, NULL FROM products WHERE id = $2 AND brand_id = $3
         ON CONFLICT (price_list_id, product_id) DO NOTHING",
    )
    .bind(id)
    .bind(f.product_id)
    .bind(brand)
    .execute(&state.pool)
    .await?;
    row_response(&state, id, brand, f.product_id).await
}

/// Take a product off the list — offices using this list stop offering it.
pub async fn remove_item(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<ProductRef>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let (_, brand) = owned_list(&state, &s, id).await?;
    sqlx::query("DELETE FROM price_list_items WHERE price_list_id = $1 AND product_id = $2")
        .bind(id)
        .bind(f.product_id)
        .execute(&state.pool)
        .await?;
    row_response(&state, id, brand, f.product_id).await
}

#[derive(Deserialize)]
pub struct ProductNameForm {
    pub product_id: i64,
    pub name: String,
}

/// Rename a product inline from the pricelist workbench. Products are shared
/// across the brand, so the new name applies everywhere, not just this list.
pub async fn rename_product(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<ProductNameForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let (_, brand) = owned_list(&state, &s, id).await?;
    if f.name.trim().is_empty() {
        return Err(AppError::Bad("Naziv je obavezan.".into()));
    }
    sqlx::query("UPDATE products SET name = $3 WHERE id = $1 AND brand_id = $2")
        .bind(f.product_id)
        .bind(brand)
        .bind(f.name.trim())
        .execute(&state.pool)
        .await?;
    row_response(&state, id, brand, f.product_id).await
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
    let name = clean_name(&f.name)?;
    sqlx::query("UPDATE price_lists SET name = $2 WHERE id = $1")
        .bind(id)
        .bind(name)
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
    // Base-following items get fixed at their adjusted base price — "+5 %"
    // must move every price on the list, not only the already-fixed ones.
    sqlx::query(
        "UPDATE price_list_items pli
         SET price = ROUND(COALESCE(pli.price, p.price) * (1 + $2::numeric / 100), 2)
         FROM products p
         WHERE pli.price_list_id = $1 AND p.id = pli.product_id",
    )
    .bind(id)
    .bind(pct)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to(&format!("/pricelists/{id}")))
}

/// Add every product missing from the list, following its base price — turns
/// a hand-picked offer back into the complete catalog.
pub async fn fill_from_base(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    let (_, brand) = owned_list(&state, &s, id).await?;
    sqlx::query(
        "INSERT INTO price_list_items (price_list_id, product_id, price)
         SELECT $1, p.id, NULL FROM products p
         WHERE p.brand_id = $2 AND p.active
         ON CONFLICT (price_list_id, product_id) DO NOTHING",
    )
    .bind(id)
    .bind(brand)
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
    let (_, brand) = owned_list(&state, &s, id).await?;
    let (_, src_brand) = owned_list(&state, &s, f.source_id).await?;
    if brand != src_brand {
        return Err(AppError::Bad("Cjenici pripadaju različitim brandovima.".into()));
    }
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
        sqlx::query_as("SELECT COUNT(*) FROM offices WHERE price_list_id = $1 OR extra_price_list_id = $1")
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
    let (list_name, brand) = owned_list(&state, &s, id).await?;
    let company: Option<(String, String, String)> = sqlx::query_as(
        "SELECT name, address || ', ' || city, oib FROM companies
         WHERE id = $1 AND brand_id = $2",
    )
    .bind(pq.company_id)
    .bind(brand)
    .fetch_optional(&state.pool)
    .await?;
    let Some((cname, caddr, coib)) = company else { return Err(AppError::NotFound) };

    // Only listed items — the printout is the actual offer of this list.
    let rows: Vec<(String, Decimal)> = sqlx::query_as(
        "SELECT p.name, COALESCE(pli.price, p.price)
         FROM price_list_items pli
         JOIN products p ON p.id = pli.product_id
         WHERE pli.price_list_id = $2 AND p.brand_id = $1 AND p.active
         ORDER BY p.name",
    )
    .bind(brand)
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
