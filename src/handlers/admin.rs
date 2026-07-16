use askama::Template;
use axum::extract::{Multipart, Path, State};
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use serde::Deserialize;
use sqlx::PgPool;

use crate::auth::{hash_password, Role, Session};
use crate::error::{AppError, AppResult};
use crate::AppState;

/// First-run bootstrap: a fresh install needs a brand/company/office/register
/// and an admin, or nobody can log in.
pub async fn ensure_bootstrap_admin(pool: &PgPool) -> Result<(), sqlx::Error> {
    let (companies,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM companies").fetch_one(pool).await?;
    if companies == 0 {
        let (bid,): (i64,) =
            sqlx::query_as("INSERT INTO brands (name) VALUES ('Moj brend') RETURNING id")
                .fetch_one(pool)
                .await?;
        let (cid,): (i64,) = sqlx::query_as(
            "INSERT INTO companies (brand_id, name, oib, fiscal_env) VALUES ($1, 'Moja tvrtka', '00000000000', 'disabled') RETURNING id",
        )
        .bind(bid)
        .fetch_one(pool)
        .await?;
        let (oid,): (i64,) = sqlx::query_as(
            "INSERT INTO offices (company_id, name, premises_code) VALUES ($1, 'Centrala', 'POSL1') RETURNING id",
        )
        .bind(cid)
        .fetch_one(pool)
        .await?;
        sqlx::query("INSERT INTO registers (office_id, name, device_code) VALUES ($1, 'Blagajna 1', 1)")
            .bind(oid)
            .execute(pool)
            .await?;
    }
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM users").fetch_one(pool).await?;
    if count == 0 {
        let hash = hash_password("admin").expect("argon2");
        sqlx::query(
            "INSERT INTO users (username, password_hash, display_name, role) VALUES ('admin', $1, 'Administrator', 'admin')",
        )
        .bind(hash)
        .execute(pool)
        .await?;
        tracing::warn!("bootstrap user created: admin/admin — CHANGE THE PASSWORD immediately");
    }
    Ok(())
}

pub struct CompanyRow {
    pub id: i64,
    pub name: String,
    pub oib: String,
    pub brand: String,
    pub vat: bool,
    pub fiscal_env: String,
    pub has_cert: bool,
}

#[derive(Template)]
#[template(path = "pages/admin.html")]
struct AdminPage {
    s: Session,
    active: &'static str,
    brands: Vec<(i64, String, i64)>, // id, name, companies
    companies: Vec<CompanyRow>,
    offices: Vec<(i64, String, String, i64)>,
    registers: Vec<(i64, String, i32, String)>,
    users: Vec<(i64, String, String, &'static str, String, bool, bool)>, // .., has_pin
    is_global_admin: bool,
}

pub async fn overview(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_admin_company())?;
    let global = s.role == Role::Admin;

    let brands: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT b.id, b.name, COUNT(c.id) FROM brands b
         LEFT JOIN companies c ON c.brand_id = b.id
         WHERE $1 OR b.id = $2 GROUP BY b.id ORDER BY b.id",
    )
    .bind(global)
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    let companies: Vec<(i64, String, String, String, bool, String, bool)> = sqlx::query_as(
        "SELECT c.id, c.name, c.oib, b.name, c.vat_liable, c.fiscal_env, (c.fiscal_cert_p12 IS NOT NULL)
         FROM companies c JOIN brands b ON b.id = c.brand_id
         WHERE $1 OR c.brand_id = $2 ORDER BY c.id",
    )
    .bind(global)
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    let offices: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT o.id, o.name, o.premises_code, o.company_id FROM offices o
         JOIN companies c ON c.id = o.company_id
         WHERE $1 OR c.brand_id = $2 ORDER BY o.company_id, o.id",
    )
    .bind(global)
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    let registers: Vec<(i64, String, i32, String)> = sqlx::query_as(
        "SELECT r.id, r.name, r.device_code, o.name FROM registers r
         JOIN offices o ON o.id = r.office_id
         JOIN companies c ON c.id = o.company_id
         WHERE $1 OR c.brand_id = $2 ORDER BY o.id, r.device_code",
    )
    .bind(global)
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    let users: Vec<(i64, String, String, Role, Option<String>, bool, bool)> = sqlx::query_as(
        "SELECT u.id, u.username, u.display_name, u.role, o.name, u.active, (u.pin_hash IS NOT NULL)
         FROM users u LEFT JOIN offices o ON o.id = u.office_id
         WHERE $1 OR u.brand_id = $2 ORDER BY u.id",
    )
    .bind(global)
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    super::html(AdminPage {
        s,
        active: "admin",
        brands,
        companies: companies
            .into_iter()
            .map(|(id, name, oib, brand, vat, env, cert)| CompanyRow {
                id,
                name,
                oib: oib.trim().to_string(),
                brand,
                vat,
                fiscal_env: env,
                has_cert: cert,
            })
            .collect(),
        offices,
        registers,
        users: users
            .into_iter()
            .map(|(id, un, dn, role, office, active, pin)| {
                (id, un, dn, role.label(), office.unwrap_or_default(), active, pin)
            })
            .collect(),
        is_global_admin: global,
    })
}

