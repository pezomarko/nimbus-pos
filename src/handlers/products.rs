use askama::Template;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::header;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use rust_decimal::Decimal;
use serde::Deserialize;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::AppState;

/// Curated colored icons (Twemoji SVGs in static/icons/) a product can carry;
/// POS tiles show the icon when the product has no photo.
pub struct IconDef {
    pub slug: &'static str,
    pub label: &'static str,
}

pub const ICONS: &[IconDef] = &[
    IconDef { slug: "skare", label: "Šišanje" },
    IconDef { slug: "frizura-z", label: "Frizura (žene)" },
    IconDef { slug: "frizura-m", label: "Frizura (muškarci)" },
    IconDef { slug: "brijacnica", label: "Brijačnica" },
    IconDef { slug: "britva", label: "Brijanje" },
    IconDef { slug: "cesalj", label: "Češljanje" },
    IconDef { slug: "fen", label: "Feniranje" },
    IconDef { slug: "kovrce", label: "Kovrče" },
    IconDef { slug: "duga", label: "Pramenovi" },
    IconDef { slug: "paleta", label: "Boja" },
    IconDef { slug: "kist", label: "Farbanje" },
    IconDef { slug: "crvena-kosa", label: "Farbanje — crvena" },
    IconDef { slug: "plava-kosa", label: "Posvjetljivanje" },
    IconDef { slug: "sijeda-kosa", label: "Sijeda kosa" },
    IconDef { slug: "epruveta", label: "Tretman" },
    IconDef { slug: "kap", label: "Hidratacija" },
    IconDef { slug: "bocica", label: "Njega / šampon" },
    IconDef { slug: "sapun", label: "Pranje" },
    IconDef { slug: "mjehurici", label: "Pjena" },
    IconDef { slug: "kada", label: "Kupka" },
    IconDef { slug: "spa", label: "Spa / sauna" },
    IconDef { slug: "masaza-z", label: "Masaža (žene)" },
    IconDef { slug: "masaza-m", label: "Masaža (muškarci)" },
    IconDef { slug: "lak", label: "Lak / manikura" },
    IconDef { slug: "stopalo", label: "Pedikura" },
    IconDef { slug: "oko", label: "Trepavice / obrve" },
    IconDef { slug: "ruz", label: "Šminka" },
    IconDef { slug: "zena", label: "Žene" },
    IconDef { slug: "muskarac", label: "Muškarci" },
    IconDef { slug: "beba", label: "Djeca" },
    IconDef { slug: "mladenka", label: "Svadbeno" },
    IconDef { slug: "kruna", label: "Premium" },
    IconDef { slug: "dijamant", label: "Luksuz" },
    IconDef { slug: "iskrice", label: "Styling" },
    IconDef { slug: "zvijezda", label: "Posebno" },
    IconDef { slug: "vatra", label: "Vruće" },
    IconDef { slug: "cvijet", label: "Cvjetno" },
    IconDef { slug: "list", label: "Prirodno" },
    IconDef { slug: "poklon", label: "Poklon bon" },
    IconDef { slug: "vrecice", label: "Proizvodi" },
    IconDef { slug: "paket", label: "Paket" },
];

pub struct ProductRow {
    pub id: i64,
    pub name: String,
    pub barcode: String,
    pub price: String,
    pub price_raw: String,
    pub vat: String,
    pub stock: String,
    pub desired: String,
    pub is_service: bool,
    pub in_office: bool,
    pub active: bool,
    pub deleted: bool,
    pub icon: String,
    pub img_v: Option<i64>,
    pub kpd: String,
    pub unit: String,
    pub purpose: String, // retail | salon | both
    pub purchase_raw: String,
    pub box_raw: String,
    pub sku: String,
    pub original_name: String,
    pub group_id: Option<i64>,
    pub group_name: String,
    pub group_color: String,
    pub web_visible: bool,
    pub shop_visible: bool,
    pub shop_blurb: String,
    /// Parent service on the till (service_families) + this row's variant label.
    pub family_id: Option<i64>,
    pub family_name: String,
    pub variant_label: String,
}

/// Parent service ("Žensko šišanje") whose members are the price variants
/// sold at the till; optionally linked to a Nimbus Booking service id.
pub struct FamilyRow {
    pub id: i64,
    pub name: String,
    pub group_id: Option<i64>,
    pub group_name: String,
    pub group_color: String,
    pub sort_key: i32,
    pub booking_service_id: Option<i64>,
    pub count: i64,
}

pub struct GroupRow {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub kind: String,
    pub sort_key: i32,
    pub count: i64,
}

pub const GROUP_COLORS: &[&str] = &["slate", "blue", "violet", "pink", "amber", "teal", "indigo", "red", "orange", "green"];

#[derive(Template)]
#[template(path = "pages/products.html")]
struct ProductsPage {
    s: Session,
    active: &'static str,
    rows: Vec<ProductRow>,
    q: String,
    t: String,
    st: String,
    g: i64,
    groups: Vec<GroupRow>,
    families: Vec<FamilyRow>,
    colors: Vec<String>,
    count: i64,
    page: i64,
    pages: i64,
    qs: String,
    open_new: bool,
}

