use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("not found")]
    NotFound,
    #[error("unauthorized")]
    Unauthorized,
    /// Not signed in on a page GET: go to the login page and come back here
    /// afterwards (the „Naplati na kasi” link from the booking lands on a
    /// signed-out tab when the two PWAs live in different browsers).
    #[error("login")]
    Login(String),
    #[error("forbidden")]
    Forbidden,
    #[error("{0}")]
    Bad(String),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error("fiscalization: {0}")]
    Fiscal(String),
    #[error(transparent)]
    Other(#[from] anyhow_like::Error),
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Bad(format!("datoteka: {e}"))
    }
}

/// Minimal stand-in so `?` works on miscellaneous error types.
pub mod anyhow_like {
    #[derive(Debug)]
    pub struct Error(pub String);
    impl std::fmt::Display for Error {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }
    impl std::error::Error for Error {}
    impl From<openssl::error::ErrorStack> for Error {
        fn from(e: openssl::error::ErrorStack) -> Self {
            Error(e.to_string())
        }
    }
    impl From<reqwest::Error> for Error {
        fn from(e: reqwest::Error) -> Self {
            Error(e.to_string())
        }
    }
    impl From<askama::Error> for Error {
        fn from(e: askama::Error) -> Self {
            Error(e.to_string())
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match &self {
            AppError::Unauthorized => Redirect::to("/login").into_response(),
            AppError::Login(next) => {
                // Percent-encode everything outside the unreserved set, so the
                // path + query survive as a single query value.
                let mut q = String::with_capacity(next.len() * 3);
                for b in next.bytes() {
                    match b {
                        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => q.push(b as char),
                        _ => q.push_str(&format!("%{b:02X}")),
                    }
                }
                Redirect::to(&format!("/login?next={q}")).into_response()
            }
            AppError::Forbidden => {
                (StatusCode::FORBIDDEN, Html("<h1>403</h1><p>Nemate ovlasti za ovu radnju.</p>"))
                    .into_response()
            }
            AppError::NotFound => {
                (StatusCode::NOT_FOUND, Html("<h1>404</h1><p>Nije pronađeno.</p>")).into_response()
            }
            AppError::Bad(msg) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Html(format!("<div class=\"alert err\">{}</div>", askama::filters::escape(askama::Html, msg).map(|v| v.to_string()).unwrap_or_default())),
            )
                .into_response(),
            other => {
                tracing::error!(error = %other, "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html("<div class=\"alert err\">Greška na poslužitelju. Pokušajte ponovno.</div>"),
                )
                    .into_response()
            }
        }
    }
}
