mod auth;
mod avatar;
mod config;
mod domain;
mod einvoice;
mod error;
mod escpos;
mod fiscal;
mod handlers;
mod kpd;
mod mailer;
mod hub3;
mod pdf;
mod printer_cert;
mod sihterica;
mod pdf417;
mod pdf417_tables;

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
    /// Pooled SMTP transport for invoice email; None while unconfigured.
    pub mailer: Option<lettre::AsyncSmtpTransport<lettre::Tokio1Executor>>,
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
    handlers::admin::backfill_cert_expiry(&pool).await;
    kpd::backfill(&pool).await;

    let http = build_http_client(&config)?;
    let config = std::sync::Arc::new(config);

    // Fiscalization retry sweeper (NakDost) runs for the life of the process.
    tokio::spawn(fiscal::retry_sweeper(pool.clone(), http.clone(), config.fiscal_retry_secs));
    // eRačun delivery-status refresher (Fiskalizacija 2.0).
    tokio::spawn(einvoice::status_sweeper(pool.clone(), http.clone(), config.clone()));
    // Poklon bonovi: expiry transitions + draft monthly settlements.
    tokio::spawn(handlers::vouchers::daily_sweeper(pool.clone()));
    // Blagajna: close yesterday for salons that didn't count the drawer (00:05 Zagreb).
    tokio::spawn(handlers::register::auto_close_sweeper(pool.clone()));

    let mailer = mailer::transport(&config);
    if mailer.is_none() {
        tracing::info!("SMTP not configured (SMTP_HOST/SMTP_FROM) — invoice email disabled");
    }
    let state = AppState { pool, config, http, mailer };

    let app = Router::new()
        .route("/login", get(handlers::auth::login_page).post(handlers::auth::login))
        .route("/logout", post(handlers::auth::logout))
        .route("/", get(handlers::dashboard::index))
        .route("/offline", get(handlers::dashboard::offline))
        // POS
        .route("/pos", get(handlers::pos::screen))
        .route("/pos/grid", get(handlers::pos::grid))
        .route("/pos/family/{id}", get(handlers::pos::family))
        .route("/pos/cart", post(handlers::pos::cart))
        .route("/pos/customer", post(handlers::pos::customer_search))
        .route("/pos/kupac", get(handlers::pos::kupac))
        .route("/pos/operators", get(handlers::pos::operators))
        .route("/pos/switch", post(handlers::pos::switch_operator))
        // Working context (available from any page)
        .route("/context/offices", get(handlers::auth::offices_dialog))
        .route("/context/menu", get(handlers::auth::context_menu))
        .route("/context/office", post(handlers::auth::switch_office))
        .route("/pos/checkout", post(handlers::pos::checkout))
        // Poklon bonovi (višenamjenski vrijednosni kuponi)
        .route("/vouchers/sell", post(handlers::vouchers::sell))
        .route("/vouchers/lookup", get(handlers::vouchers::lookup))
        .route("/vouchers/customer", get(handlers::vouchers::customer_search))
        .route("/bonovi/promet", get(handlers::vouchers::traffic))
        .route("/bonovi/promet.csv", get(handlers::vouchers::traffic_csv))
        .route("/bonovi", get(handlers::vouchers::list).post(handlers::vouchers::create_transfer))
        .route("/bonovi/izvjestaj", get(handlers::vouchers::report))
        .route("/bonovi/izvjestaj.csv", get(handlers::vouchers::report_csv))
        .route("/bonovi/saldo.csv", get(handlers::vouchers::open_csv))
        .route("/bonovi/sweep", post(handlers::vouchers::sweep_now))
        .route("/bonovi/namire", get(handlers::vouchers::settlements))
        .route("/bonovi/namire/{id}", get(handlers::vouchers::settlement_detail))
        .route("/bonovi/namire/{id}/lock", post(handlers::vouchers::settlement_lock))
        .route("/bonovi/namire/{id}/offset", post(handlers::vouchers::settlement_offset))
        .route("/bonovi/namire/{id}/paid", post(handlers::vouchers::settlement_paid))
        .route("/bonovi/namire/{id}/pdf", get(handlers::vouchers::settlement_pdf))
        .route("/bonovi/namire/{id}/csv", get(handlers::vouchers::settlement_csv))
        .route("/bonovi/{id}", get(handlers::vouchers::detail))
        .route("/bonovi/{id}/pdf", get(handlers::vouchers::pdf))
        .route("/bonovi/{id}/potvrda.pdf", get(handlers::vouchers::potvrda))
        .route("/bonovi/{id}/ponuda.pdf", get(handlers::vouchers::offer))
        .route("/bonovi/{id}/ponuda/email", post(handlers::vouchers::offer_email_send))
        .route("/bonovi/{id}/escpos", get(handlers::vouchers::escpos))
        .route("/bonovi/{id}/print", post(handlers::vouchers::print))
        .route("/bonovi/{id}/email", post(handlers::vouchers::email_send))
        .route("/bonovi/{id}/reactivate", post(handlers::vouchers::reactivate))
        .route("/bonovi/{id}/refund", post(handlers::vouchers::refund))
        .route("/bonovi/{id}/void", post(handlers::vouchers::void))
        .route("/bonovi/{id}/activate", post(handlers::vouchers::activate))
        .route("/bonovi/{id}/holder", post(handlers::vouchers::set_holder))
        // Public voucher check (QR on the voucher) — no session.
        .route("/bon/{code}", get(handlers::vouchers::public_check))
        // Loyalty API for the website + Nimbus Booking — X-API-Key, no session;
        // same paths/JSON as the legacy wshp app (`/wshp/rest/api/loyalty/…`).
        .route("/rest/api/loyalty/health", get(handlers::api::health))
        .route("/rest/api/loyalty/discounts/card/{card}", get(handlers::api::discounts_by_card))
        .route("/rest/api/loyalty/discounts/customer/{id}", get(handlers::api::discounts_by_customer))
        .route("/rest/api/loyalty/customers", post(handlers::api::create_customer))
        .route("/rest/api/loyalty/customers/uuid/{uuid}", get(handlers::api::customer_by_uuid))
        .route("/rest/api/loyalty/deposits", get(handlers::api::deposits))
        .route("/rest/api/loyalty/customers/lookup-sync", post(handlers::api::lookup_sync))
        .route("/rest/api/loyalty/cards/link", post(handlers::api::link_card))
        .route("/rest/api/loyalty/cards/{uid}", get(handlers::api::card_info))
        .route("/rest/api/office/pricelist/{office_id}", get(handlers::api::office_pricelist))
        // Web shop API (studiomarcela.hr/shop) — X-API-Key, no session.
        .route("/rest/api/shop/catalog", get(handlers::shop_api::catalog))
        .route("/rest/api/shop/products/{id}/image", get(handlers::shop_api::product_image))
        .route("/rest/api/shop/orders", post(handlers::shop_api::create_order))
        .route("/rest/api/shop/orders/{order_ref}/cancel", post(handlers::shop_api::cancel_order))
        .route("/rest/api/shop/vouchers", get(handlers::shop_api::list_vouchers).post(handlers::shop_api::create_voucher))
        .route("/rest/api/shop/vouchers/check/{code}", get(handlers::shop_api::check_voucher))
        // Web narudžbe (pickup hand-over in the salon)
        .route("/web-narudzbe", get(handlers::web_orders::list))
        .route("/web-narudzbe/{id}/pickup", post(handlers::web_orders::pickup))
        .route("/web-narudzbe/{id}/cancel", post(handlers::web_orders::cancel))
        .route("/web-narudzbe/{id}/invoice", post(handlers::web_orders::issue))
        .route("/web-narudzbe/{id}/slip", get(handlers::print_queue::order_slip_page))
        .route("/web-narudzbe/{id}/escpos", get(handlers::print_queue::order_escpos))
        .route("/web-narudzbe/{id}/print", post(handlers::print_queue::order_print))
        // Invoices & reports
        .route("/invoices", get(handlers::invoices::list))
        .route("/invoices.csv", get(handlers::invoices::list_csv))
        .route("/invoices/{id}", get(handlers::invoices::detail))
        .route("/invoices/{id}/receipt", get(handlers::invoices::receipt))
        .route("/invoices/{id}/customer", post(handlers::invoices::set_customer))
        .route("/invoices/{id}/delivery", post(handlers::invoices::set_delivery_date))
        .route("/invoices/{id}/customer/search", get(handlers::invoices::customer_search))
        .route("/invoices/{id}/escpos", get(handlers::print::invoice_escpos))
        .route("/invoices/{id}/print", post(handlers::print::invoice_print))
        .route("/invoices/{id}/storno", post(handlers::invoices::storno))
        .route("/invoices/{id}/fiscalize", post(handlers::invoices::refiscalize))
        .route("/invoices/{id}/tip", post(handlers::invoices::add_tip))
        .route("/invoices/{id}/tip/fiscalize", post(handlers::invoices::tip_retry))
        .route("/invoices/{id}/tip/escpos", get(handlers::print::tip_escpos))
        .route("/invoices/{id}/tip/print", post(handlers::print::tip_print))
        .route("/invoices/{id}/tip/slip", get(handlers::print::tip_slip_page))
        .route("/invoices/{id}/pdf", get(handlers::invoices::pdf))
        .route("/invoices/{id}/hub3", get(handlers::invoices::hub3_pdf))
        .route("/invoices/{id}/paid", post(handlers::invoices::mark_paid))
        .route("/invoices/{id}/email", get(handlers::invoices::email_panel).post(handlers::invoices::email_send))
        .route("/invoices/{id}/einvoice", get(handlers::invoices::einvoice_panel).post(handlers::invoices::einvoice_send))
        .route("/invoices/{id}/einvoice/refresh", post(handlers::invoices::einvoice_refresh))
        // Ulazni eRačuni (obveza zaprimanja od 1.1.2026.)
        .route("/eracuni", get(handlers::einbox::list))
        .route("/eracuni/refresh", post(handlers::einbox::refresh))
        .route("/reports", get(handlers::reports::overview))
        .route("/reports/ira.csv", get(handlers::reports::ira_csv))
        .route("/reports/naplata.csv", get(handlers::reports::naplata_csv))
        .route("/reports/promet.csv", get(handlers::reports::promet_csv))
        .route("/reports/napojnice.csv", get(handlers::reports::napojnice_csv))
        .route("/reports/mjesecni.pdf", get(handlers::reports::mjesecni_pdf))
        .route("/reports/mjesecni.zip", get(handlers::reports::mjesecni_zip))
        .route("/reports/paket.zip", get(handlers::paket::paket_zip))
        // Cash register
        .route("/register", get(handlers::register::state))
        .route("/register/movement", post(handlers::register::add_movement))
        .route("/register/float", post(handlers::register::set_float))
        .route("/register/close", post(handlers::register::close_day))
        .route("/register/escpos", get(handlers::print::register_escpos))
        .route("/register/print", post(handlers::print::register_print))
        // Android "ESC/POS Print Service" fetches these itself (signed paths, no session)
        .route("/print/invoice/{id}/{sig}", get(handlers::print::service_invoice))
        .route("/print/tip/{id}/{sig}", get(handlers::print::service_tip))
        .route("/print/register/{id}/{sig}", get(handlers::print::service_register))
        .route("/print/test/{id}/{sig}", get(handlers::print::service_test))
        .route("/print/weborder/{id}/{c}/{sig}", get(handlers::print_queue::service_slip))
        // Printer: this device's thermal printer — settings, test slip, drawer, CloudPRNT status
        .route("/printer", get(handlers::printer::page))
        .route("/printer/panel", get(handlers::printer::panel_fragment))
        .route("/printer/settings", post(handlers::printer::save_settings))
        .route("/printer/test", post(handlers::printer::test_print))
        .route("/printer/test.escpos", get(handlers::printer::test_escpos))
        .route("/printer/drawer", post(handlers::printer::drawer_kick))
        .route("/printer/drawer.escpos", get(handlers::printer::drawer_escpos))
        .route("/printer/ping", post(handlers::printer::ping))
        .route("/printer/log", post(handlers::printer::log_event))
        .route("/printer/cert/{name}", get(handlers::printer::cert_file))
        .route("/printer/cert/mark", post(handlers::printer::cert_mark))
        // Print queue: remote slips (web shop pickups) pulled by the salon tablet
        .route("/printer/queue", get(handlers::print_queue::poll))
        .route("/printer/queue/{id}/claim", post(handlers::print_queue::claim_job))
        .route("/printer/queue/{id}/escpos", get(handlers::print_queue::job_escpos))
        .route("/printer/queue/{id}/ack", post(handlers::print_queue::ack))
        .route("/printer/queue/{id}/done", post(handlers::print_queue::done))
        // Catalog
        .route("/products", get(handlers::products::list).post(handlers::products::create))
        .route("/products/groups", post(handlers::products::save_group))
        .route("/products/groups/{id}/delete", post(handlers::products::delete_group))
        .route("/products/bulk-group", post(handlers::products::bulk_group))
        .route("/products/families", post(handlers::products::save_family))
        .route("/products/families/{id}/delete", post(handlers::products::delete_family))
        .route("/products/{id}", post(handlers::products::update))
        .route("/products/{id}/edit", get(handlers::products::edit_dialog))
        .route("/products/{id}/delete", post(handlers::products::delete))
        .route("/products/{id}/restore", post(handlers::products::restore))
        .route("/products/{id}/icon", post(handlers::products::set_icon))
        .route("/products/{id}/icons", get(handlers::products::icon_grid))
        .route("/products/{id}/stock", post(handlers::products::set_stock))
        .route("/products/{id}/image", get(handlers::products::image).post(handlers::products::upload_image))
        .route("/products/{id}/image/delete", post(handlers::products::delete_image))
        .route("/kpd/search", get(handlers::products::kpd_search))
        // Inventory
        .route("/inventory", get(handlers::inventory::overview))
        .route("/inventory/adjust", get(handlers::inventory::adjust_dialog).post(handlers::inventory::adjust))
        .route("/inventory/count", get(handlers::docs::inventura_page).post(handlers::docs::inventura_commit))
        .route("/inventory/code", post(handlers::inventory::code_link))
        .route("/inventory/code/unlink", post(handlers::inventory::code_unlink))
        .route("/inventory/knjiga", get(handlers::docs::knjiga))
        // Robni dokumenti (primka / otpremnica / međuskladišnica / inventura)
        .route("/docs", get(handlers::docs::list))
        .route("/docs/{id}", get(handlers::docs::detail))
        .route("/docs/{id}/print", get(handlers::docs::print_view))
        .route("/docs/{id}/pdf", get(handlers::docs::pdf))
        .route("/docs/{id}/escpos", get(handlers::docs::escpos))
        .route("/docs/{id}/thermal", post(handlers::docs::thermal_print))
        // Reklamacije / servis (uređaj zaprimljen od kupca + potvrda o primitku)
        .route("/reklamacije", get(handlers::service::list).post(handlers::service::create))
        .route("/reklamacije/{id}", get(handlers::service::detail))
        .route("/reklamacije/{id}/close", post(handlers::service::close))
        .route("/reklamacije/{id}/escpos", get(handlers::service::escpos))
        .route("/reklamacije/{id}/print", post(handlers::service::print))
        .route("/reklamacije/{id}/pdf", get(handlers::service::pdf))
        // Pricelists
        .route("/pricelists", get(handlers::pricelists::list).post(handlers::pricelists::create))
        .route("/pricelists/assign", post(handlers::pricelists::assign))
        .route("/pricelists/{id}", get(handlers::pricelists::detail).post(handlers::pricelists::set_item))
        .route("/pricelists/{id}/add", post(handlers::pricelists::add_item))
        .route("/pricelists/{id}/remove", post(handlers::pricelists::remove_item))
        .route("/pricelists/{id}/product-name", post(handlers::pricelists::rename_product))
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
        .route("/customers/{id}/discounts/{did}", post(handlers::customers::edit_discount))
        .route("/customers/{id}/deactivate", post(handlers::customers::deactivate))
        // Predujmovi (deposits)
        .route("/predujmovi", get(handlers::deposits::list))
        .route("/predujmovi/{id}/forfeit", post(handlers::deposits::forfeit))
        .route("/predujmovi/{id}/reopen", post(handlers::deposits::reopen))
        // Ordering
        .route("/orders", get(handlers::orders::list).post(handlers::orders::create))
        .route("/orders/{id}", get(handlers::orders::detail))
        .route("/orders/{id}/status", post(handlers::orders::set_status))
        .route("/orders/{id}/print", get(handlers::orders::print_view))
        .route("/orders/{id}/pdf", get(handlers::orders::pdf))
        .route("/suppliers", post(handlers::orders::save_supplier))
        // Administration
        .route("/admin", get(handlers::admin::overview))
        .route("/admin/brands/rename", post(handlers::admin::rename_brand))
        .route("/admin/brands/merge", post(handlers::admin::merge_brand))
        .route("/admin/companies", post(handlers::admin::save_company))
        .route("/admin/companies/{id}/cert", post(handlers::admin::upload_cert))
        .route("/admin/companies/{id}/fiscal-env", post(handlers::admin::set_company_fiscal_env))
        .route("/admin/offices", post(handlers::admin::save_office))
        .route("/admin/offices/{id}/pos-sort", post(handlers::admin::set_office_pos_sort))
        .route("/admin/offices/{id}/register-mode", post(handlers::admin::set_office_register_mode))
        .route("/admin/registers", post(handlers::admin::save_register))
        .route("/admin/users", post(handlers::admin::save_user))
        .route("/admin/users/{id}/toggle", post(handlers::admin::toggle_user))
        .route("/admin/vouchers", post(handlers::vouchers::save_settings))
        .route("/admin/vouchers/agreement", post(handlers::vouchers::save_agreement))
        .route("/admin/vouchers/cards", post(handlers::vouchers::import_cards))
        // Star CloudPRNT — public: salon printers poll these from behind NAT
        // (guarded by CLOUDPRNT_SECRET when set; no session cookie exists).
        .route("/cloudprnt", post(handlers::cloudprnt::poll)
            .get(handlers::cloudprnt::job)
            .delete(handlers::cloudprnt::confirm))
        .route("/cloudprnt/{secret}", post(handlers::cloudprnt::poll)
            .get(handlers::cloudprnt::job)
            .delete(handlers::cloudprnt::confirm))
        // PWA
        .route_service("/sw.js", ServeFile::new("static/sw.js"))
        .nest_service("/static", ServeDir::new("static").precompressed_gzip())
        // Product photos and .p12 certs arrive as multipart; phone photos run 5–10 MB.
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024))
        // Sliding session refresh (see auth::refresh_cookie).
        .layer(axum::middleware::from_fn_with_state(state.clone(), auth::refresh_cookie))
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