#[derive(Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub q: String,
    /// "" = all, "products" | "services".
    #[serde(default)]
    pub t: String,
    /// "" = all non-deleted, "active" | "inactive" | "deleted".
    #[serde(default)]
    pub st: String,
    /// Group id; 0 = all, -1 = ungrouped.
    #[serde(default)]
    pub g: i64,
    #[serde(default)]
    pub page: i64,
    #[serde(default)]
    pub new: String,
}

#[derive(sqlx::FromRow)]
struct DbRow {
    id: i64,
    name: String,
    barcode: Option<String>,
    price: Decimal,
    vat_rate: Decimal,
    is_service: bool,
    active: bool,
    deleted: bool,
    icon: String,
    stock: Option<Decimal>,
    desired_stock: Option<Decimal>,
    img_v: Option<i64>,
    kpd: String,
    unit: String,
    purpose: String,
    purchase_price: Option<Decimal>,
    box_qty: Option<i32>,
    sku: String,
    original_name: String,
    group_id: Option<i64>,
    group_name: Option<String>,
    group_color: Option<String>,
    web_visible: bool,
    shop_visible: bool,
    shop_blurb: String,
    family_id: Option<i64>,
    family_name: Option<String>,
    variant_label: String,
}

/// Shared row projection: the list and the single-row htmx endpoints must
/// render identical `<tr>`s.
const ROW_SELECT: &str =
    "SELECT p.id, p.name, p.barcode, p.price, p.vat_rate,
            p.is_service, p.active, (p.deleted_at IS NOT NULL) AS deleted, p.icon,
            op.stock, op.desired_stock,
            extract(epoch FROM pi.updated_at)::bigint AS img_v,
            p.kpd, p.unit, p.purpose, p.purchase_price, p.box_qty, p.sku, p.original_name,
            p.group_id, g.name AS group_name, g.color AS group_color, p.web_visible,
            p.shop_visible, p.shop_blurb,
            p.family_id, f.name AS family_name, p.variant_label
     FROM products p
     LEFT JOIN office_products op ON op.product_id = p.id AND op.office_id = $2
     LEFT JOIN product_images pi ON pi.product_id = p.id
     LEFT JOIN product_groups g ON g.id = p.group_id
     LEFT JOIN service_families f ON f.id = p.family_id
     WHERE p.brand_id = $1";

impl From<DbRow> for ProductRow {
    fn from(r: DbRow) -> Self {
        ProductRow {
            id: r.id,
            name: r.name,
            barcode: r.barcode.unwrap_or_default(),
            price: eur(r.price),
            price_raw: format!("{:.2}", r.price),
            vat: format!("{}", r.vat_rate.normalize()),
            stock: r.stock.map(|v| v.normalize().to_string()).unwrap_or_default(),
            desired: r.desired_stock.map(|v| v.normalize().to_string()).unwrap_or_default(),
            is_service: r.is_service,
            in_office: r.stock.is_some(),
            active: r.active,
            deleted: r.deleted,
            icon: r.icon,
            img_v: r.img_v,
            kpd: r.kpd,
            unit: r.unit,
            purpose: r.purpose,
            purchase_raw: r.purchase_price.map(|v| format!("{v:.2}")).unwrap_or_default(),
            box_raw: r.box_qty.map(|v| v.to_string()).unwrap_or_default(),
            sku: r.sku,
            original_name: r.original_name,
            group_id: r.group_id,
            group_name: r.group_name.unwrap_or_default(),
            group_color: r.group_color.unwrap_or_else(|| "slate".into()),
            web_visible: r.web_visible,
            shop_visible: r.shop_visible,
            shop_blurb: r.shop_blurb,
            family_id: r.family_id,
            family_name: r.family_name.unwrap_or_default(),
            variant_label: r.variant_label,
        }
    }
}

pub async fn load_families(pool: &sqlx::PgPool, brand_id: i64) -> AppResult<Vec<FamilyRow>> {
    let rows: Vec<(i64, String, Option<i64>, Option<String>, Option<String>, i32, Option<i64>, i64)> = sqlx::query_as(
        "SELECT f.id, f.name, f.group_id, g.name, g.color, f.sort_key, f.booking_service_id,
                (SELECT COUNT(*) FROM products p WHERE p.family_id = f.id AND p.deleted_at IS NULL)
         FROM service_families f LEFT JOIN product_groups g ON g.id = f.group_id
         WHERE f.brand_id = $1 ORDER BY COALESCE(g.sort_key, 999), f.sort_key, f.name",
    )
    .bind(brand_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, group_id, group_name, group_color, sort_key, booking_service_id, count)| FamilyRow {
            id,
            name,
            group_id,
            group_name: group_name.unwrap_or_default(),
            group_color: group_color.unwrap_or_else(|| "slate".into()),
            sort_key,
            booking_service_id,
            count,
        })
        .collect())
}

pub async fn load_groups(pool: &sqlx::PgPool, brand_id: i64) -> AppResult<Vec<GroupRow>> {
    let rows: Vec<(i64, String, String, String, i32, i64)> = sqlx::query_as(
        "SELECT g.id, g.name, g.color, g.kind, g.sort_key,
                (SELECT COUNT(*) FROM products p WHERE p.group_id = g.id AND p.deleted_at IS NULL)
         FROM product_groups g WHERE g.brand_id = $1 ORDER BY g.sort_key, g.name",
    )
    .bind(brand_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(id, name, color, kind, sort_key, count)| GroupRow { id, name, color, kind, sort_key, count }).collect())
}

