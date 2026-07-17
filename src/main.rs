mod auth;
mod config;
mod domain;
mod einvoice;
mod error;
mod fiscal;
mod handlers;

use axum::routing::{get, post};
use axum::Router;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: std::sync::Arc<config::Config>,
    pub http: reqwest::Client,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "nimbus_pos=info,tower_http=warn".into()),
        )
        .init();

    let config = config::Config::from_env();

    let pool = PgPoolOptions::new()
        .max_connections(16) // small server: bounded pool, statements are fast
        .connect(&config.database_url)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    handlers::admin::ensure_bootstrap_admin(&pool).await?;

    let http = build_http_client(&config)?;

    // Fiscalization retry sweeper (NakDost) runs for the life of the process.
    tokio::spawn(fiscal::retry_sweeper(pool.clone(), http.clone(), config.fiscal_retry_secs));

    let state = AppState { pool, config: std::sync::Arc::new(config), http };

    let app = Router::new()
        .route("/login", get(handlers::auth::login_page).post(handlers::auth::login))
        .route("/logout", post(handlers::auth::logout))
        .route("/", get(handlers::dashboard::index))
        .route("/offline", get(handlers::dashboard::offline))
        // POS
        .route("/pos", get(handlers::pos::screen))
        .route("/pos/grid", get(handlers::pos::grid))
        .route("/pos/cart", post(handlers::pos::cart))
        .route("/pos/customer", post(handlers::pos::customer_search))
        .route("/pos/operators", get(handlers::pos::operators))
        .route("/pos/switch", post(handlers::pos::switch_operator))
        .route("/pos/checkout", post(handlers::pos::checkout))
        // Invoices & reports
        .route("/invoices", get(handlers::invoices::list))
        .route("/invoices/{id}", get(handlers::invoices::detail))
        .route("/invoices/{id}/receipt", get(handlers::invoices::receipt))
        .route("/invoices/{id}/storno", post(handlers::invoices::storno))
        .route("/invoices/{id}/fiscalize", post(handlers::invoices::refiscalize))
        .route("/invoices/{id}/einvoice", get(handlers::invoices::einvoice_panel).post(handlers::invoices::einvoice_send))
        .route("/invoices/{id}/einvoice/refresh", post(handlers::invoices::einvoice_refresh))
        .route("/reports", get(handlers::reports::overview))
        // Cash register
        .route("/register", get(handlers::register::state))
        .route("/register/movement", post(handlers::register::add_movement))
        // Catalog
        .route("/products", get(handlers::products::list).post(handlers::products::create))
        .route("/products/{id}", post(handlers::products::update))
        .route("/products/{id}/stock", post(handlers::products::set_stock))
        .route("/categories", post(handlers::products::create_category))
        // Pricelists
        .route("/pricelists", get(handlers::pricelists::list).post(handlers::pricelists::create))
        .route("/pricelists/assign", post(handlers::pricelists::assign))
        .route("/pricelists/{id}", get(handlers::pricelists::detail).post(handlers::pricelists::set_item))
        .route("/pricelists/{id}/rename", post(handlers::pricelists::rename))
        .route("/pricelists/{id}/adjust", post(handlers::pricelists::adjust))
        .route("/pricelists/{id}/fill", post(handlers::pricelists::fill_from_base))
        .route("/pricelists/{id}/copy", post(handlers::pricelists::copy_from))
        .route("/pricelists/{id}/delete", post(handlers::pricelists::delete))
        .route("/pricelists/{id}/print", get(handlers::pricelists::print))
        // Customers & loyalty
        .route("/customers", get(handlers::customers::list).post(handlers::customers::create))
        .route("/customers/{id}", get(handlers::customers::detail).post(handlers::customers::update))
        .route("/customers/{id}/discounts", post(handlers::customers::add_discount))
        // Ordering
        .route("/orders", get(handlers::orders::list).post(handlers::orders::create))
        .route("/orders/{id}", get(handlers::orders::detail))
        .route("/orders/{id}/status", post(handlers::orders::set_status))
        // Administration
        .route("/admin", get(handlers::admin::overview))
        .route("/admin/brands/rename", post(handlers::admin::rename_brand))
        .route("/admin/brands/merge", post(handlers::admin::merge_brand))
        .route("/admin/companies", post(handlers::admin::save_company))
        .route("/admin/companies/{id}/cert", post(handlers::admin::upload_cert))
        .route("/admin/offices", post(handlers::admin::save_office))
        .route("/admin/registers", post(handlers::admin::save_register))
        .route("/admin/users", post(handlers::admin::save_user))
        // PWA
        .route_service("/sw.js", ServeFile::new("static/sw.js"))
        .nest_service("/static", ServeDir::new("static").precompressed_gzip())
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state.clone());

    let addr: std::net::SocketAddr = state.config.bind_addr.parse()?;
    tracing::info!("nimbus-pos listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            tokio::signal::ctrl_c().await.ok();
        })
        .await?;
    Ok(())
}

fn build_http_client(config: &config::Config) -> Result<reqwest::Client, Box<dyn std::error::Error>> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(20));
    if let Some(path) = &config.fiscal_ca_pem {
        let pem = std::fs::read(path)?;
        for cert in reqwest::Certificate::from_pem_bundle(&pem)? {
            builder = builder.add_root_certificate(cert);
        }
    }
    Ok(builder.build()?)
}
