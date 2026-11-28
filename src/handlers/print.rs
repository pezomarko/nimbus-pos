//! Thermal-printer endpoints: ESC/POS byte streams for receipts and register
//! reports, plus server-side raw-TCP printing for network printers.
//!
//! Delivery paths per register (`registers.printer_mode`):
//!   network — the server opens host:9100 and writes the bytes (Epson/Star/…
//!             Ethernet & WiFi printers; no drivers anywhere)
//!   webusb  — the browser fetches the bytes and pushes them to a USB printer
//!             via WebUSB (static/js/print.js)
//!   rawbt   — Android tablets: an `rawbt:base64,…` link hands the bytes to
//!             the RawBT app which forwards to a Bluetooth/USB printer
//!   cloudprnt — Star CloudPRNT: the job is queued and the printer (behind
//!             NAT, addressed by MAC) picks it up on its next poll
//!   epos    — Epson ePOS-Print: the browser fetches the bytes and posts them
//!             to the printer's local HTTP endpoint (works with a remote
//!             server — the client is on the salon LAN, the server isn't)
//!   browser — plain window.print() of the HTML receipt (no thermal printer)

use askama::Template;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{Html, IntoResponse, Response};
use base64::Engine;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::escpos::{self, PrinterCfg};
use crate::AppState;

/// Per-register printer settings as stored — the printer page prefills its
/// form from these; printing uses the normalized [`PrinterCfg`].
pub struct PrinterRow {
    pub mode: String,
    pub addr: String,
    pub width: i32,
    pub charset: String,
    pub cut: bool,
    pub drawer: bool,
}

impl PrinterRow {
    pub fn cfg(&self) -> PrinterCfg {
        PrinterCfg {
            dialect: if self.mode == "cloudprnt" { escpos::Dialect::StarPrnt } else { escpos::Dialect::EscPos },
            mode: self.mode.clone(),
            addr: Some(self.addr.trim().to_string()).filter(|a| !a.is_empty()),
            width: self.width.clamp(24, 64) as usize,
            ascii_only: self.charset == "ascii",
            cut: self.cut,
            drawer: self.drawer,
        }
    }
}

pub async fn load_printer_row(pool: &sqlx::PgPool, register_id: i64) -> AppResult<PrinterRow> {
    let row: (String, Option<String>, i32, String, bool, bool) = sqlx::query_as(
        "SELECT printer_mode, printer_addr, printer_width, printer_charset, printer_cut, printer_drawer
         FROM registers WHERE id = $1",
    )
    .bind(register_id)
    .fetch_one(pool)
    .await?;
    Ok(PrinterRow {
        mode: row.0,
        addr: row.1.unwrap_or_default(),
        width: row.2,
        charset: row.3,
        cut: row.4,
        drawer: row.5,
    })
}

pub async fn load_printer(pool: &sqlx::PgPool, register_id: i64) -> AppResult<PrinterCfg> {
    Ok(load_printer_row(pool, register_id).await?.cfg())
}

// ---------- print buttons partial ----------

#[derive(Template)]
#[template(path = "partials/print_buttons.html")]
struct PrintButtons {
    mode: String,
    auto: bool,
    /// Button caption ("🖨️ Ispis"); the transport suffix is appended per mode.
    label: String,
    print_path: String,
    escpos_path: String,
    rawbt_href: String,
    /// `print://escpos.org/…` deep link (`escpos_service` mode); empty = no button.
    service_href: String,
    /// Local address of the ePOS printer, reached by the browser (`epos` mode).
    epos_addr: String,
    /// Offer window.print() — only where a printable HTML receipt is on the page.
    browser_fallback: bool,
    /// Reprint caption + confirm text, shown instead of `label` when `auto`
    /// already printed the job (checkout done panel).
    again_label: String,
    again_confirm: String,
}

const PRINT_LABEL: &str = "Ispiši račun";
const AGAIN_LABEL: &str = "Ispiši ponovno";
const AGAIN_CONFIRM: &str = "Račun je već ispisan. Ispisati ga ponovno?";

/// Print controls for a pre-rendered job (test slip, drawer kick): server-side
/// modes post to `print_path`, browser-side modes fetch `escpos_path`; the
/// bytes are only needed here for the RawBT link, which embeds them.
pub fn buttons_for_bytes(
    cfg: &PrinterCfg,
    label: &str,
    print_path: &str,
    escpos_path: &str,
    bytes: Vec<u8>,
) -> AppResult<String> {
    buttons_with_link(cfg, label, print_path, escpos_path, bytes, String::new())
}