pub async fn list(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<ListQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let t = match q.t.as_str() {
        "products" | "services" => q.t.as_str(),
        _ => "",
    };
    let st = match q.st.as_str() {
        "active" | "inactive" | "deleted" => q.st.as_str(),
        _ => "",
    };
    let qq = q.q.trim();
    const PAGE: i64 = 50;
    let page = q.page.max(1);
    let filter = "AND ($3 = '' OR p.name ILIKE '%' || $3 || '%' OR p.barcode = $3
                           OR p.sku ILIKE $3 || '%' OR p.original_name ILIKE '%' || $3 || '%')
           AND ($4 = '' OR ($4 = 'services') = p.is_service)
           AND CASE $5 WHEN 'deleted' THEN p.deleted_at IS NOT NULL
                       WHEN 'active' THEN p.active AND p.deleted_at IS NULL
                       WHEN 'inactive' THEN NOT p.active AND p.deleted_at IS NULL
                       ELSE p.deleted_at IS NULL END
           AND ($6::bigint = 0 OR ($6::bigint = -1 AND p.group_id IS NULL) OR p.group_id = $6::bigint)";
    let (count,): (i64,) = sqlx::query_as(&format!(
        "SELECT COUNT(*) FROM products p WHERE p.brand_id = $1 AND $2::bigint = $2::bigint {filter}"
    ))
    .bind(s.brand_id).bind(s.office_id).bind(qq).bind(t).bind(st).bind(q.g)
    .fetch_one(&state.pool)
    .await?;
    let pages = ((count + PAGE - 1) / PAGE).max(1);
    let page = page.min(pages);
    let rows: Vec<DbRow> = sqlx::query_as(&format!(
        "{ROW_SELECT} {filter}
         ORDER BY COALESCE(g.sort_key, 999), p.sort_key, p.name LIMIT $7 OFFSET $8",
    ))
    .bind(s.brand_id).bind(s.office_id).bind(qq).bind(t).bind(st).bind(q.g).bind(PAGE).bind((page - 1) * PAGE)
    .fetch_all(&state.pool)
    .await?;
    let rows = rows.into_iter().map(ProductRow::from).collect();
    let groups = load_groups(&state.pool, s.brand_id).await?;
    let families = load_families(&state.pool, s.brand_id).await?;
    let qs = format!("q={}&t={}&st={}&g={}", super::invoices::urlenc(qq), t, st, q.g);
    super::html(ProductsPage {
        s,
        active: "products",
        rows,
        q: qq.to_string(),
        t: t.into(),
        st: st.into(),
        g: q.g,
        groups,
        families,
        colors: GROUP_COLORS.iter().map(|c| c.to_string()).collect(),
        count,
        page,
        pages,
        qs,
        open_new: q.new == "1",
    })
}

// ---------- product groups (POS chips) ----------

#[derive(Template)]
#[template(path = "partials/product_groups.html")]
struct GroupsCard {
    groups: Vec<GroupRow>,
    colors: Vec<String>,
}

#[derive(Deserialize)]
pub struct GroupForm {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub id: Option<i64>,
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub sort_key: String,
    #[serde(default)]
    pub kind: String,
}

async fn groups_card(state: &AppState, brand_id: i64, msg: &str) -> AppResult<Response> {
    let groups = load_groups(&state.pool, brand_id).await?;
    Ok((super::toast(msg), super::html(GroupsCard { groups, colors: GROUP_COLORS.iter().map(|c| c.to_string()).collect() })?).into_response())
}

pub async fn save_group(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<GroupForm>,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    let name = f.name.trim();
    if name.is_empty() {
        return Err(AppError::Bad("Naziv grupe je obavezan.".into()));
    }
    let color = if GROUP_COLORS.contains(&f.color.as_str()) { f.color.as_str() } else { "slate" };
    let kind = if f.kind == "product" { "product" } else { "service" };
    let sort_key: i32 = f.sort_key.trim().parse().unwrap_or(100);
    match f.id {
        Some(id) => {
            sqlx::query("UPDATE product_groups SET name = $3, color = $4, sort_key = $5, kind = $6 WHERE id = $1 AND brand_id = $2")
                .bind(id).bind(s.brand_id).bind(name).bind(color).bind(sort_key).bind(kind)
                .execute(&state.pool)
                .await?;
        }
        None => {
            sqlx::query("INSERT INTO product_groups (brand_id, name, color, sort_key, kind) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (brand_id, name) DO UPDATE SET color = $3, sort_key = $4, kind = $5")
                .bind(s.brand_id).bind(name).bind(color).bind(sort_key).bind(kind)
                .execute(&state.pool)
                .await?;
        }
    }
    groups_card(&state, s.brand_id, "Grupa je spremljena.").await
}

