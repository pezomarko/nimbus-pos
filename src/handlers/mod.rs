pub mod admin;
pub mod api;
pub mod auth;
pub mod cloudprnt;
pub mod customers;
pub mod deposits;
pub mod dashboard;
pub mod docs;
pub mod einbox;
pub mod inventory;
pub mod invoices;
pub mod orders;
pub mod paket;
pub mod pos;
pub mod pricelists;
pub mod print;
pub mod print_queue;
pub mod printer;
pub mod products;
pub mod register;
pub mod reports;
pub mod service;
pub mod shop_api;
pub mod vouchers;
pub mod web_orders;

use axum::response::Html;

use crate::error::{AppError, AppResult};

/// Render an Askama template into an HTML response.
pub fn html<T: askama::Template>(t: T) -> AppResult<Html<String>> {
    Ok(Html(t.render().map_err(|e| AppError::Bad(e.to_string()))?))
}

/// Full client-side navigation after an htmx request (a 3xx would get
/// swapped into the target instead of navigating).
pub fn hx_redirect(to: &str) -> axum::response::Response {
    use axum::response::IntoResponse;
    (
        [(axum::http::HeaderName::from_static("hx-redirect"), to.to_string())],
        Html(String::new()),
    )
        .into_response()
}

/// Standard HX-Trigger toast header value.
pub fn toast(msg: &str) -> [(axum::http::HeaderName, String); 1] {
    let payload = serde_json::json!({ "toast": msg }).to_string();
    [(axum::http::HeaderName::from_static("hx-trigger"), payload)]
}

/// HTML selects and empty inputs submit "" — treat that as None for numeric options.
pub fn empty_as_none<'de, D>(de: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let opt = Option::<String>::deserialize(de)?;
    match opt.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(v) => v.parse().map(Some).map_err(serde::de::Error::custom),
    }
}
