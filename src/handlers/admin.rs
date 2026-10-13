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
    /// "" = no cert / unknown; otherwise "24.07.2031."
    pub cert_expiry: String,
    /// Cert expires within 30 days (or already has).
    pub cert_expiring: bool,
    pub address: String,
    pub city: String,
    pub iban: String,
    /// Form prefill: "" when zero, otherwise "5.000,00"-free plain "5000,00".
    pub cash_max: String,
    pub einvoice_auto: bool,
    pub pdf_payment_slip: bool,
    pub phone: String,
}

pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub name: String,
    pub role_value: &'static str,
    pub role_label: &'static str,
    pub oib: String,
    /// Home office id as string for the form prefill; "" = all offices.
    pub office_id: String,
    pub office: String,
    pub active: bool,
    pub initials: String,
    pub tone: u8,
}

#[derive(Template)]
#[template(path = "pages/admin.html")]
struct AdminPage {
    s: Session,
    active: &'static str,
    brands: Vec<(i64, String, i64)>, // id, name, companies
    companies: Vec<CompanyRow>,
    offices: Vec<(i64, String, String, i64, bool, bool, bool)>, // .., pos_sort_alpha, is_warehouse, register_manual
    registers: Vec<(i64, String, i32, String, String, String)>, // .., printer_mode, printer_addr
    users: Vec<UserRow>,
    is_global_admin: bool,
    /// Poklon bon programme settings (partials/admin_vouchers.html).
    vouchers_html: String,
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

    let companies = fetch_company_rows(&state, global, s.brand_id).await?;

    let offices = fetch_offices_admin(&state, global, s.brand_id).await?;

    let registers: Vec<(i64, String, i32, String, String, String)> = sqlx::query_as(
        "SELECT r.id, r.name, r.device_code, o.name, r.printer_mode, COALESCE(r.printer_addr, '')
         FROM registers r
         JOIN offices o ON o.id = r.office_id
         JOIN companies c ON c.id = o.company_id
         WHERE $1 OR c.brand_id = $2 ORDER BY o.id, r.device_code",
    )
    .bind(global)
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;

    let users = fetch_user_rows(&state, global, s.brand_id).await?;

    let vouchers_html = super::vouchers::admin_card(&state, s.brand_id).await?;
    super::html(AdminPage {
        s,
        active: "admin",
        brands,
        companies,
        offices,
        registers,
        users,
        is_global_admin: global,
        vouchers_html,
    })
}

type CompanyTuple = (
    i64, String, String, String, bool, String, bool,
    Option<chrono::DateTime<chrono::Utc>>,
    String, String, String, rust_decimal::Decimal, bool, bool, String,
);

async fn fetch_company_rows(state: &AppState, global: bool, brand_id: i64) -> AppResult<Vec<CompanyRow>> {
    let rows: Vec<CompanyTuple> = sqlx::query_as(
        "SELECT c.id, c.name, c.oib, b.name, c.vat_liable, c.fiscal_env, (c.fiscal_cert_p12 IS NOT NULL),
                c.fiscal_cert_not_after, c.address, c.city, COALESCE(c.iban, ''), c.cash_max, c.einvoice_auto,
                c.pdf_payment_slip, c.phone
         FROM companies c JOIN brands b ON b.id = c.brand_id
         WHERE $1 OR c.brand_id = $2 ORDER BY c.id",
    )
    .bind(global)
    .bind(brand_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, oib, brand, vat, env, cert, not_after, address, city, iban, cash_max, einvoice_auto, pdf_payment_slip, phone)| CompanyRow {
            id,
            name,
            oib: oib.trim().to_string(),
            brand,
            vat,
            fiscal_env: env,
            has_cert: cert,
            cert_expiry: not_after
                .map(|t| t.with_timezone(&chrono_tz::Europe::Zagreb).format("%d.%m.%Y.").to_string())
                .unwrap_or_default(),
            cert_expiring: not_after
                .map(|t| t < chrono::Utc::now() + chrono::Duration::days(30))
                .unwrap_or(false),
            address,
            city,
            iban,
            cash_max: if cash_max.is_zero() {
                String::new()
            } else {
                cash_max.normalize().to_string().replace('.', ",")
            },
            einvoice_auto,
            pdf_payment_slip,
            phone,
        })
        .collect())
}