pub async fn delete_group(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE products SET group_id = NULL WHERE group_id = $1 AND brand_id = $2")
        .bind(id).bind(s.brand_id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM product_groups WHERE id = $1 AND brand_id = $2")
        .bind(id).bind(s.brand_id).execute(&mut *tx).await?;
    tx.commit().await?;
    groups_card(&state, s.brand_id, "Grupa je obrisana — proizvodi su bez grupe.").await
}

// ---------- service families (parent tiles on the till) ----------

#[derive(Template)]
#[template(path = "partials/product_families.html")]
struct FamiliesCard {
    families: Vec<FamilyRow>,
    groups: Vec<GroupRow>,
}

#[derive(Deserialize)]
pub struct FamilyForm {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub id: Option<i64>,
    pub name: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub group_id: Option<i64>,
    #[serde(default)]
    pub sort_key: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub booking_service_id: Option<i64>,
}

async fn families_card(state: &AppState, brand_id: i64, msg: &str) -> AppResult<Response> {
    let families = load_families(&state.pool, brand_id).await?;
    let groups = load_groups(&state.pool, brand_id).await?;
    Ok((super::toast(msg), super::html(FamiliesCard { families, groups })?).into_response())
}

pub async fn save_family(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<FamilyForm>,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    let name = f.name.trim();
    if name.is_empty() {
        return Err(AppError::Bad("Naziv osnovne usluge je obavezan.".into()));
    }
    let sort_key: i32 = f.sort_key.trim().parse().unwrap_or(100);
    match f.id {
        Some(id) => {
            sqlx::query(
                "UPDATE service_families SET name = $3, group_id = (SELECT id FROM product_groups WHERE id = $4 AND brand_id = $2),
                        sort_key = $5, booking_service_id = $6
                 WHERE id = $1 AND brand_id = $2",
            )
            .bind(id).bind(s.brand_id).bind(name).bind(f.group_id).bind(sort_key).bind(f.booking_service_id)
            .execute(&state.pool)
            .await?;
        }
        None => {
            sqlx::query(
                "INSERT INTO service_families (brand_id, name, group_id, sort_key, booking_service_id)
                 VALUES ($1, $2, (SELECT id FROM product_groups WHERE id = $3 AND brand_id = $1), $4, $5)
                 ON CONFLICT (brand_id, name) DO UPDATE SET group_id = EXCLUDED.group_id, sort_key = $4, booking_service_id = $5",
            )
            .bind(s.brand_id).bind(name).bind(f.group_id).bind(sort_key).bind(f.booking_service_id)
            .execute(&state.pool)
            .await?;
        }
    }
    families_card(&state, s.brand_id, "Osnovna usluga je spremljena.").await
}

pub async fn delete_family(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE products SET family_id = NULL, variant_label = '' WHERE family_id = $1 AND brand_id = $2")
        .bind(id).bind(s.brand_id).execute(&mut *tx).await?;
    sqlx::query("DELETE FROM service_families WHERE id = $1 AND brand_id = $2")
        .bind(id).bind(s.brand_id).execute(&mut *tx).await?;
    tx.commit().await?;
    families_card(&state, s.brand_id, "Osnovna usluga je obrisana — varijante su opet samostalne pločice.").await
}

#[derive(Deserialize)]
pub struct BulkGroupForm {
    #[serde(default)]
    pub ids: Vec<i64>,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub group_id: Option<i64>,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub family_id: Option<i64>,
    /// Which button submitted: "" / "group" = assign group, "family" = assign family.
    #[serde(default)]
    pub action: String,
}

/// Assign a group — or a family — to the checked rows (products list bulk bar).
pub async fn bulk_group(
    State(state): State<AppState>,
    s: Session,
    axum_extra::extract::Form(f): axum_extra::extract::Form<BulkGroupForm>,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    if f.ids.is_empty() {
        return Err(AppError::Bad("Odaberite barem jedan proizvod.".into()));
    }
    if f.action == "family" {
        // Variant label = whatever follows the last " - " in the name (kratka,
        // poluduga, …); cleared when the family is removed.
        let n = sqlx::query(
            "UPDATE products SET family_id = (SELECT id FROM service_families WHERE id = $3 AND brand_id = $1),
                    variant_label = CASE WHEN $3::bigint IS NULL THEN ''
                                         ELSE lower(btrim(COALESCE((regexp_match(name, '\\s-+\\s*([^-]+?)\\s*$'))[1], ''))) END
             WHERE brand_id = $1 AND id = ANY($2)",
        )
        .bind(s.brand_id).bind(&f.ids).bind(f.family_id)
        .execute(&state.pool)
        .await?
        .rows_affected();
        return Ok((super::toast(&format!("Osnovna usluga dodijeljena ({n}).")), super::hx_redirect("/products")).into_response());
    }
    let n = sqlx::query("UPDATE products SET group_id = $3 WHERE brand_id = $1 AND id = ANY($2)")
        .bind(s.brand_id).bind(&f.ids).bind(f.group_id)
        .execute(&state.pool)
        .await?
        .rows_affected();
    Ok((super::toast(&format!("Grupa dodijeljena ({n}).")), super::hx_redirect("/products")).into_response())
}

/// One `<tr>` of the products table; htmx endpoints re-render just this row so
/// edits never reload the page (filters and scroll position survive).
#[derive(Template)]
#[template(path = "partials/product_row.html")]
struct RowPartial {
    p: ProductRow,
}

async fn load_row(state: &AppState, s: &Session, id: i64) -> AppResult<ProductRow> {
    let row: Option<DbRow> = sqlx::query_as(&format!("{ROW_SELECT} AND p.id = $3"))
        .bind(s.brand_id)
        .bind(s.office_id)
        .bind(id)
        .fetch_optional(&state.pool)
        .await?;
    row.map(ProductRow::from).ok_or(AppError::NotFound)
}

async fn row_response(state: &AppState, s: &Session, id: i64, msg: &str) -> AppResult<Response> {
    use axum::response::IntoResponse;
    let p = load_row(state, s, id).await?;
    Ok((super::toast(msg), super::html(RowPartial { p })?).into_response())
}

/// Redirect an htmx response into the product's row (the request itself
/// targeted `#modal` — the delete-confirmation slot).
fn row_retarget(id: i64, msg: &str, body: String) -> Response {
    use axum::response::IntoResponse;
    (
        [
            (header::HeaderName::from_static("hx-retarget"), format!("#prow-{id}")),
            (header::HeaderName::from_static("hx-reswap"), "outerHTML".to_string()),
            (
                header::HeaderName::from_static("hx-trigger"),
                serde_json::json!({ "toast": msg }).to_string(),
            ),
        ],
        Html(body),
    )
        .into_response()
}

/// Modal editor with every product attribute + per-office stock + photo.
#[derive(Template)]
#[template(path = "partials/product_edit_dialog.html")]
struct EditDialog {
    p: ProductRow,
    office_name: String,
    groups: Vec<GroupRow>,
    families: Vec<FamilyRow>,
}

pub async fn edit_dialog(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let p = load_row(&state, &s, id).await?;
    let groups = load_groups(&state.pool, s.brand_id).await?;
    let families = load_families(&state.pool, s.brand_id).await?;
    super::html(EditDialog { p, office_name: s.office_name.clone(), groups, families })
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
    #[serde(default)]
    pub is_service: bool,
    #[serde(default = "yes")]
    pub active: bool,
    /// Also add to the current office assortment with this starting stock.
    #[serde(default)]
    pub add_to_office: bool,
    #[serde(default)]
    pub stock: String,
    /// KPD 2025 šifra (obavezna na eRačunu od 1.1.2026.).
    #[serde(default)]
    pub kpd: String,
    #[serde(default = "default_unit")]
    pub unit: String,
    /// Namjena: retail | salon | both (D-003).
    #[serde(default = "default_purpose")]
    pub purpose: String,
    /// Nabavna cijena (neto).
    #[serde(default)]
    pub purchase_price: String,
    /// Komada u kutiji dobavljača (inventura: +kutija).
    #[serde(default)]
    pub box_qty: String,
    /// Dobavljačeva šifra artikla (SKU s narudžbenice).
    #[serde(default)]
    pub sku: String,
    /// Dobavljačev originalni naziv artikla.
    #[serde(default)]
    pub original_name: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub group_id: Option<i64>,
    /// Shown on the website price list (`/rest/api/office/pricelist`).
    #[serde(default)]
    pub web_visible: bool,
    /// Offered in the web shop (`/rest/api/shop/catalog`).
    #[serde(default)]
    pub shop_visible: bool,
    #[serde(default)]
    pub shop_blurb: String,
}
fn default_vat() -> String { "25".into() }
fn default_unit() -> String { "kom".into() }
fn default_purpose() -> String { "both".into() }
fn yes() -> bool { true }

fn parse_purpose(v: &str) -> &str {
    match v {
        "retail" | "salon" | "both" => v,
        _ => "both",
    }
}

/// "36" → Some(36); empty → None (box size unknown).
fn parse_box(raw: &str) -> AppResult<Option<i32>> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(None);
    }
    t.parse::<i32>().ok().filter(|n| *n > 0).map(Some).ok_or_else(|| AppError::Bad("Neispravan broj komada u kutiji.".into()))
}