// ---------- brands ----------

#[derive(Deserialize)]
pub struct BrandForm {
    pub id: i64,
    pub name: String,
}

pub async fn rename_brand(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<BrandForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    if s.role != Role::Admin && f.id != s.brand_id {
        return Err(AppError::Forbidden);
    }
    if f.name.trim().is_empty() {
        return Err(AppError::Bad("Naziv je obavezan.".into()));
    }
    sqlx::query("UPDATE brands SET name = $2 WHERE id = $1")
        .bind(f.id)
        .bind(f.name.trim())
        .execute(&state.pool)
        .await?;
    Ok(Redirect::to("/admin"))
}

#[derive(Deserialize)]
pub struct MergeForm {
    pub source_id: i64,
    pub target_id: i64,
}

/// Merge brand `source` into brand `target`: companies, users, customers and
/// pricelists move over; products and categories move and are deduplicated by
/// name (references re-pointed). Admin-only, one transaction.
pub async fn merge_brand(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<MergeForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role == Role::Admin)?;
    if f.source_id == f.target_id {
        return Err(AppError::Bad("Izvor i cilj su isti brend.".into()));
    }
    let mut tx = state.pool.begin().await?;

    // Same-name products from different companies can carry different BASE
    // prices; after dedupe one base wins. To keep every effective price
    // exactly as-is, first materialize each office's assortment into its
    // pricelist (creating one where missing) so base fallback is never
    // consulted for sellable products.
    for brand in [f.source_id, f.target_id] {
        let offices: Vec<(i64, String, Option<i64>)> = sqlx::query_as(
            "SELECT o.id, o.name, o.price_list_id FROM offices o
             JOIN companies c ON c.id = o.company_id WHERE c.brand_id = $1",
        )
        .bind(brand)
        .fetch_all(&mut *tx)
        .await?;
        for (office_id, office_name, list) in offices {
            let list_id = match list {
                Some(l) => l,
                None => {
                    let (l,): (i64,) = sqlx::query_as(
                        "INSERT INTO price_lists (brand_id, name) VALUES ($1, 'Cjenik ' || $2) RETURNING id",
                    )
                    .bind(brand)
                    .bind(&office_name)
                    .fetch_one(&mut *tx)
                    .await?;
                    sqlx::query("UPDATE offices SET price_list_id = $2 WHERE id = $1")
                        .bind(office_id)
                        .bind(l)
                        .execute(&mut *tx)
                        .await?;
                    l
                }
            };
            sqlx::query(
                "INSERT INTO price_list_items (price_list_id, product_id, price)
                 SELECT $1, op.product_id, p.price
                 FROM office_products op JOIN products p ON p.id = op.product_id
                 WHERE op.office_id = $2
                 ON CONFLICT (price_list_id, product_id) DO NOTHING",
            )
            .bind(list_id)
            .bind(office_id)
            .execute(&mut *tx)
            .await?;
        }
    }

    sqlx::query("UPDATE companies SET brand_id = $2 WHERE brand_id = $1")
        .bind(f.source_id).bind(f.target_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE users SET brand_id = $2 WHERE brand_id = $1")
        .bind(f.source_id).bind(f.target_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE customers SET brand_id = $2 WHERE brand_id = $1")
        .bind(f.source_id).bind(f.target_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE price_lists SET brand_id = $2 WHERE brand_id = $1")
        .bind(f.source_id).bind(f.target_id).execute(&mut *tx).await?;

    // Categories: same-name categories collapse into the target's row.
    sqlx::query(
        "UPDATE products p SET category_id = t.id
         FROM categories src JOIN categories t
              ON t.brand_id = $2 AND lower(t.name) = lower(src.name)
         WHERE src.brand_id = $1 AND p.category_id = src.id",
    )
    .bind(f.source_id).bind(f.target_id).execute(&mut *tx).await?;
    sqlx::query(
        "DELETE FROM categories src USING categories t
         WHERE src.brand_id = $1 AND t.brand_id = $2 AND lower(t.name) = lower(src.name)",
    )
    .bind(f.source_id).bind(f.target_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE categories SET brand_id = $2 WHERE brand_id = $1")
        .bind(f.source_id).bind(f.target_id).execute(&mut *tx).await?;

    // Products: clear barcodes that would collide, move, then dedupe by name.
    sqlx::query(
        "UPDATE products p SET barcode = NULL
         WHERE p.brand_id = $1 AND p.barcode IS NOT NULL
           AND EXISTS (SELECT 1 FROM products t WHERE t.brand_id = $2 AND t.barcode = p.barcode)",
    )
    .bind(f.source_id).bind(f.target_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE products SET brand_id = $2 WHERE brand_id = $1")
        .bind(f.source_id).bind(f.target_id).execute(&mut *tx).await?;

    // Dedupe pairs — only TRUE duplicates merge: same name, base price, VAT
    // rate and kind. Same-name products with different prices are distinct
    // articles (the legacy data has such cases) and must both survive.
    let dups: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT g.min_id AS keep, p.id AS dup
         FROM products p
         JOIN (SELECT lower(name) AS lname, price, vat_rate, is_service, MIN(id) AS min_id
               FROM products WHERE brand_id = $1
               GROUP BY lower(name), price, vat_rate, is_service
               HAVING COUNT(*) > 1) g
           ON lower(p.name) = g.lname AND p.price = g.price
          AND p.vat_rate = g.vat_rate AND p.is_service = g.is_service
          AND p.id <> g.min_id
         WHERE p.brand_id = $1",
    )
    .bind(f.target_id)
    .fetch_all(&mut *tx)
    .await?;
    for (keep, dup) in &dups {
        // Re-point references defensively (merge where a keep-row already exists).
        sqlx::query(
            "UPDATE office_products op SET product_id = $1
             WHERE op.product_id = $2
               AND NOT EXISTS (SELECT 1 FROM office_products x
                               WHERE x.office_id = op.office_id AND x.product_id = $1)",
        )
        .bind(keep).bind(dup).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM office_products WHERE product_id = $1").bind(dup).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE price_list_items pli SET product_id = $1
             WHERE pli.product_id = $2
               AND NOT EXISTS (SELECT 1 FROM price_list_items x
                               WHERE x.price_list_id = pli.price_list_id AND x.product_id = $1)",
        )
        .bind(keep).bind(dup).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM price_list_items WHERE product_id = $1").bind(dup).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE order_items oi SET product_id = $1
             WHERE oi.product_id = $2
               AND NOT EXISTS (SELECT 1 FROM order_items x
                               WHERE x.order_id = oi.order_id AND x.product_id = $1)",
        )
        .bind(keep).bind(dup).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM order_items WHERE product_id = $1").bind(dup).execute(&mut *tx).await?;
        sqlx::query("UPDATE invoice_items SET product_id = $1 WHERE product_id = $2")
            .bind(keep).bind(dup).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM products WHERE id = $1").bind(dup).execute(&mut *tx).await?;
    }

    sqlx::query("DELETE FROM brands WHERE id = $1").bind(f.source_id).execute(&mut *tx).await?;
    tx.commit().await?;
    tracing::info!(source = f.source_id, target = f.target_id, deduped = dups.len(), "brands merged");
    Ok(Redirect::to("/admin"))
}

// ---------- companies ----------

#[derive(Deserialize)]
pub struct CompanyForm {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub id: Option<i64>,
    pub name: String,
    pub oib: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub iban: String,
    #[serde(default)]
    pub vat_liable: bool,
    pub fiscal_env: String,
}

pub async fn save_company(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<CompanyForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    let oib = f.oib.trim();
    if oib.len() != 11 || !oib.chars().all(|c| c.is_ascii_digit()) {
        return Err(AppError::Bad("OIB mora imati 11 znamenki.".into()));
    }
    if !matches!(f.fiscal_env.as_str(), "test" | "production" | "disabled") {
        return Err(AppError::Bad("Nepoznato fiskalno okruženje.".into()));
    }
    match f.id {
        Some(id) => {
            let updated = sqlx::query(
                "UPDATE companies SET name=$3, oib=$4, address=$5, city=$6, iban=$7, vat_liable=$8, fiscal_env=$9
                 WHERE id=$1 AND ($2 OR brand_id = $10)",
            )
            .bind(id)
            .bind(s.role == Role::Admin)
            .bind(f.name.trim())
            .bind(oib)
            .bind(f.address.trim())
            .bind(f.city.trim())
            .bind(f.iban.trim())
            .bind(f.vat_liable)
            .bind(&f.fiscal_env)
            .bind(s.brand_id)
            .execute(&state.pool)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(AppError::NotFound);
            }
        }
        None => {
            // New legal entity joins the session's brand (owner) or gets a
            // fresh brand of its own (global admin — merge later if needed).
            let brand_id = if s.role == Role::Admin {
                let (b,): (i64,) = sqlx::query_as("INSERT INTO brands (name) VALUES ($1) RETURNING id")
                    .bind(f.name.trim())
                    .fetch_one(&state.pool)
                    .await?;
                b
            } else {
                s.brand_id
            };
            sqlx::query(
                "INSERT INTO companies (brand_id, name, oib, address, city, iban, vat_liable, fiscal_env)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(brand_id)
            .bind(f.name.trim())
            .bind(oib)
            .bind(f.address.trim())
            .bind(f.city.trim())
            .bind(f.iban.trim())
            .bind(f.vat_liable)
            .bind(&f.fiscal_env)
            .execute(&state.pool)
            .await?;
        }
    }
    Ok(Redirect::to("/admin"))
}

/// PKCS#12 (FINA) fiscal certificate upload for a company.
pub async fn upload_cert(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    let owned: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM companies WHERE id = $1 AND ($2 OR brand_id = $3)",
    )
    .bind(id)
    .bind(s.role == Role::Admin)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    if owned.is_none() {
        return Err(AppError::Forbidden);
    }
    let mut p12: Option<Vec<u8>> = None;
    let mut pass: Option<String> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::Bad(format!("upload: {e}")))?
    {
        match field.name().unwrap_or("") {
            "cert" => p12 = Some(field.bytes().await.map_err(|e| AppError::Bad(e.to_string()))?.to_vec()),
            "password" => pass = Some(field.text().await.map_err(|e| AppError::Bad(e.to_string()))?),
            _ => {}
        }
    }
    let (Some(p12), Some(pass)) = (p12, pass) else {
        return Err(AppError::Bad("Nedostaje datoteka ili lozinka.".into()));
    };
    let parsed = openssl::pkcs12::Pkcs12::from_der(&p12)
        .and_then(|p| p.parse2(&pass))
        .map_err(|_| AppError::Bad("Certifikat se ne može otvoriti s tom lozinkom.".into()))?;
    if parsed.pkey.is_none() || parsed.cert.is_none() {
        return Err(AppError::Bad("Datoteka ne sadrži privatni ključ i certifikat.".into()));
    }
    sqlx::query("UPDATE companies SET fiscal_cert_p12 = $2, fiscal_cert_pass = $3 WHERE id = $1")
        .bind(id)
        .bind(&p12)
        .bind(&pass)
        .execute(&state.pool)
        .await?;
    Ok(Redirect::to("/admin"))
}