#[derive(Template)]
#[template(path = "partials/admin_companies.html")]
struct CompaniesCard {
    companies: Vec<CompanyRow>,
}

/// The companies card fragment — swapped in place by htmx so the (long) admin
/// page keeps its scroll position on cert upload / fiscal toggles / edits.
async fn companies_card_html(state: &AppState, s: &Session) -> AppResult<Html<String>> {
    let global = s.role == Role::Admin;
    super::html(CompaniesCard {
        companies: fetch_company_rows(state, global, s.brand_id).await?,
    })
}

async fn fetch_offices_admin(
    state: &AppState,
    global: bool,
    brand_id: i64,
) -> AppResult<Vec<(i64, String, String, i64, bool, bool, bool)>> {
    Ok(sqlx::query_as(
        "SELECT o.id, o.name, o.premises_code, o.company_id, o.pos_sort_alpha, o.is_warehouse,
                o.register_manual FROM offices o
         JOIN companies c ON c.id = o.company_id
         WHERE $1 OR c.brand_id = $2 ORDER BY o.company_id, o.id",
    )
    .bind(global)
    .bind(brand_id)
    .fetch_all(&state.pool)
    .await?)
}

async fn fetch_user_rows(state: &AppState, global: bool, brand_id: i64) -> AppResult<Vec<UserRow>> {
    let rows: Vec<(i64, String, String, Role, String, Option<i64>, Option<String>, bool, i16)> =
        sqlx::query_as(
            "SELECT u.id, u.username, u.display_name, u.role, COALESCE(u.oib, ''), u.office_id,
                    o.name, u.active, u.avatar_tone
             FROM users u LEFT JOIN offices o ON o.id = u.office_id
             WHERE $1 OR u.brand_id = $2
             ORDER BY u.active DESC, u.display_name",
        )
        .bind(global)
        .bind(brand_id)
        .fetch_all(&state.pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, un, dn, role, oib, office_id, office, active, tone)| UserRow {
            initials: crate::avatar::initials(&dn),
            tone: crate::avatar::tone(tone),
            id,
            username: un,
            name: dn,
            role_value: role.value(),
            role_label: role.label(),
            oib: oib.trim().to_string(),
            office_id: office_id.map(|v| v.to_string()).unwrap_or_default(),
            office: office.unwrap_or_default(),
            active,
        })
        .collect())
}

#[derive(Template)]
#[template(path = "partials/admin_users.html")]
struct UsersCard {
    users: Vec<UserRow>,
    offices: Vec<(i64, String, String, i64, bool, bool, bool)>,
    is_global_admin: bool,
}

