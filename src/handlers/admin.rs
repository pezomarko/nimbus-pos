use askama::Template;
use axum::extract::{Multipart, Path, State};
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use serde::Deserialize;
use sqlx::PgPool;

use crate::auth::{hash_password, Role, Session};
use crate::error::{AppError, AppResult};
use crate::AppState;

/// First-run bootstrap: if there are no users at all, create admin/admin
/// (must be changed immediately — flagged in the log and on the admin page).
pub async fn ensure_bootstrap_admin(pool: &PgPool) -> Result<(), sqlx::Error> {
    // Login always resolves a company/office/register context, so a fresh
    // install needs a starter set of all three or nobody can log in.
    let (companies,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM companies").fetch_one(pool).await?;
    if companies == 0 {
        let (cid,): (i64,) = sqlx::query_as(
            "INSERT INTO companies (name, oib, fiscal_env) VALUES ('Moja tvrtka', '00000000000', 'disabled') RETURNING id",
        )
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
    pub vat: bool,
    pub fiscal_env: String,
    pub has_cert: bool,
}

#[derive(Template)]
#[template(path = "pages/admin.html")]
struct AdminPage {
    s: Session,
    active: &'static str,
    companies: Vec<CompanyRow>,
    offices: Vec<(i64, String, String, i64)>,          // id, name, premises, company
    registers: Vec<(i64, String, i32, String)>,        // id, name, device, office name
    users: Vec<(i64, String, String, &'static str, String, bool)>, // id, username, display, role, office, active
    is_global_admin: bool,
}

pub async fn overview(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_admin_company())?;
    let global = s.role == Role::Admin;

    let companies: Vec<(i64, String, String, bool, String, bool)> = sqlx::query_as(
        "SELECT id, name, oib, vat_liable, fiscal_env, (fiscal_cert_p12 IS NOT NULL)
         FROM companies WHERE $1 OR id = $2 ORDER BY id",
    )
    .bind(global)
    .bind(s.company_id)
    .fetch_all(&state.pool)
    .await?;

    let offices: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT id, name, premises_code, company_id FROM offices
         WHERE $1 OR company_id = $2 ORDER BY company_id, id",
    )
    .bind(global)
    .bind(s.company_id)
    .fetch_all(&state.pool)
    .await?;

    let registers: Vec<(i64, String, i32, String)> = sqlx::query_as(
        "SELECT r.id, r.name, r.device_code, o.name FROM registers r
         JOIN offices o ON o.id = r.office_id
         WHERE $1 OR o.company_id = $2 ORDER BY o.id, r.device_code",
    )
    .bind(global)
    .bind(s.company_id)
    .fetch_all(&state.pool)
    .await?;

    let users: Vec<(i64, String, String, Role, Option<String>, bool)> = sqlx::query_as(
        "SELECT u.id, u.username, u.display_name, u.role, o.name, u.active
         FROM users u LEFT JOIN offices o ON o.id = u.office_id
         WHERE $1 OR u.company_id = $2 ORDER BY u.id",
    )
    .bind(global)
    .bind(s.company_id)
    .fetch_all(&state.pool)
    .await?;

    super::html(AdminPage {
        s,
        active: "admin",
        companies: companies
            .into_iter()
            .map(|(id, name, oib, vat, env, cert)| CompanyRow {
                id,
                name,
                oib: oib.trim().to_string(),
                vat,
                fiscal_env: env,
                has_cert: cert,
            })
            .collect(),
        offices,
        registers,
        users: users
            .into_iter()
            .map(|(id, un, dn, role, office, active)| {
                (id, un, dn, role.label(), office.unwrap_or_default(), active)
            })
            .collect(),
        is_global_admin: global,
    })
}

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
            // Owners can edit only their own company; global admin any.
            if s.role != Role::Admin && id != s.company_id {
                return Err(AppError::Forbidden);
            }
            sqlx::query(
                "UPDATE companies SET name=$2, oib=$3, address=$4, city=$5, iban=$6, vat_liable=$7, fiscal_env=$8 WHERE id=$1",
            )
            .bind(id)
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
        None => {
            s.require(s.role == Role::Admin)?;
            sqlx::query(
                "INSERT INTO companies (name, oib, address, city, iban, vat_liable, fiscal_env)
                 VALUES ($1,$2,$3,$4,$5,$6,$7)",
            )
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
    if s.role != Role::Admin && id != s.company_id {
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
    // Validate before storing: it must open and contain a key + cert.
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
    let company_id = match (s.role, f.company_id) {
        (Role::Admin, Some(cid)) => cid,
        _ => s.company_id,
    };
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
            // Every office needs at least one register to sell.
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
    // The office must be in reach.
    let ok: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM offices WHERE id = $1 AND ($2 OR company_id = $3)",
    )
    .bind(f.office_id)
    .bind(s.role == Role::Admin)
    .bind(s.company_id)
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
    let company_id = if role == Role::Admin { None } else { Some(s.company_id) };

    match f.id {
        Some(id) => {
            sqlx::query(
                "UPDATE users SET display_name=$3, oib=$4, role=$5, office_id=$6, active=$7
                 WHERE id=$1 AND ($2 OR company_id = $8)",
            )
            .bind(id)
            .bind(s.role == Role::Admin)
            .bind(f.display_name.trim())
            .bind(oib_opt)
            .bind(role)
            .bind(f.office_id)
            .bind(f.active)
            .bind(s.company_id)
            .execute(&state.pool)
            .await?;
            if !f.password.trim().is_empty() {
                let hash = hash_password(f.password.trim())?;
                sqlx::query("UPDATE users SET password_hash=$2 WHERE id=$1 AND ($3 OR company_id=$4)")
                    .bind(id)
                    .bind(hash)
                    .bind(s.role == Role::Admin)
                    .bind(s.company_id)
                    .execute(&state.pool)
                    .await?;
            }
        }
        None => {
            if f.username.trim().is_empty() || f.password.trim().len() < 8 {
                return Err(AppError::Bad("Korisničko ime i lozinka (min. 8 znakova) su obavezni.".into()));
            }
            let hash = hash_password(f.password.trim())?;
            sqlx::query(
                "INSERT INTO users (company_id, username, password_hash, display_name, oib, role, office_id)
                 VALUES ($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(company_id)
            .bind(f.username.trim())
            .bind(hash)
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