// ---------- offices / registers ----------

#[derive(Deserialize)]
pub struct OfficeForm {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub id: Option<i64>,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub company_id: Option<i64>,
    pub name: String,
    pub premises_code: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub city: String,
}

pub async fn save_office(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<OfficeForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    let company_id = f.company_id.unwrap_or(s.company_id);
    // The target company must be in reach (brand, or anything for admin).
    let ok: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM companies WHERE id = $1 AND ($2 OR brand_id = $3)",
    )
    .bind(company_id)
    .bind(s.role == Role::Admin)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    if ok.is_none() {
        return Err(AppError::NotFound);
    }
    if f.premises_code.trim().is_empty() {
        return Err(AppError::Bad("Oznaka poslovnog prostora je obavezna (fiskalizacija).".into()));
    }
    match f.id {
        Some(id) => {
            sqlx::query(
                "UPDATE offices SET name=$3, premises_code=$4, address=$5, city=$6
                 WHERE id=$1 AND company_id=$2",
            )
            .bind(id)
            .bind(company_id)
            .bind(f.name.trim())
            .bind(f.premises_code.trim())
            .bind(f.address.trim())
            .bind(f.city.trim())
            .execute(&state.pool)
            .await?;
        }
        None => {
            let (office_id,): (i64,) = sqlx::query_as(
                "INSERT INTO offices (company_id, name, premises_code, address, city)
                 VALUES ($1,$2,$3,$4,$5) RETURNING id",
            )
            .bind(company_id)
            .bind(f.name.trim())
            .bind(f.premises_code.trim())
            .bind(f.address.trim())
            .bind(f.city.trim())
            .fetch_one(&state.pool)
            .await?;
            sqlx::query("INSERT INTO registers (office_id, name, device_code) VALUES ($1, 'Blagajna 1', 1)")
                .bind(office_id)
                .execute(&state.pool)
                .await?;
        }
    }
    Ok(Redirect::to("/admin"))
}