/// The users card fragment — swapped in place by htmx so the (long) admin
/// page keeps its scroll position on every user action.
async fn users_card_html(state: &AppState, s: &Session) -> AppResult<Html<String>> {
    let global = s.role == Role::Admin;
    super::html(UsersCard {
        users: fetch_user_rows(state, global, s.brand_id).await?,
        offices: fetch_offices_admin(state, global, s.brand_id).await?,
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
    Ok(Redirect::to("/admin#brands"))
}

#[derive(Deserialize)]
pub struct MergeForm {
    pub source_id: i64,
    pub target_id: i64,
}

/// Merge brand `source` into brand `target`: companies, users, customers and
/// pricelists move over; products move and are deduplicated by name
/// (references re-pointed). Admin-only, one transaction.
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
    Ok(Redirect::to("/admin#brands"))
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
    /// Blagajnički maksimum (0 = bez upozorenja).
    #[serde(default)]
    pub cash_max: String,
    /// Automatski šalji eRačun pri izdavanju B2B računa.
    #[serde(default)]
    pub einvoice_auto: bool,
    /// Uplatnica (HUB3A) na dnu PDF računa za transakcijske račune.
    #[serde(default)]
    pub pdf_payment_slip: bool,
    #[serde(default)]
    pub phone: String,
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
    let cash_max: rust_decimal::Decimal = match f.cash_max.trim() {
        "" => rust_decimal::Decimal::ZERO,
        v => v
            .replace(',', ".")
            .parse()
            .map_err(|_| AppError::Bad("Neispravan blagajnički maksimum.".into()))?,
    };
    match f.id {
        Some(id) => {
            // fiscal_env deliberately untouched: it changes only via the
            // per-row toggle (set_company_fiscal_env) with its cert guard.
            let updated = sqlx::query(
                "UPDATE companies SET name=$3, oib=$4, address=$5, city=$6, iban=$7, vat_liable=$8,
                        cash_max=$9, einvoice_auto=$10, pdf_payment_slip=$11, phone=$12
                 WHERE id=$1 AND ($2 OR brand_id = $12)",
            )
            .bind(id)
            .bind(s.role == Role::Admin)
            .bind(f.name.trim())
            .bind(oib)
            .bind(f.address.trim())
            .bind(f.city.trim())
            .bind(f.iban.trim())
            .bind(f.vat_liable)
            .bind(cash_max)
            .bind(f.einvoice_auto)
            .bind(f.pdf_payment_slip)
            .bind(f.phone.trim())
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
            // New companies start with fiscalization off (the DB default is
            // 'test' for legacy reasons); it's enabled per-row after the cert.
            sqlx::query(
                "INSERT INTO companies (brand_id, name, oib, address, city, iban, vat_liable, fiscal_env, cash_max, einvoice_auto, pdf_payment_slip, phone)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,'disabled',$8,$9,$10,$11)",
            )
            .bind(brand_id)
            .bind(f.name.trim())
            .bind(oib)
            .bind(f.address.trim())
            .bind(f.city.trim())
            .bind(f.iban.trim())
            .bind(f.vat_liable)
            .bind(cash_max)
            .bind(f.einvoice_auto)
            .bind(f.pdf_payment_slip)
            .bind(f.phone.trim())
            .execute(&state.pool)
            .await?;
        }
    }
    Ok((super::toast("Spremljeno."), companies_card_html(&state, &s).await?))
}

#[derive(Deserialize)]
pub struct FiscalEnvForm {
    pub fiscal_env: String,
}

/// One-tap per-row fiscalization toggle. Refuses to enable without an
/// uploaded certificate — otherwise receipts would silently go out
/// without ZKI/JIR (sale-time cert errors are tolerated by design).
pub async fn set_company_fiscal_env(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<FiscalEnvForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    if !matches!(f.fiscal_env.as_str(), "test" | "production" | "disabled") {
        return Err(AppError::Bad("Nepoznato fiskalno okruženje.".into()));
    }
    let row: Option<(bool,)> = sqlx::query_as(
        "SELECT (fiscal_cert_p12 IS NOT NULL) FROM companies WHERE id = $1 AND ($2 OR brand_id = $3)",
    )
    .bind(id)
    .bind(s.role == Role::Admin)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let Some((has_cert,)) = row else { return Err(AppError::Forbidden) };
    if f.fiscal_env != "disabled" && !has_cert {
        return Err(AppError::Bad(
            "Najprije učitajte FINA certifikat (.p12), zatim uključite fiskalizaciju.".into(),
        ));
    }
    sqlx::query("UPDATE companies SET fiscal_env = $2 WHERE id = $1")
        .bind(id)
        .bind(&f.fiscal_env)
        .execute(&state.pool)
        .await?;
    let msg = match f.fiscal_env.as_str() {
        "disabled" => "Fiskalizacija isključena.",
        "test" => "Fiskalizacija uključena — testno okruženje (cistest).",
        _ => "Fiskalizacija uključena — produkcija.",
    };
    Ok((super::toast(msg), companies_card_html(&state, &s).await?))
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
    let Some(cert) = &parsed.cert else {
        return Err(AppError::Bad("Datoteka ne sadrži privatni ključ i certifikat.".into()));
    };
    if parsed.pkey.is_none() {
        return Err(AppError::Bad("Datoteka ne sadrži privatni ključ i certifikat.".into()));
    }
    let not_after = cert_not_after(cert);
    sqlx::query(
        "UPDATE companies SET fiscal_cert_p12 = $2, fiscal_cert_pass = $3, fiscal_cert_not_after = $4 WHERE id = $1",
    )
    .bind(id)
    .bind(&p12)
    .bind(&pass)
    .bind(not_after)
    .execute(&state.pool)
    .await?;
    Ok((super::toast("Certifikat učitan."), companies_card_html(&state, &s).await?))
}

/// Certificate expiry as chrono, via the diff-from-now trick (Asn1Time has no
/// direct epoch accessor in openssl-rs).
fn cert_not_after(cert: &openssl::x509::X509) -> Option<chrono::DateTime<chrono::Utc>> {
    let now = openssl::asn1::Asn1Time::days_from_now(0).ok()?;
    let diff = now.diff(cert.not_after()).ok()?;
    Some(
        chrono::Utc::now()
            + chrono::Duration::days(diff.days as i64)
            + chrono::Duration::seconds(diff.secs as i64),
    )
}

/// One-time backfill: parse expiry for certificates uploaded before the
/// fiscal_cert_not_after column existed.
pub async fn backfill_cert_expiry(pool: &PgPool) {
    let rows: Vec<(i64, Vec<u8>, Option<String>)> = match sqlx::query_as(
        "SELECT id, fiscal_cert_p12, fiscal_cert_pass FROM companies
         WHERE fiscal_cert_p12 IS NOT NULL AND fiscal_cert_not_after IS NULL",
    )
    .fetch_all(pool)
    .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "cert expiry backfill query failed");
            return;
        }
    };
    for (id, p12, pass) in rows {
        let parsed = openssl::pkcs12::Pkcs12::from_der(&p12)
            .and_then(|p| p.parse2(pass.as_deref().unwrap_or("")));
        if let Ok(parsed) = parsed {
            if let Some(cert) = &parsed.cert {
                if let Some(t) = cert_not_after(cert) {
                    let _ = sqlx::query("UPDATE companies SET fiscal_cert_not_after = $2 WHERE id = $1")
                        .bind(id)
                        .bind(t)
                        .execute(pool)
                        .await;
                }
            }
        }
    }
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
    /// Centralno skladište: izvor internih narudžbi, bez POS prodaje.
    #[serde(default)]
    pub is_warehouse: bool,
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
                "UPDATE offices SET name=$3, premises_code=$4, address=$5, city=$6, is_warehouse=$7
                 WHERE id=$1 AND company_id=$2",
            )
            .bind(id)
            .bind(company_id)
            .bind(f.name.trim())
            .bind(f.premises_code.trim())
            .bind(f.address.trim())
            .bind(f.city.trim())
            .bind(f.is_warehouse)
            .execute(&state.pool)
            .await?;
        }
        None => {
            let (office_id,): (i64,) = sqlx::query_as(
                "INSERT INTO offices (company_id, name, premises_code, address, city, is_warehouse)
                 VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
            )
            .bind(company_id)
            .bind(f.name.trim())
            .bind(f.premises_code.trim())
            .bind(f.address.trim())
            .bind(f.city.trim())
            .bind(f.is_warehouse)
            .fetch_one(&state.pool)
            .await?;
            sqlx::query("INSERT INTO registers (office_id, name, device_code) VALUES ($1, 'Blagajna 1', 1)")
                .bind(office_id)
                .execute(&state.pool)
                .await?;
        }
    }
    Ok(Redirect::to("/admin#offices-card"))
}

