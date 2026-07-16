use askama::Template;
use axum::extract::State;
use axum::response::{Html, IntoResponse, Redirect};
use axum::Form;
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use crate::auth::{clear_cookie, issue_cookie, verify_password, Role, Session};
use crate::error::AppResult;
use crate::AppState;

#[derive(Template)]
#[template(path = "pages/login.html")]
struct LoginPage {
    error: Option<String>,
}

pub async fn login_page() -> AppResult<Html<String>> {
    super::html(LoginPage { error: None })
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
}

pub async fn login(
    State(state): State<AppState>,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> AppResult<impl IntoResponse> {
    let row: Option<(i64, String, String, Role, Option<i64>, Option<i64>, Option<String>)> =
        sqlx::query_as(
            "SELECT id, password_hash, display_name, role, brand_id, office_id, oib
             FROM users WHERE username = $1 AND active",
        )
        .bind(form.username.trim())
        .fetch_optional(&state.pool)
        .await?;

    let Some((id, hash, name, role, brand_id, office_id, oib)) = row else {
        return fail().await;
    };
    if !verify_password(&form.password, &hash) {
        return fail().await;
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
        exp: 0,
    };
    let cookie = issue_cookie(&state, session)?;
    Ok((jar.add(cookie), Redirect::to("/pos").into_response()))
}

async fn fail() -> AppResult<(CookieJar, axum::response::Response)> {
    // Uniform delay damps credential stuffing on this public endpoint.
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    Ok((
        CookieJar::new(),
        super::html(LoginPage { error: Some("Pogrešno korisničko ime ili lozinka.".into()) })?
            .into_response(),
    ))
}

pub async fn logout(jar: CookieJar) -> impl IntoResponse {
    (jar.add(clear_cookie()), Redirect::to("/login"))
}