#[derive(Deserialize)]
pub struct RegisterForm {
    pub office_id: i64,
    pub name: String,
    pub device_code: i32,
}

pub async fn save_register(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<RegisterForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    let ok: Option<(i64,)> = sqlx::query_as(
        "SELECT o.id FROM offices o JOIN companies c ON c.id = o.company_id
         WHERE o.id = $1 AND ($2 OR c.brand_id = $3)",
    )
    .bind(f.office_id)
    .bind(s.role == Role::Admin)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    if ok.is_none() {
        return Err(AppError::NotFound);
    }
    sqlx::query(
        "INSERT INTO registers (office_id, name, device_code) VALUES ($1,$2,$3)
         ON CONFLICT (office_id, device_code) DO UPDATE SET name = $2",
    )
    .bind(f.office_id)
    .bind(f.name.trim())
    .bind(f.device_code)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to("/admin"))
}

// ---------- users ----------

#[derive(Deserialize)]
pub struct UserForm {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub id: Option<i64>,
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// Optional short PIN for fast operator switching on the POS.
    #[serde(default)]
    pub pin: String,
    pub display_name: String,
    #[serde(default)]
    pub oib: String,
    pub role: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub office_id: Option<i64>,
    #[serde(default = "default_true")]
    pub active: bool,
}
fn default_true() -> bool { true }