#[derive(Deserialize)]
pub struct PosSortForm {
    #[serde(default)]
    pub pos_sort_alpha: bool,
}

#[derive(Deserialize)]
pub struct RegisterModeForm {
    #[serde(default)]
    pub register_manual: bool,
}

/// Per-office register mode: automatic daily cycle with a standing polog
/// (default) or the manual knjiženje journal.
pub async fn set_office_register_mode(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<RegisterModeForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    let updated = sqlx::query(
        "UPDATE offices o SET register_manual = $3
         FROM companies c WHERE c.id = o.company_id AND o.id = $1
           AND ($4 OR c.brand_id = $2)",
    )
    .bind(id)
    .bind(s.brand_id)
    .bind(f.register_manual)
    .bind(s.role == Role::Admin)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(Redirect::to("/admin#offices-card"))
}

/// Per-office POS grid ordering: most-used first (default) or alphabetical.
pub async fn set_office_pos_sort(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<PosSortForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    let updated = sqlx::query(
        "UPDATE offices o SET pos_sort_alpha = $3
         FROM companies c WHERE c.id = o.company_id AND o.id = $1
           AND ($4 OR c.brand_id = $2)",
    )
    .bind(id)
    .bind(s.brand_id)
    .bind(f.pos_sort_alpha)
    .bind(s.role == Role::Admin)
    .execute(&state.pool)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    Ok(Redirect::to("/admin#offices-card"))
}