/// Same, with a ready deep link for the Android print-service mode.
pub fn buttons_with_link(
    cfg: &PrinterCfg,
    label: &str,
    print_path: &str,
    escpos_path: &str,
    bytes: Vec<u8>,
    service_href: String,
) -> AppResult<String> {
    render_buttons(cfg, label, print_path, escpos_path, bytes, service_href, false, AGAIN_LABEL, AGAIN_CONFIRM)
}

/// Same as `buttons_for_bytes`, but the job goes to the printer as soon as
/// the panel renders — the checkout-receipt behaviour — wherever the printer
/// is reachable without a tap (LAN, CloudPRNT, or the browser-side ePOS
/// path). The button then offers a reprint behind `again_confirm`. Other
/// modes (Bluetooth apps, browser print) keep the plain button.
pub fn buttons_for_bytes_auto(
    cfg: &PrinterCfg,
    label: &str,
    print_path: &str,
    escpos_path: &str,
    bytes: Vec<u8>,
    auto: bool,
    again_label: &str,
    again_confirm: &str,
) -> AppResult<String> {
    let auto = auto && matches!(cfg.mode.as_str(), "network" | "cloudprnt" | "epos") && cfg.addr.is_some();
    render_buttons(cfg, label, print_path, escpos_path, bytes, String::new(), auto, again_label, again_confirm)
}

