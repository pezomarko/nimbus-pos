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
    /// Local address of the ePOS printer, reached by the browser (`epos` mode).
    epos_addr: String,
    /// Offer window.print() — only where a printable HTML receipt is on the page.
    browser_fallback: bool,
}

const PRINT_LABEL: &str = "🖨️ Ispis";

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
    let rawbt_href = if cfg.mode == "rawbt" {
        format!("rawbt:base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
    } else {
        String::new()
    };
    let tpl = PrintButtons {
        auto: false,
        label: label.into(),
        epos_addr: cfg.addr.clone().unwrap_or_default(),
        mode: cfg.mode.clone(),
        print_path: print_path.into(),
        escpos_path: escpos_path.into(),
        rawbt_href,
        browser_fallback: false,
    };
    tpl.render().map_err(|e| AppError::Bad(e.to_string()))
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
    let tpl = PrintButtons {
        auto: auto && matches!(cfg.mode.as_str(), "network" | "cloudprnt" | "epos") && cfg.addr.is_some(),
        label: PRINT_LABEL.into(),
        epos_addr: cfg.addr.clone().unwrap_or_default(),
        mode: cfg.mode,
        print_path: format!("/invoices/{invoice_id}/print"),
        escpos_path: format!("/invoices/{invoice_id}/escpos"),
        rawbt_href,
        browser_fallback: true,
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
    let tpl = PrintButtons {
        auto: false,
        label: PRINT_LABEL.into(),
        epos_addr: cfg.addr.clone().unwrap_or_default(),
        mode: cfg.mode,
        print_path: "/register/print".into(),
        escpos_path: "/register/escpos".into(),
        rawbt_href,
        browser_fallback: false,
    };
    tpl.render().map_err(|e| AppError::Bad(e.to_string()))
}

// ---------- endpoints ----------

async fn invoice_in_brand(state: &AppState, s: &Session, id: i64) -> AppResult<()> {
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
    let (register_name,): (String,) =
        sqlx::query_as("SELECT name FROM registers WHERE id = $1")
            .bind(s.register_id)
            .fetch_one(&state.pool)
            .await?;

    let rows: Vec<(crate::domain::PaymentMethod, Option<Decimal>, i64)> = sqlx::query_as(
        "SELECT payment_method, SUM(total), COUNT(*) FROM invoices
         WHERE register_id = $1 AND issued_at::date = CURRENT_DATE
         GROUP BY payment_method ORDER BY payment_method",
    )
    .bind(s.register_id)
    .fetch_all(&state.pool)
    .await?;
    let total: Decimal = rows.iter().filter_map(|r| r.1).sum();
    let invoice_count: i64 = rows.iter().map(|r| r.2).sum();
    let by_payment = rows
        .into_iter()
        .map(|(p, sum, n)| (p.label().to_string(), eur(sum.unwrap_or_default()), n))
        .collect();

    // Napojnice: separate from the utržak (never in the drawer totals).
    let tip_rows: Vec<(crate::domain::PaymentMethod, Option<Decimal>)> = sqlx::query_as(
        "SELECT COALESCE(tip_method, payment_method), SUM(tip_amount) FROM invoices
         WHERE register_id = $1 AND issued_at::date = CURRENT_DATE AND tip_amount <> 0
         GROUP BY 1",
    )
    .bind(s.register_id)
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
    .bind(s.register_id)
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

    let cash = super::register::current_cash(&state.pool, s.register_id).await?;

    Ok(escpos::RegisterReport {
        company: s.company_name.clone(),
        office: s.office_name.clone(),
        register: register_name,
        date: chrono::Utc::now().with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
        operator: s.name.clone(),
        by_payment,
        total: eur(total),
        invoice_count,
        tips,
        movements,
        cash: eur(cash),
    })
}