/// Register identity only — printer settings live on the Pisač page
/// (`handlers::printer`), so re-saving a register never resets them.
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
    if f.name.trim().is_empty() {
        return Err(AppError::Bad("Upišite naziv blagajne.".into()));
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
    Ok(Redirect::to("/admin#registers-card"))
}

// ---------- users ----------

#[derive(Deserialize)]
pub struct UserForm {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub id: Option<i64>,
    pub username: String,
    #[serde(default)]
    pub password: String,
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
                // New password = every device signed in with this account is signed out.
                sqlx::query(
                    "UPDATE users SET password_hash=$2, session_epoch = session_epoch + 1
                     WHERE id=$1 AND ($3 OR brand_id=$4)",
                )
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
            // Avatar tone: least used among the active operators this user
            // will be listed next to (own office + floaters + admins, or the
            // whole brand for a floater); ties break toward the lowest index.
            sqlx::query(
                "INSERT INTO users (brand_id, username, password_hash, display_name, oib, role, office_id, avatar_tone)
                 SELECT $1, $2, $3, $4, $5, $6::user_role, $7, t.tone::smallint
                 FROM generate_series(0, $8 - 1) AS t(tone)
                 LEFT JOIN users u ON u.avatar_tone = t.tone AND u.active
                      AND (u.brand_id = $1 OR u.role = 'admin')
                      AND ($7::bigint IS NULL OR u.office_id IS NULL OR u.office_id = $7)
                 GROUP BY t.tone
                 ORDER BY COUNT(u.id), t.tone
                 LIMIT 1",
            )
            .bind(brand_id)
            .bind(f.username.trim())
            .bind(hash)
            .bind(f.display_name.trim())
            .bind(oib_opt)
            .bind(role)
            .bind(f.office_id)
            .bind(i32::from(crate::avatar::TONES))
            .execute(&state.pool)
            .await?;
        }
    }
    Ok((super::toast("Spremljeno."), users_card_html(&state, &s).await?))
}

/// One-tap activate/block from the users table.
pub async fn toggle_user(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_admin_company())?;
    if id == s.sub {
        return Err(AppError::Bad("Ne možete blokirati sami sebe.".into()));
    }
    sqlx::query("UPDATE users SET active = NOT active WHERE id = $1 AND ($2 OR brand_id = $3)")
        .bind(id)
        .bind(s.role == Role::Admin)
        .bind(s.brand_id)
        .execute(&state.pool)
        .await?;
    users_card_html(&state, &s).await
}