#[allow(clippy::too_many_arguments)]
fn render_buttons(
    cfg: &PrinterCfg,
    label: &str,
    print_path: &str,
    escpos_path: &str,
    bytes: Vec<u8>,
    service_href: String,
    auto: bool,
    again_label: &str,
    again_confirm: &str,
) -> AppResult<String> {
    let rawbt_href = if cfg.mode == "rawbt" {
        format!("rawbt:base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
    } else {
        String::new()
    };
    let tpl = PrintButtons {
        auto,
        label: label.into(),
        epos_addr: cfg.addr.clone().unwrap_or_default(),
        mode: cfg.mode.clone(),
        print_path: print_path.into(),
        escpos_path: escpos_path.into(),
        rawbt_href,
        service_href,
        browser_fallback: false,
        again_label: again_label.into(),
        again_confirm: again_confirm.into(),
    };
    tpl.render().map_err(|e| AppError::Bad(e.to_string()))
}

// ---------- Android "ESC/POS Print Service" deep links ----------
//
// The legacy wshp POS printed this way: the phone opens
// `print://escpos.org/escpos/bt/print?srcTp=uri&srcObj=html&src='<url>'&numCopies=1`,
// the LoopedLabs app fetches `<url>` itself (no session cookie — hence the
// signed, unguessable paths below) and prints the HTML on its paired
// Bluetooth printer. Copied verbatim so every office keeps its phone + printer.

/// Hex HMAC-SHA256 (first 16 bytes) over `msg` with the instance secret.
pub fn sign(secret: &str, msg: &str) -> String {
    use openssl::{hash::MessageDigest, pkey::PKey, sign::Signer};
    let key = PKey::hmac(secret.as_bytes()).expect("hmac key");
    let mut signer = Signer::new(MessageDigest::sha256(), &key).expect("hmac signer");
    signer.update(msg.as_bytes()).expect("hmac update");
    let mac = signer.sign_to_vec().expect("hmac sign");
    mac[..16].iter().map(|b| format!("{b:02x}")).collect()
}

fn sig_ok(secret: &str, msg: &str, sig: &str) -> bool {
    let want = sign(secret, msg);
    want.len() == sig.len() && openssl::memcmp::eq(want.as_bytes(), sig.as_bytes())
}

fn today_zagreb() -> String {
    chrono::Utc::now().with_timezone(&Zagreb).format("%Y-%m-%d").to_string()
}

pub fn service_invoice_path(state: &AppState, invoice_id: i64) -> String {
    format!("/print/invoice/{invoice_id}/{}", sign(&state.config.jwt_secret, &format!("invoice:{invoice_id}")))
}

pub fn service_tip_path(state: &AppState, invoice_id: i64) -> String {
    format!("/print/tip/{invoice_id}/{}", sign(&state.config.jwt_secret, &format!("tip:{invoice_id}")))
}

pub fn service_register_path(state: &AppState, register_id: i64) -> String {
    let msg = format!("register:{register_id}:{}", today_zagreb());
    format!("/print/register/{register_id}/{}", sign(&state.config.jwt_secret, &msg))
}

pub fn service_test_path(state: &AppState, register_id: i64) -> String {
    format!("/print/test/{register_id}/{}", sign(&state.config.jwt_secret, &format!("test:{register_id}")))
}

/// The deep link the phone opens; `path` is one of the signed paths above.
pub fn service_link(state: &AppState, path: &str) -> String {
    format!(
        "print://escpos.org/escpos/bt/print?srcTp=uri&srcObj=html&src='{}{}'&numCopies=1",
        state.config.public_url, path
    )
}

#[derive(Template)]
#[template(path = "pages/print_service.html")]
struct PrintServicePage {
    title: String,
    body: String,
}

#[derive(Template)]
#[template(path = "partials/register_report.html")]
struct RegisterReportHtml {
    r: escpos::RegisterReport,
}

#[derive(Template)]
#[template(path = "partials/test_slip.html")]
struct TestSlipHtml {
    t: escpos::TestSlip,
}

/// GET /print/invoice/{id}/{sig} — receipt HTML for the print-service app (no session).
pub async fn service_invoice(
    State(state): State<AppState>,
    Path((id, sig)): Path<(i64, String)>,
) -> AppResult<Html<String>> {
    if !sig_ok(&state.config.jwt_secret, &format!("invoice:{id}"), &sig) {
        return Err(AppError::NotFound);
    }
    let receipt = super::invoices::load_receipt(&state, id).await?;
    let title = format!("Račun {}", receipt.display_number);
    let body = receipt.render().map_err(|e| AppError::Bad(e.to_string()))?;
    super::html(PrintServicePage { title, body })
}

/// GET /print/tip/{id}/{sig} — potvrda o napojnici for the print-service app (no session).
pub async fn service_tip(
    State(state): State<AppState>,
    Path((id, sig)): Path<(i64, String)>,
) -> AppResult<Html<String>> {
    if !sig_ok(&state.config.jwt_secret, &format!("tip:{id}"), &sig) {
        return Err(AppError::NotFound);
    }
    let slip = super::invoices::load_tip_slip(&state, id).await?;
    let title = format!("Napojnica uz račun {}", slip.display_number);
    let body = slip.render().map_err(|e| AppError::Bad(e.to_string()))?;
    super::html(PrintServicePage { title, body })
}

/// GET /print/register/{register_id}/{sig} — today's drawer report (link valid today).
pub async fn service_register(
    State(state): State<AppState>,
    Path((register_id, sig)): Path<(i64, String)>,
) -> AppResult<Html<String>> {
    let msg = format!("register:{register_id}:{}", today_zagreb());
    if !sig_ok(&state.config.jwt_secret, &msg, &sig) {
        return Err(AppError::NotFound);
    }
    let r = register_report_for(&state, register_id, "").await?;
    let body = RegisterReportHtml { r }.render().map_err(|e| AppError::Bad(e.to_string()))?;
    super::html(PrintServicePage { title: "Promet blagajne".into(), body })
}

/// GET /print/test/{register_id}/{sig} — test slip for the print-service app.
pub async fn service_test(
    State(state): State<AppState>,
    Path((register_id, sig)): Path<(i64, String)>,
) -> AppResult<Html<String>> {
    if !sig_ok(&state.config.jwt_secret, &format!("test:{register_id}"), &sig) {
        return Err(AppError::NotFound);
    }
    let (register, office, company): (String, String, String) = sqlx::query_as(
        "SELECT r.name, o.name, c.name FROM registers r
         JOIN offices o ON o.id = r.office_id JOIN companies c ON c.id = o.company_id
         WHERE r.id = $1",
    )
    .bind(register_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::NotFound)?;
    let t = escpos::TestSlip {
        company,
        office,
        register,
        date: chrono::Utc::now().with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
        operator: String::new(),
        mode_label: "Android ESC/POS Print Service".into(),
        qr_data: format!("{}/printer", state.config.public_url),
    };
    let body = TestSlipHtml { t }.render().map_err(|e| AppError::Bad(e.to_string()))?;
    super::html(PrintServicePage { title: "Test pisača".into(), body })
}

/// Render the print controls for an invoice, matched to this device's printer.
/// `auto` fires a network print immediately (checkout flow).
pub async fn buttons_for_invoice(
    state: &AppState,
    s: &Session,
    invoice_id: i64,
    auto: bool,
) -> AppResult<String> {
    let cfg = load_printer(&state.pool, s.register_id).await?;
    let rawbt_href = if cfg.mode == "rawbt" {
        let receipt = super::invoices::load_receipt(state, invoice_id).await?;
        let bytes = escpos::receipt_bytes(&receipt, &cfg);
        format!("rawbt:base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
    } else {
        String::new()
    };
    let service_href = if cfg.mode == "escpos_service" {
        service_link(state, &service_invoice_path(state, invoice_id))
    } else {
        String::new()
    };
    let tpl = PrintButtons {
        auto: auto && matches!(cfg.mode.as_str(), "network" | "cloudprnt" | "epos") && cfg.addr.is_some(),
        label: PRINT_LABEL.into(),
        epos_addr: cfg.addr.clone().unwrap_or_default(),
        mode: cfg.mode,
        print_path: format!("/invoices/{invoice_id}/print"),
        escpos_path: format!("/invoices/{invoice_id}/escpos"),
        rawbt_href,
        service_href,
        browser_fallback: true,
        again_label: AGAIN_LABEL.into(),
        again_confirm: AGAIN_CONFIRM.into(),
    };
    tpl.render().map_err(|e| AppError::Bad(e.to_string()))
}

/// Print controls for the register (cash drawer) report.
pub async fn buttons_for_register(state: &AppState, s: &Session) -> AppResult<String> {
    let cfg = load_printer(&state.pool, s.register_id).await?;
    let rawbt_href = if cfg.mode == "rawbt" {
        let report = register_report(state, s).await?;
        let bytes = escpos::register_report_bytes(&report, &cfg);
        format!("rawbt:base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
    } else {
        String::new()
    };
    let service_href = if cfg.mode == "escpos_service" {
        service_link(state, &service_register_path(state, s.register_id))
    } else {
        String::new()
    };
    let tpl = PrintButtons {
        auto: false,
        label: "Ispiši stanje blagajne".into(),
        epos_addr: cfg.addr.clone().unwrap_or_default(),
        mode: cfg.mode,
        print_path: "/register/print".into(),
        escpos_path: "/register/escpos".into(),
        rawbt_href,
        service_href,
        browser_fallback: false,
        again_label: AGAIN_LABEL.into(),
        again_confirm: AGAIN_CONFIRM.into(),
    };
    tpl.render().map_err(|e| AppError::Bad(e.to_string()))
}

// ---------- endpoints ----------

pub async fn invoice_in_brand(state: &AppState, s: &Session, id: i64) -> AppResult<()> {
    let ok: Option<(i64,)> = sqlx::query_as(
        "SELECT i.id FROM invoices i JOIN companies cx ON cx.id = i.company_id
         WHERE i.id = $1 AND cx.brand_id = $2",
    )
    .bind(id)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    if ok.is_none() {
        return Err(AppError::NotFound);
    }
    Ok(())
}

/// Print controls for the potvrda o napojnici of an invoice.
pub async fn buttons_for_tip(state: &AppState, s: &Session, invoice_id: i64) -> AppResult<String> {
    let cfg = load_printer(&state.pool, s.register_id).await?;
    let bytes = if cfg.mode == "rawbt" {
        let slip = super::invoices::load_tip_slip(state, invoice_id).await?;
        escpos::tip_slip_bytes(&slip, &cfg)
    } else {
        Vec::new()
    };
    let service_href = if cfg.mode == "escpos_service" {
        service_link(state, &service_tip_path(state, invoice_id))
    } else {
        String::new()
    };
    let tpl = PrintButtons {
        auto: false,
        label: "Ispiši potvrdu o napojnici".into(),
        epos_addr: cfg.addr.clone().unwrap_or_default(),
        mode: cfg.mode,
        print_path: format!("/invoices/{invoice_id}/tip/print"),
        escpos_path: format!("/invoices/{invoice_id}/tip/escpos"),
        rawbt_href: if bytes.is_empty() {
            String::new()
        } else {
            format!("rawbt:base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
        },
        service_href,
        browser_fallback: false,
        again_label: AGAIN_LABEL.into(),
        again_confirm: AGAIN_CONFIRM.into(),
    };
    tpl.render().map_err(|e| AppError::Bad(e.to_string()))
}

/// Raw ESC/POS stream of the potvrda o napojnici.
pub async fn tip_escpos(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    invoice_in_brand(&state, &s, id).await?;
    let cfg = load_printer(&state.pool, s.register_id).await?;
    let slip = super::invoices::load_tip_slip(&state, id).await?;
    Ok(escpos_response(escpos::tip_slip_bytes(&slip, &cfg)))
}

/// Server-side print of the potvrda o napojnici to the register's printer.
pub async fn tip_print(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    invoice_in_brand(&state, &s, id).await?;
    let cfg = load_printer(&state.pool, s.register_id).await?;
    let slip = super::invoices::load_tip_slip(&state, id).await?;
    let bytes = escpos::tip_slip_bytes(&slip, &cfg);
    deliver(&state, &cfg, &format!("Napojnica uz račun {}", slip.display_number), bytes).await?;
    Ok((super::toast("Potvrda o napojnici poslana na pisač."), Html(String::new())))
}

/// Browser-printable potvrda o napojnici (session-scoped).
pub async fn tip_slip_page(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Html<String>> {
    invoice_in_brand(&state, &s, id).await?;
    let slip = super::invoices::load_tip_slip(&state, id).await?;
    let title = format!("Napojnica uz račun {}", slip.display_number);
    let body = slip.render().map_err(|e| AppError::Bad(e.to_string()))?;
    super::html(PrintServicePage { title, body })
}

pub fn escpos_response(bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}

/// Raw ESC/POS stream of a receipt (consumed by WebUSB / external agents).
pub async fn invoice_escpos(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<Response> {
    invoice_in_brand(&state, &s, id).await?;
    let cfg = load_printer(&state.pool, s.register_id).await?;
    let receipt = super::invoices::load_receipt(&state, id).await?;
    Ok(escpos_response(escpos::receipt_bytes(&receipt, &cfg)))
}

/// Server-side print to the register's network printer.
pub async fn invoice_print(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    invoice_in_brand(&state, &s, id).await?;
    let cfg = load_printer(&state.pool, s.register_id).await?;
    let receipt = super::invoices::load_receipt(&state, id).await?;
    let bytes = escpos::receipt_bytes(&receipt, &cfg);
    deliver(&state, &cfg, &format!("Račun {}", receipt.display_number), bytes).await?;
    Ok((super::toast("Račun poslan na pisač."), Html(String::new())))
}

pub async fn register_escpos(State(state): State<AppState>, s: Session) -> AppResult<Response> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let cfg = load_printer(&state.pool, s.register_id).await?;
    let report = register_report(&state, &s).await?;
    Ok(escpos_response(escpos::register_report_bytes(&report, &cfg)))
}

pub async fn register_print(
    State(state): State<AppState>,
    s: Session,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let cfg = load_printer(&state.pool, s.register_id).await?;
    let report = register_report(&state, &s).await?;
    let bytes = escpos::register_report_bytes(&report, &cfg);
    deliver(&state, &cfg, "Promet blagajne", bytes).await?;
    Ok((super::toast("Izvještaj poslan na pisač."), Html(String::new())))
}

/// Server-side delivery: straight to a LAN printer, or into the CloudPRNT
/// queue for printers that poll us from behind NAT.
pub async fn deliver(state: &AppState, cfg: &PrinterCfg, label: &str, bytes: Vec<u8>) -> AppResult<()> {
    if cfg.mode == "cloudprnt" {
        let mac = cfg.addr.clone().ok_or(AppError::Bad(
            "MAC adresa cloud pisača nije postavljena (stranica Pisač).".into(),
        ))?;
        return super::cloudprnt::enqueue(&state.pool, &mac, label, bytes).await;
    }
    send_to_network_printer(cfg, bytes).await
}

/// `host:port` of a network-mode printer: JetDirect port 9100 unless the
/// address carries an explicit port.
pub fn network_addr(cfg: &PrinterCfg) -> AppResult<String> {
    if cfg.mode != "network" {
        return Err(AppError::Bad(
            "Ova blagajna nema mrežni pisač — provjerite postavke na stranici Pisač.".into(),
        ));
    }
    let addr = cfg.addr.clone().ok_or(AppError::Bad(
        "Adresa pisača nije postavljena (stranica Pisač).".into(),
    ))?;
    Ok(if addr.contains(':') { addr } else { format!("{addr}:9100") })
}

/// Open a TCP connection to the network printer with a bounded wait.
pub async fn connect_network_printer(cfg: &PrinterCfg) -> AppResult<(tokio::net::TcpStream, String)> {
    let addr = network_addr(cfg)?;
    let connect = tokio::net::TcpStream::connect(&addr);
    let stream = tokio::time::timeout(std::time::Duration::from_secs(5), connect)
        .await
        .map_err(|_| AppError::Bad(format!("Pisač {addr} se ne javlja (timeout).")))?
        .map_err(|e| AppError::Bad(format!("Pisač {addr}: {e}")))?;
    Ok((stream, addr))
}

/// Push the ESC/POS stream to the register's network printer.
async fn send_to_network_printer(cfg: &PrinterCfg, bytes: Vec<u8>) -> AppResult<()> {
    use tokio::io::AsyncWriteExt;
    let (mut stream, _) = connect_network_printer(cfg).await?;
    stream
        .write_all(&bytes)
        .await
        .map_err(|e| AppError::Bad(format!("Slanje na pisač nije uspjelo: {e}")))?;
    stream.flush().await.ok();
    stream.shutdown().await.ok();
    Ok(())
}

// ---------- register report data ----------

async fn register_report(state: &AppState, s: &Session) -> AppResult<escpos::RegisterReport> {
    register_report_for(state, s.register_id, &s.name).await
}

/// Today's drawer report for any register (names resolved from the DB).
async fn register_report_for(state: &AppState, register_id: i64, operator: &str) -> AppResult<escpos::RegisterReport> {
    let (register_name, office_name, company_name): (String, String, String) = sqlx::query_as(
        "SELECT r.name, o.name, c.name FROM registers r
         JOIN offices o ON o.id = r.office_id JOIN companies c ON c.id = o.company_id
         WHERE r.id = $1",
    )
    .bind(register_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::NotFound)?;

    let (mut by_payment, total, vouchers) = super::register::today_breakdown(&state.pool, register_id).await?;
    let invoice_count: i64 = by_payment.iter().map(|r| r.2).sum();
    by_payment.extend(vouchers);

    // Napojnice: separate from the utržak (never in the drawer totals).
    let tip_rows: Vec<(crate::domain::PaymentMethod, Option<Decimal>)> = sqlx::query_as(
        "SELECT COALESCE(tip_method, payment_method), SUM(tip_amount) FROM invoices
         WHERE register_id = $1 AND issued_at::date = CURRENT_DATE AND tip_amount <> 0
         GROUP BY 1",
    )
    .bind(register_id)
    .fetch_all(&state.pool)
    .await?;
    let tips = tip_rows
        .into_iter()
        .map(|(p, sum)| (p.label().to_string(), eur(sum.unwrap_or_default())))
        .collect();

    let movements: Vec<(chrono::DateTime<chrono::Utc>, String, Decimal)> = sqlx::query_as(
        "SELECT created_at, kind::text, amount FROM register_movements
         WHERE register_id = $1 AND created_at::date = CURRENT_DATE ORDER BY id",
    )
    .bind(register_id)
    .fetch_all(&state.pool)
    .await?;
    let movements = movements
        .into_iter()
        .map(|(at, kind, amount)| {
            let kind_hr = match kind.as_str() {
                "opening_float" => "Polog",
                "cash_in" => "Uplata",
                "cash_out" => "Isplata",
                "payout" => "Predaja utrška",
                _ => "?",
            };
            let signed = if matches!(kind.as_str(), "cash_out" | "payout") { -amount } else { amount };
            (
                at.with_timezone(&Zagreb).format("%H:%M").to_string(),
                kind_hr.to_string(),
                eur(signed),
            )
        })
        .collect();

    let cash = super::register::current_cash(&state.pool, register_id).await?;

    Ok(escpos::RegisterReport {
        company: company_name,
        office: office_name,
        register: register_name,
        date: chrono::Utc::now().with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
        operator: operator.to_string(),
        by_payment,
        total: eur(total),
        invoice_count,
        tips,
        movements,
        cash: eur(cash),
    })
}