fn parse_opt_dec(v: &str, field: &str) -> AppResult<Option<Decimal>> {
    match v.trim() {
        "" => Ok(None),
        raw => parse_dec(raw, field).map(Some),
    }
}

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
        "INSERT INTO products (brand_id, name, barcode, price, vat_rate, is_service,
                               kpd, unit, purpose, purchase_price, sku, original_name, group_id, web_visible,
                               shop_visible, shop_blurb, box_qty)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,
                 (SELECT id FROM product_groups WHERE id = $13 AND brand_id = $1), $14, $15, $16, $17) RETURNING id",
    )
    .bind(s.brand_id)
    .bind(f.name.trim())
    .bind(barcode)
    .bind(price)
    .bind(vat)
    .bind(f.is_service)
    .bind(if f.kpd.trim().is_empty() {
        crate::kpd::suggest(f.name.trim(), f.is_service).unwrap_or("")
    } else {
        f.kpd.trim()
    })
    .bind(if f.unit.trim().is_empty() { "kom" } else { f.unit.trim() })
    .bind(parse_purpose(&f.purpose))
    .bind(parse_opt_dec(&f.purchase_price, "nabavna cijena")?)
    .bind(f.sku.trim())
    .bind(f.original_name.trim())
    .bind(f.group_id)
    .bind(f.web_visible)
    .bind(f.shop_visible)
    .bind(f.shop_blurb.trim())
    .bind(parse_box(&f.box_qty)?)
    .fetch_one(&state.pool)
    .await?;

    // Pricelists gate the offer: join every brand list following base price,
    // so the new product is offered everywhere until deliberately removed.
    sqlx::query(
        "INSERT INTO price_list_items (price_list_id, product_id, price)
         SELECT id, $2, NULL FROM price_lists WHERE brand_id = $1
         ON CONFLICT (price_list_id, product_id) DO NOTHING",
    )
    .bind(s.brand_id)
    .bind(pid)
    .execute(&state.pool)
    .await?;

    if f.add_to_office || f.is_service {
        // Services burn down from a huge starting stock so sales count usage.
        let stock = if f.is_service {
            Decimal::from(99_999_999)
        } else {
            parse_dec(if f.stock.trim().is_empty() { "0" } else { &f.stock }, "zaliha")?
        };
        sqlx::query(
            "INSERT INTO office_products (office_id, product_id, stock) VALUES ($1,$2,$3)
             ON CONFLICT DO NOTHING",
        )
        .bind(s.office_id)
        .bind(pid)
        .bind(stock)
        .execute(&state.pool)
        .await?;
        if !f.is_service && stock != Decimal::ZERO {
            sqlx::query(
                "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, note)
                 VALUES ($1, $2, $3, 'initial', $4, $4, 'početna zaliha')",
            )
            .bind(s.office_id)
            .bind(pid)
            .bind(s.sub)
            .bind(stock)
            .execute(&state.pool)
            .await?;
        }
    }
    Ok(Redirect::to(&format!("/products?q={}", super::invoices::urlenc(f.name.trim()))))
}

