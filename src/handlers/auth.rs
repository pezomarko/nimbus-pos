use askama::Template;
use axum::extract::{Query, State};
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::auth::{clear_cookie, issue_cookie, verify_password, Role, Session};
use crate::error::{AppError, AppResult};
use crate::AppState;

#[derive(Template)]
#[template(path = "pages/login.html")]
struct LoginPage {
    error: Option<String>,
    next: String,
}

#[derive(Deserialize)]
pub struct LoginQuery {
    #[serde(default)]
    next: String,
}

/// Only same-site paths may be a post-login destination (no open redirect).
fn safe_next(next: &str) -> Option<&str> {
    let n = next.trim();
    (n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/login") && !n.contains('\\')).then_some(n)
}

pub async fn login_page(Query(q): Query<LoginQuery>) -> AppResult<Html<String>> {
    super::html(LoginPage { error: None, next: safe_next(&q.next).unwrap_or("").to_string() })
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
    #[serde(default)]
    next: String,
}

pub async fn login(
    State(state): State<AppState>,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> AppResult<impl IntoResponse> {
    let row: Option<(i64, String, String, Role, Option<i64>, Option<i64>, Option<String>, i16, i32)> =
        sqlx::query_as(
            "SELECT id, password_hash, display_name, role, brand_id, office_id, oib, avatar_tone, session_epoch
             FROM users WHERE username = $1 AND active",
        )
        .bind(form.username.trim())
        .fetch_optional(&state.pool)
        .await?;

    let next = safe_next(&form.next).unwrap_or("").to_string();
    let Some((id, hash, name, role, brand_id, office_id, oib, tone, epoch)) = row else {
        return fail(next).await;
    };
    if !verify_password(&form.password, &hash) {
        return fail(next).await;
    }

    // Resolve working context: the user's home office, or the first active
    // office in their brand (admins have no brand binding).
    let ctx: Option<(i64, String, i64, String, i64, String, i64)> = sqlx::query_as(
        "SELECT c.id, c.name, o.id, o.name, r.id, b.name, b.id
         FROM offices o
         JOIN companies c ON c.id = o.company_id
         JOIN brands b ON b.id = c.brand_id
         JOIN registers r ON r.office_id = o.id AND r.active
         WHERE o.active
           AND ($1::bigint IS NULL OR c.brand_id = $1)
           AND ($2::bigint IS NULL OR o.id = $2)
         ORDER BY o.id, r.device_code
         LIMIT 1",
    )
    .bind(brand_id)
    .bind(office_id)
    .fetch_optional(&state.pool)
    .await?;

    let Some((cid, cname, oid, oname, rid, bname, bid)) = ctx else {
        return Ok((
            jar,
            super::html(LoginPage {
                error: Some("Korisnik nema dodijeljenu poslovnicu s blagajnom.".into()),
                next,
            })?
            .into_response(),
        ));
    };

    let session = Session {
        sub: id,
        name,
        role,
        brand_id: bid,
        brand_name: bname,
        company_id: cid,
        company_name: cname,
        office_id: oid,
        office_name: oname,
        register_id: rid,
        oib: oib.map(|v| v.trim().to_string()),
        avatar_tone: crate::avatar::tone(tone),
        login_sub: id,
        login_role: Some(role),
        // Salon logins (cashier with a home office) are bound to that office.
        office_locked: role == Role::Cashier && office_id.is_some(),
        epoch,
        exp: 0,
        embedded: false,
    };
    let cookie = issue_cookie(&state, session)?;
    let to = if next.is_empty() { "/pos".to_string() } else { next };
    Ok((jar.add(cookie), Redirect::to(&to).into_response()))
}

async fn fail(next: String) -> AppResult<(CookieJar, axum::response::Response)> {
    // Uniform delay damps credential stuffing on this public endpoint.
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    Ok((
        CookieJar::new(),
        super::html(LoginPage { error: Some("Pogrešno korisničko ime ili lozinka.".into()), next })?
            .into_response(),
    ))
}

pub async fn logout(jar: CookieJar) -> impl IntoResponse {
    (jar.add(clear_cookie()), Redirect::to("/login"))
}

// ---------- working-context switching (office → company/register follow) ----------

pub struct OfficeRow {
    pub id: i64,
    pub name: String,
    pub current: bool,
    pub has_register: bool,
}

/// Offices grouped under a company heading — per-row hints were too noisy.
pub struct OfficeGroup {
    pub label: String,
    pub offices: Vec<OfficeRow>,
}

#[derive(Template)]
#[template(path = "partials/context_offices.html")]
struct OfficesDialog {
    groups: Vec<OfficeGroup>,
    allowed: bool,
    /// Only the current office exists — nothing to switch to.
    single: bool,
}

/// Admins roam all offices; owners, managers and accountants across their
/// brand; cashiers only when they are brand floaters (no home office). A
/// session that signed in as a salon account is locked to its office for good,
/// whoever is switched in as operator.
async fn may_switch_office(state: &AppState, s: &Session) -> AppResult<bool> {
    if s.office_locked {
        return Ok(false);
    }
    Ok(match s.role {
        Role::Admin | Role::Owner | Role::Manager | Role::Accountant => true,
        Role::Cashier => {
            let home: Option<Option<i64>> =
                sqlx::query_scalar("SELECT office_id FROM users WHERE id = $1 AND active")
                    .bind(s.sub)
                    .fetch_optional(&state.pool)
                    .await?;
            matches!(home, Some(None))
        }
    })
}

/// Fragment: dialog listing the offices this session may move to.
pub async fn offices_dialog(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    let allowed = may_switch_office(&state, &s).await?;
    let rows: Vec<(i64, String, String, String, bool)> = if allowed {
        sqlx::query_as(
            "SELECT o.id, o.name, c.name, b.name,
                    EXISTS (SELECT 1 FROM registers r WHERE r.office_id = o.id AND r.active)
             FROM offices o
             JOIN companies c ON c.id = o.company_id
             JOIN brands b ON b.id = c.brand_id
             WHERE o.active AND ($1::bigint IS NULL OR c.brand_id = $1)
             ORDER BY b.name, c.name, o.name",
        )
        .bind((s.role != Role::Admin).then_some(s.brand_id))
        .fetch_all(&state.pool)
        .await?
    } else {
        vec![]
    };
    let multi_brand = {
        let mut brands: Vec<&str> = rows.iter().map(|r| r.3.as_str()).collect();
        brands.sort();
        brands.dedup();
        brands.len() > 1
    };
    let mut groups: Vec<OfficeGroup> = vec![];
    let mut total = 0usize;
    for (id, name, company, brand, has_register) in rows {
        // Brand qualifier only when it adds information (admin view, foreign brand).
        let label = if multi_brand && !company.contains(brand.as_str()) {
            format!("{company} — {brand}")
        } else {
            company
        };
        if groups.last().map(|g| g.label != label).unwrap_or(true) {
            groups.push(OfficeGroup { label, offices: vec![] });
        }
        groups
            .last_mut()
            .unwrap()
            .offices
            .push(OfficeRow { id, name, current: id == s.office_id, has_register });
        total += 1;
    }
    if !allowed {
        groups.push(OfficeGroup {
            label: s.company_name.clone(),
            offices: vec![OfficeRow {
                id: s.office_id,
                name: s.office_name.clone(),
                current: true,
                has_register: true,
            }],
        });
        total = 1;
    }
    super::html(OfficesDialog { groups, allowed, single: total <= 1 })
}

#[derive(Template)]
#[template(path = "partials/ctx_menu.html")]
struct CtxMenuDialog {
    name: String,
    initials: String,
    tone: u8,
    office_name: String,
    company_name: String,
    role_label: &'static str,
    can_sell: bool,
    office_locked: bool,
}

/// Fragment: compact operator/office menu — the mobile bottom bar and the POS
/// toolbar have no room for the sidebar's full context block, so one 👤 entry
/// opens this dialog and forwards to the two choosers.
pub async fn context_menu(s: Session) -> AppResult<Html<String>> {
    super::html(CtxMenuDialog {
        can_sell: s.role.can_sell(),
        office_locked: s.office_locked,
        role_label: s.role.label(),
        initials: s.initials(),
        tone: s.avatar_tone,
        name: s.name,
        office_name: s.office_name,
        company_name: s.company_name,
    })
}

#[derive(Deserialize)]
pub struct SwitchOfficeForm {
    pub office_id: i64,
}

/// Move the session to another office: company, brand and register follow
/// the office. Same user, so no re-authentication — just a fresh JWT.
pub async fn switch_office(
    State(state): State<AppState>,
    s: Session,
    jar: CookieJar,
    Form(f): Form<SwitchOfficeForm>,
) -> AppResult<axum::response::Response> {
    s.require(may_switch_office(&state, &s).await?)?;
    let ctx: Option<(i64, String, i64, String, i64, String, i64)> = sqlx::query_as(
        "SELECT c.id, c.name, o.id, o.name, r.id, b.name, b.id
         FROM offices o
         JOIN companies c ON c.id = o.company_id
         JOIN brands b ON b.id = c.brand_id
         JOIN registers r ON r.office_id = o.id AND r.active
         WHERE o.active AND o.id = $1 AND ($2::bigint IS NULL OR c.brand_id = $2)
         ORDER BY r.device_code
         LIMIT 1",
    )
    .bind(f.office_id)
    .bind((s.role != Role::Admin).then_some(s.brand_id))
    .fetch_optional(&state.pool)
    .await?;
    let Some((cid, cname, oid, oname, rid, bname, bid)) = ctx else {
        return Err(AppError::Bad("Poslovnica nije dostupna ili nema aktivnu blagajnu.".into()));
    };
    let session = Session {
        brand_id: bid,
        brand_name: bname,
        company_id: cid,
        company_name: cname,
        office_id: oid,
        office_name: oname,
        register_id: rid,
        ..s
    };
    let cookie = issue_cookie(&state, session)?;
    let mut resp = Html(String::new()).into_response();
    resp.headers_mut()
        .insert("HX-Refresh", axum::http::HeaderValue::from_static("true"));
    Ok((jar.add(cookie), resp).into_response())
}