pub async fn save_user(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<UserForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    let role = match f.role.as_str() {
        "owner" => Role::Owner,
        "manager" => Role::Manager,
        "cashier" => Role::Cashier,
        "accountant" => Role::Accountant,
        "admin" if s.role == Role::Admin => Role::Admin,
        _ => return Err(AppError::Bad("Nepoznata uloga.".into())),
    };
    let oib = f.oib.trim();
    if !oib.is_empty() && (oib.len() != 11 || !oib.chars().all(|c| c.is_ascii_digit())) {
        return Err(AppError::Bad("OIB operatera mora imati 11 znamenki.".into()));
    }
    let pin = f.pin.trim();
    if !pin.is_empty() && (pin.len() < 4 || pin.len() > 8 || !pin.chars().all(|c| c.is_ascii_digit())) {
        return Err(AppError::Bad("PIN mora imati 4–8 znamenki.".into()));
    }
    let oib_opt = if oib.is_empty() { None } else { Some(oib) };
    let brand_id = if role == Role::Admin { None } else { Some(s.brand_id) };

    match f.id {
        Some(id) => {
            sqlx::query(
                "UPDATE users SET display_name=$3, oib=$4, role=$5, office_id=$6, active=$7
                 WHERE id=$1 AND ($2 OR brand_id = $8)",
            )
            .bind(id)
            .bind(s.role == Role::Admin)
            .bind(f.display_name.trim())
            .bind(oib_opt)
            .bind(role)
            .bind(f.office_id)
            .bind(f.active)
            .bind(s.brand_id)
            .execute(&state.pool)
            .await?;
            if !f.password.trim().is_empty() {
                let hash = hash_password(f.password.trim())?;
                sqlx::query("UPDATE users SET password_hash=$2 WHERE id=$1 AND ($3 OR brand_id=$4)")
                    .bind(id)
                    .bind(hash)
                    .bind(s.role == Role::Admin)
                    .bind(s.brand_id)
                    .execute(&state.pool)
                    .await?;
            }
            if !pin.is_empty() {
                let hash = hash_password(pin)?;
                sqlx::query("UPDATE users SET pin_hash=$2 WHERE id=$1 AND ($3 OR brand_id=$4)")
                    .bind(id)
                    .bind(hash)
                    .bind(s.role == Role::Admin)
                    .bind(s.brand_id)
                    .execute(&state.pool)
                    .await?;
            }
        }
        None => {
            if f.username.trim().is_empty() || f.password.trim().len() < 8 {
                return Err(AppError::Bad("Korisničko ime i lozinka (min. 8 znakova) su obavezni.".into()));
            }
            let hash = hash_password(f.password.trim())?;
            let pin_hash = if pin.is_empty() { None } else { Some(hash_password(pin)?) };
            sqlx::query(
                "INSERT INTO users (brand_id, username, password_hash, pin_hash, display_name, oib, role, office_id)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(brand_id)
            .bind(f.username.trim())
            .bind(hash)
            .bind(pin_hash)
            .bind(f.display_name.trim())
            .bind(oib_opt)
            .bind(role)
            .bind(f.office_id)
            .execute(&state.pool)
            .await?;
        }
    }
    Ok(Redirect::to("/admin"))
}