#[derive(Deserialize)]
pub struct UpdateForm {
    pub name: String,
    #[serde(default)]
    pub barcode: String,
    pub price: String,
    pub vat_rate: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub kpd: String,
    #[serde(default = "default_unit")]
    pub unit: String,
    #[serde(default = "default_purpose")]
    pub purpose: String,
    #[serde(default)]
    pub purchase_price: String,
    /// Komada u kutiji dobavljača (inventura: +kutija).
    #[serde(default)]
    pub box_qty: String,
    #[serde(default)]
    pub sku: String,
    #[serde(default)]
    pub original_name: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub group_id: Option<i64>,
    #[serde(default)]
    pub web_visible: bool,
    #[serde(default)]
    pub shop_visible: bool,
    #[serde(default)]
    pub shop_blurb: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub family_id: Option<i64>,
    #[serde(default)]
    pub variant_label: String,
}

pub async fn update(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<UpdateForm>,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    let price = parse_dec(&f.price, "cijena")?;
    let vat = parse_dec(&f.vat_rate, "PDV")?;
    let barcode = if f.barcode.trim().is_empty() { None } else { Some(f.barcode.trim()) };
    let kpd = if f.kpd.trim().is_empty() {
        let row: Option<(bool,)> =
            sqlx::query_as("SELECT is_service FROM products WHERE id = $1 AND brand_id = $2")
                .bind(id)
                .bind(s.brand_id)
                .fetch_optional(&state.pool)
                .await?;
        let Some((is_service,)) = row else { return Err(AppError::NotFound) };
        crate::kpd::suggest(f.name.trim(), is_service).unwrap_or("").to_string()
    } else {
        f.kpd.trim().to_string()
    };
    sqlx::query(
        "UPDATE products SET name=$3, barcode=$4, price=$5, vat_rate=$6, active=$7,
                kpd=$8, unit=$9, purpose=$10, purchase_price=$11, sku=$12, original_name=$13,
                group_id = (SELECT id FROM product_groups WHERE id = $14 AND brand_id = $2), web_visible = $15,
                family_id = (SELECT id FROM service_families WHERE id = $16 AND brand_id = $2),
                variant_label = CASE WHEN $16::bigint IS NULL THEN '' ELSE $17 END,
                shop_visible = $18, shop_blurb = $19, box_qty = $20
         WHERE id = $1 AND brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .bind(f.name.trim())
    .bind(barcode)
    .bind(price)
    .bind(vat)
    .bind(f.active)
    .bind(&kpd)
    .bind(if f.unit.trim().is_empty() { "kom" } else { f.unit.trim() })
    .bind(parse_purpose(&f.purpose))
    .bind(parse_opt_dec(&f.purchase_price, "nabavna cijena")?)
    .bind(f.sku.trim())
    .bind(f.original_name.trim())
    .bind(f.group_id)
    .bind(f.web_visible)
    .bind(f.family_id)
    .bind(f.variant_label.trim().to_lowercase())
    .bind(f.shop_visible)
    .bind(f.shop_blurb.trim())
    .bind(parse_box(&f.box_qty)?)
    .execute(&state.pool)
    .await?;
    row_response(&state, &s, id, "Spremljeno.").await
}

/// Soft delete. Products keep their id (invoices, ledger and pricelist rows
/// stay intact) but disappear from every list except the "izbrisani" filter.
/// Goods must be drained to zero stock first — they can no longer be sold or
/// procured; services have no real stock and can go anytime.
#[derive(Deserialize)]
pub struct DeleteForm {
    /// "" = first attempt, "zero" = write off stock and delete, "deactivate" = keep but hide from POS.
    #[serde(default)]
    mode: String,
}

#[derive(Template)]
#[template(path = "partials/product_delete_dialog.html")]
struct DeleteDialog {
    id: i64,
    name: String,
    stock: String,
}

pub async fn delete(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<DeleteForm>,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    let row: Option<(String, bool, Decimal)> = sqlx::query_as(
        "SELECT p.name, p.is_service, COALESCE(SUM(op.stock), 0)
         FROM products p
         LEFT JOIN office_products op ON op.product_id = p.id
         WHERE p.id = $1 AND p.brand_id = $2
         GROUP BY p.id",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let (name, is_service, stock) = row.ok_or(AppError::NotFound)?;

    if f.mode == "deactivate" {
        sqlx::query("UPDATE products SET active = false WHERE id = $1 AND brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .execute(&state.pool)
            .await?;
        let p = load_row(&state, &s, id).await?;
        let body = super::html(RowPartial { p })?.0;
        return Ok(row_retarget(id, "Deaktiviran — ostaje na zalihi, ne nudi se na kasi.", body));
    }

    if !is_service && stock != Decimal::ZERO && f.mode != "zero" {
        // Stocked product: let the user pick write-off-and-delete or deactivate.
        return Ok(super::html(DeleteDialog {
            id,
            name,
            stock: stock.normalize().to_string(),
        })?
        .into_response());
    }

    let mut tx = state.pool.begin().await?;
    if f.mode == "zero" {
        sqlx::query(
            "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, note)
             SELECT op.office_id, op.product_id, $2, 'adjustment', -op.stock, 0, 'otpis pri brisanju proizvoda'
             FROM office_products op
             JOIN products p ON p.id = op.product_id
             WHERE op.product_id = $1 AND p.brand_id = $3 AND op.stock <> 0",
        )
        .bind(id)
        .bind(s.sub)
        .bind(s.brand_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE office_products op SET stock = 0
             FROM products p WHERE p.id = op.product_id AND op.product_id = $1 AND p.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "UPDATE products SET deleted_at = now(), active = false
         WHERE id = $1 AND brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    // Empty outerHTML swap removes the row in place.
    Ok(row_retarget(id, "Proizvod je izbrisan — možete ga vratiti iz filtera izbrisanih.", String::new()))
}

/// Undo a soft delete; comes back as inactive so it doesn't silently reappear
/// in POS until deliberately re-activated. The row leaves the „izbrisani“
/// filter, so the htmx response just removes it and toasts where it went.
pub async fn restore(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_manage_catalog())?;
    let done = sqlx::query(
        "UPDATE products SET deleted_at = NULL, active = false
         WHERE id = $1 AND brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .execute(&state.pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok((
        super::toast("Vraćen kao neaktivan — potražite ga u filteru „samo neaktivni“."),
        Html(String::new()),
    ))
}

/// The clickable thumb cell: photo/icon summary + lazy icon picker dropdown.
/// The 40-icon grid is fetched on first click (see `icon_grid`), never
/// rendered per row — with 500 rows that inlined grid weighed megabytes.
#[derive(Template)]
#[template(path = "partials/product_icon_cell.html")]
struct IconCell {
    pid: i64,
    icon: String,
    img_v: Option<i64>,
    is_service: bool,
}

/// Dropdown content for one product's icon picker, loaded on demand.
#[derive(Template)]
#[template(path = "partials/icon_grid.html")]
struct IconGrid {
    pid: i64,
    icon: String,
    icons: &'static [IconDef],
}

pub async fn icon_grid(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let row: Option<(String,)> =
        sqlx::query_as("SELECT icon FROM products WHERE id = $1 AND brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    let (icon,) = row.ok_or(AppError::NotFound)?;
    super::html(IconGrid { pid: id, icon, icons: ICONS })
}

#[derive(Deserialize)]
pub struct IconForm {
    #[serde(default)]
    pub icon: String,
}

pub async fn set_icon(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<IconForm>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    if !f.icon.is_empty() && !ICONS.iter().any(|i| i.slug == f.icon) {
        return Err(AppError::Bad("Nepoznata ikona.".into()));
    }
    let row: Option<(bool, Option<i64>)> = sqlx::query_as(
        "UPDATE products p SET icon = $3 WHERE p.id = $1 AND p.brand_id = $2
         RETURNING p.is_service,
                   (SELECT extract(epoch FROM pi.updated_at)::bigint
                    FROM product_images pi WHERE pi.product_id = p.id)",
    )
    .bind(id)
    .bind(s.brand_id)
    .bind(&f.icon)
    .fetch_optional(&state.pool)
    .await?;
    let (is_service, img_v) = row.ok_or(AppError::NotFound)?;
    super::html(IconCell { pid: id, icon: f.icon, img_v, is_service })
}

#[derive(Deserialize)]
pub struct StockForm {
    pub stock: String,
    #[serde(default)]
    pub desired: String,
    #[serde(default)]
    pub note: String,
}

/// Set the current office's stock/desired stock for a product (adds it to the
/// office assortment if missing). The delta lands in the movement ledger.
pub async fn set_stock(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<StockForm>,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    let stock = parse_dec(&f.stock, "zaliha")?;
    let desired = parse_dec(if f.desired.trim().is_empty() { "0" } else { &f.desired }, "željena zaliha")?;
    // Guard against cross-company product ids.
    let owned: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM products WHERE id = $1 AND brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }
    let mut tx = state.pool.begin().await?;
    let old: Option<(Decimal,)> = sqlx::query_as(
        "SELECT stock FROM office_products WHERE office_id = $1 AND product_id = $2 FOR UPDATE",
    )
    .bind(s.office_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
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
    .execute(&mut *tx)
    .await?;
    let delta = stock - old.map(|(v,)| v).unwrap_or_default();
    if delta != Decimal::ZERO {
        sqlx::query(
            "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, note)
             VALUES ($1, $2, $3, 'adjustment', $4, $5, $6)",
        )
        .bind(s.office_id)
        .bind(id)
        .bind(s.sub)
        .bind(delta)
        .bind(stock)
        .bind(f.note.trim())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    row_response(&state, &s, id, "Zaliha je spremljena.").await
}

// ---------- product images ----------

/// Composite transparency onto white and encode as JPEG, downscaled to `max`px.
fn encode_jpeg(img: &image::DynamicImage, max: u32) -> AppResult<Vec<u8>> {
    let resized =
        if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img.clone() };
    let rgba = resized.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = image::RgbImage::new(w, h);
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        let blend = |c: u8| (((c as u32) * a + 255 * (255 - a)) / 255) as u8;
        rgb.put_pixel(x, y, image::Rgb([blend(p[0]), blend(p[1]), blend(p[2])]));
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82)
        .encode_image(&rgb)
        .map_err(|e| AppError::Bad(format!("Obrada slike nije uspjela: {e}")))?;
    Ok(out)
}

/// Upload/replace a product picture: re-encoded server-side into a POS-grid
/// thumbnail and a larger catalog variant, stored in the DB.
pub async fn upload_image(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    let owned: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM products WHERE id = $1 AND brand_id = $2")
            .bind(id)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
    if owned.is_none() {
        return Err(AppError::NotFound);
    }
    let mut data: Option<Vec<u8>> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::Bad(format!("upload: {e}")))?
    {
        if field.name().unwrap_or("") == "image" {
            data = Some(field.bytes().await.map_err(|e| AppError::Bad(e.to_string()))?.to_vec());
        }
    }
    let Some(data) = data.filter(|d| !d.is_empty()) else {
        return Err(AppError::Bad("Nedostaje slika.".into()));
    };
    let img = image::load_from_memory(&data)
        .map_err(|_| AppError::Bad("Datoteka nije prepoznata kao slika (JPEG/PNG/WebP).".into()))?;
    let thumb = encode_jpeg(&img, 160)?;
    let large = encode_jpeg(&img, 640)?;
    sqlx::query(
        "INSERT INTO product_images (product_id, thumb, large, content_type)
         VALUES ($1, $2, $3, 'image/jpeg')
         ON CONFLICT (product_id)
         DO UPDATE SET thumb = $2, large = $3, content_type = 'image/jpeg', updated_at = now()",
    )
    .bind(id)
    .bind(&thumb)
    .bind(&large)
    .execute(&state.pool)
    .await?;
    row_response(&state, &s, id, "Slika je spremljena.").await
}

#[derive(Deserialize)]
pub struct ImageQuery {
    #[serde(default)]
    pub size: String,
}

/// Serve a product picture. URLs carry a `v` cache-buster (upload epoch), so
/// the response is safely immutable.
pub async fn image(
    State(state): State<AppState>,
    _s: Session,
    Path(id): Path<i64>,
    Query(q): Query<ImageQuery>,
) -> AppResult<Response> {
    let large = q.size == "large";
    let row: Option<(Vec<u8>, String)> = sqlx::query_as(
        "SELECT CASE WHEN $2 THEN large ELSE thumb END, content_type
         FROM product_images WHERE product_id = $1",
    )
    .bind(id)
    .bind(large)
    .fetch_optional(&state.pool)
    .await?;
    let Some((bytes, content_type)) = row else { return Err(AppError::NotFound) };
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable".to_string()),
        ],
        bytes,
    )
        .into_response())
}

pub async fn delete_image(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    sqlx::query(
        "DELETE FROM product_images pi USING products p
         WHERE pi.product_id = $1 AND p.id = pi.product_id AND p.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .execute(&state.pool)
    .await?;
    row_response(&state, &s, id, "Slika je uklonjena.").await
}

// ---------- KPD picker ----------

pub struct KpdRow {
    pub code: &'static str,
    pub name: &'static str,
    pub suggested: bool,
}

#[derive(Template)]
#[template(path = "partials/kpd_results.html")]
struct KpdResults {
    query: String,
    rows: Vec<KpdRow>,
}

#[derive(Deserialize)]
pub struct KpdSearchQuery {
    #[serde(default)]
    pub kpd: String,
    #[serde(default)]
    pub name: String,
}

/// Live search over the embedded KPD 2025 list for the product editor.
/// With an empty query it offers the keyword-rule suggestion(s) for the
/// product name so the common case is a single tap.
pub async fn kpd_search(s: Session, Query(q): Query<KpdSearchQuery>) -> AppResult<Html<String>> {
    s.require(s.role.can_manage_catalog())?;
    let query = q.kpd.trim().to_string();
    let rows: Vec<KpdRow> = if query.is_empty() {
        let mut rows: Vec<KpdRow> = Vec::new();
        for svc in [true, false] {
            if let Some(code) = crate::kpd::suggest(&q.name, svc) {
                if !rows.iter().any(|r| r.code == code) {
                    rows.push(KpdRow {
                        code,
                        name: crate::kpd::name_of(code).unwrap_or(""),
                        suggested: true,
                    });
                }
            }
        }
        rows
    } else {
        crate::kpd::search(&query, 30)
            .into_iter()
            .map(|(code, name)| KpdRow { code, name, suggested: false })
            .collect()
    };
    super::html(KpdResults { query, rows })
}
