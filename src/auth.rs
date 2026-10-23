use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::header::SET_COOKIE;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::Response;
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::AppState;

pub const COOKIE: &str = "nimbus_auth";
/// Sessions are effectively indefinite (Pezo, 13.9.2026: tablets must not log
/// out every morning). Revocation is per request instead: the extractor checks
/// that the signed-in account and the current operator are still active and
/// that the account's `session_epoch` has not moved (bumped on password change).
const TOKEN_HOURS: i64 = 24 * 365 * 10;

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
    /// Privilege rank — higher means more rights. Used so that "Tko prodaje?"
    /// can never hand a session a role above the account that logged in.
    pub fn rank(&self) -> u8 {
        match self {
            Role::Admin => 4,
            Role::Owner => 3,
            Role::Manager => 2,
            Role::Cashier => 1,
            Role::Accountant => 0,
        }
    }
    /// Selling roles that a login with this role may switch to as operator:
    /// the same rank or below, never up (an admin is reachable only through
    /// the admin's own login).
    pub fn switchable_roles(&self) -> Vec<Role> {
        [Role::Admin, Role::Owner, Role::Manager, Role::Cashier]
            .into_iter()
            .filter(|r| r.rank() <= self.rank())
            .collect()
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
    /// The account that authenticated (a salon login, an admin…); `sub` may
    /// be a switched-in operator. 0 = same as `sub` (pre-field cookies).
    #[serde(default)]
    pub login_sub: i64,
    /// Role of the account that authenticated; the operator switch can only
    /// go to this rank or below. `None` = pre-field cookies (use `role`).
    #[serde(default)]
    pub login_role: Option<Role>,
    /// Set when the signed-in account is a cashier with a home office (the
    /// salon logins): the session can never move to another office, and a
    /// switched-in operator never lifts it above cashier rights. Receipts
    /// issued from salon A's tablet are always salon A's.
    #[serde(default)]
    pub office_locked: bool,
    /// `users.session_epoch` of the signed-in account at login time.
    #[serde(default)]
    pub epoch: i32,
    pub exp: i64,
    /// Per-request, never in the cookie: the page is framed by the booking
    /// app (`Sec-Fetch-Dest: iframe` or `?embed=1`), so the shell renders
    /// without its own sidebar / tab bar (23.10.2026, kasa.html in booking).
    #[serde(skip)]
    pub embedded: bool,
}

/// Eleven digits — the shape fiskalizacija accepts for an operator OIB.
pub fn is_oib(v: &str) -> bool {
    v.len() == 11 && v.bytes().all(|b| b.is_ascii_digit())
}

impl Session {
    pub fn require(&self, ok: bool) -> Result<(), AppError> {
        if ok { Ok(()) } else { Err(AppError::Forbidden) }
    }

    /// Id of the account that logged in (see `login_sub`).
    pub fn login_id(&self) -> i64 {
        if self.login_sub == 0 { self.sub } else { self.login_sub }
    }

    /// Role of the account that logged in (see `login_role`).
    pub fn login_role(&self) -> Role {
        self.login_role.unwrap_or(self.role)
    }

    /// The role a switched-in operator gets on this session: a locked (salon)
    /// session stays at cashier rights whoever is selling.
    pub fn effective_role(&self, operator_role: Role) -> Role {
        if self.office_locked { Role::Cashier } else { operator_role }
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
        // A plain page GET without a session remembers where it was going.
        let unauthorized = || {
            let page = parts.method == axum::http::Method::GET
                && !parts.headers.contains_key("hx-request")
                && !parts.uri.path().starts_with("/rest")
                && !parts.uri.path().starts_with("/api");
            match parts.uri.path_and_query() {
                Some(pq) if page && pq.as_str() != "/" => AppError::Login(pq.as_str().to_string()),
                _ => AppError::Unauthorized,
            }
        };
        let token = jar.get(COOKIE).map(|c| c.value().to_string()).ok_or_else(unauthorized)?;
        let mut s = decode::<Session>(
            &token,
            &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
            &Validation::default(),
        )
        .map(|d| d.claims)
        .map_err(|_| unauthorized())?;
        // Long-lived cookies need a live check: both the signed-in account and
        // the current operator must still be active, and the account's epoch
        // must match (a password change signs every device of it out).
        let login_id = s.login_id();
        let rows: Vec<(i64, bool, i32)> =
            sqlx::query_as("SELECT id, active, session_epoch FROM users WHERE id = ANY($1)")
                .bind(vec![s.sub, login_id])
                .fetch_all(&state.pool)
                .await
                .map_err(|_| AppError::Unauthorized)?;
        let ok = |id: i64| rows.iter().find(|r| r.0 == id).is_some_and(|r| r.1);
        let epoch_ok = rows.iter().find(|r| r.0 == login_id).is_some_and(|r| r.2 == s.epoch);
        if !(ok(s.sub) && ok(login_id) && epoch_ok) {
            return Err(unauthorized());
        }
        // A register can be retired while a tablet stays signed in (13.9.2026:
        // the salons went back to Blagajna 4 to continue the wshp numbering).
        // Sell on the office's active register, never on a retired one.
        let reg: Option<(i64,)> = sqlx::query_as(
            "SELECT r.id FROM registers r
             WHERE r.office_id = $2 AND r.active
             ORDER BY (r.id = $1) DESC, r.device_code
             LIMIT 1",
        )
        .bind(s.register_id)
        .bind(s.office_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|_| AppError::Unauthorized)?;
        if let Some((rid,)) = reg {
            s.register_id = rid;
        }
        s.embedded = parts
            .headers
            .get("sec-fetch-dest")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("iframe"))
            || parts
                .uri
                .query()
                .is_some_and(|q| q.split('&').any(|kv| kv == "embed=1"));
        Ok(s)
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

/// Sliding refresh (router middleware): a request that carries a valid
/// cookie with less than half of `TOKEN_HOURS` left gets a fresh cookie on
/// the response, unless the handler set one itself (login, logout, switch).
/// This turns the old short-lived cookies into indefinite sessions on their
/// next request instead of forcing one more login. Revocation is unaffected:
/// the re-issued claims keep `sub`/`login_sub`/`epoch`, so the per-request
/// DB check in the extractor still applies to them.
pub async fn refresh_cookie(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let token = CookieJar::from_headers(req.headers()).get(COOKIE).map(|c| c.value().to_string());
    let mut resp = next.run(req).await;
    let Some(token) = token else { return resp };
    // Errors, the handler's own cookies (login/logout/switch) and the
    // extractor's "not signed in" redirect (a revoked cookie) never refresh.
    let to_login = resp
        .headers()
        .get(axum::http::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|l| l.starts_with("/login"));
    if resp.status().is_client_error() || resp.status().is_server_error() || to_login || resp.headers().contains_key(SET_COOKIE) {
        return resp;
    }
    let Ok(data) = decode::<Session>(
        &token,
        &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
        &Validation::default(),
    ) else {
        return resp;
    };
    let remaining = data.claims.exp - chrono::Utc::now().timestamp();
    if remaining >= TOKEN_HOURS * 3600 / 2 {
        return resp;
    }
    if let Ok(cookie) = issue_cookie(&state, data.claims) {
        if let Ok(v) = cookie.to_string().parse() {
            resp.headers_mut().append(SET_COOKIE, v);
        }
    }
    resp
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
