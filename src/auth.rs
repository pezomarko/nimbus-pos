use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::AppState;

pub const COOKIE: &str = "nimbus_auth";
const TOKEN_HOURS: i64 = 13; // covers a full shift; stateless, so no server-side session

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "user_role", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,      // cross-company superuser
    Owner,      // company owner: everything within the company
    Manager,    // office management, pricing, ordering
    Cashier,    // POS + own register state
    Accountant, // read-only reports
}

impl Role {
    pub fn label(&self) -> &'static str {
        match self {
            Role::Admin => "Administrator",
            Role::Owner => "Vlasnik",
            Role::Manager => "Voditelj",
            Role::Cashier => "Blagajnik",
            Role::Accountant => "Računovođa",
        }
    }
    /// Wire value as used in forms and the DB enum.
    pub fn value(&self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Owner => "owner",
            Role::Manager => "manager",
            Role::Cashier => "cashier",
            Role::Accountant => "accountant",
        }
    }
    pub fn can_manage_catalog(&self) -> bool {
        matches!(self, Role::Admin | Role::Owner | Role::Manager)
    }
    pub fn can_view_reports(&self) -> bool {
        matches!(self, Role::Admin | Role::Owner | Role::Manager | Role::Accountant)
    }
    pub fn can_admin_company(&self) -> bool {
        matches!(self, Role::Admin | Role::Owner)
    }
    pub fn can_sell(&self) -> bool {
        matches!(self, Role::Admin | Role::Owner | Role::Manager | Role::Cashier)
    }
}

/// The authenticated session — everything needed per-request without a DB hit.
/// brand = the business (shared catalog/prices/staff/customers);
/// company = the legal entity of the current office (invoice issuer).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub sub: i64,        // user id
    pub name: String,
    pub role: Role,
    pub brand_id: i64,
    pub brand_name: String,
    pub company_id: i64,
    pub company_name: String,
    pub office_id: i64,
    pub office_name: String,
    pub register_id: i64,
    pub oib: Option<String>, // operator OIB for fiscalization
    /// Avatar palette index (`.av-N`); `default` keeps pre-avatar cookies valid.
    #[serde(default)]
    pub avatar_tone: u8,
    pub exp: i64,
}

/// Eleven digits — the shape fiskalizacija accepts for an operator OIB.
pub fn is_oib(v: &str) -> bool {
    v.len() == 11 && v.bytes().all(|b| b.is_ascii_digit())
}

impl Session {
    pub fn require(&self, ok: bool) -> Result<(), AppError> {
        if ok { Ok(()) } else { Err(AppError::Forbidden) }
    }

    /// The operator's OIB as fiskalizacija needs it (`OibOper`, 11 digits).
    /// `None` = this session must not issue receipts; there is deliberately
    /// no fallback to the company OIB.
    pub fn fiscal_oib(&self) -> Option<String> {
        self.oib.as_deref().map(str::trim).filter(|o| is_oib(o)).map(str::to_string)
    }

    /// The operator OIB, or the error every receipt-issuing path returns.
    pub fn require_fiscal_oib(&self) -> Result<String, AppError> {
        self.fiscal_oib().ok_or_else(|| {
            AppError::Bad(format!(
                "Operater {} nema OIB — račun se ne može izdati (fiskalizacija traži OIB operatera). \
                 Upišite OIB u Postavke → Korisnici ili odaberite drugog operatera.",
                self.name
            ))
        })
    }

    /// Avatar initials of the signed-in operator (templates: `s.initials()`).
    pub fn initials(&self) -> String {
        crate::avatar::initials(&self.name)
    }

    /// "Ana K." — for tight spots like the POS cart header.
    pub fn short_name(&self) -> String {
        crate::avatar::short_name(&self.name)
    }
}

impl FromRequestParts<AppState> for Session {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        let token = jar.get(COOKIE).map(|c| c.value().to_string()).ok_or(AppError::Unauthorized)?;
        decode::<Session>(
            &token,
            &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
            &Validation::default(),
        )
        .map(|d| d.claims)
        .map_err(|_| AppError::Unauthorized)
    }
}

pub fn issue_cookie(state: &AppState, mut session: Session) -> Result<Cookie<'static>, AppError> {
    session.exp = (chrono::Utc::now() + chrono::Duration::hours(TOKEN_HOURS)).timestamp();
    let token = encode(
        &Header::default(),
        &session,
        &EncodingKey::from_secret(state.config.jwt_secret.as_bytes()),
    )
    .map_err(|e| AppError::Bad(e.to_string()))?;
    let mut cookie = Cookie::new(COOKIE, token);
    cookie.set_path("/");
    cookie.set_http_only(true);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_max_age(time_dur(TOKEN_HOURS));
    Ok(cookie)
}

fn time_dur(hours: i64) -> time::Duration {
    time::Duration::hours(hours)
}

pub fn clear_cookie() -> Cookie<'static> {
    let mut cookie = Cookie::new(COOKIE, "");
    cookie.set_path("/");
    cookie.set_max_age(time::Duration::seconds(0));
    cookie
}

pub fn hash_password(plain: &str) -> Result<String, AppError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(plain.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AppError::Bad(e.to_string()))
}

pub fn verify_password(plain: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| Argon2::default().verify_password(plain.as_bytes(), &parsed).is_ok())
        .unwrap_or(false)
}
