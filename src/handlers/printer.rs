//! Printer page (`/printer`): everything printer-related in one place for the
//! register this device is logged into — a prefilled settings form, a
//! connection check, a test slip and a drawer kick delivered over the exact
//! path receipts use, and the Star CloudPRNT poll status / job queue.
//!
//! Company admins reach any register in the brand via `?register=` from
//! Postavke → Blagajne (which only creates registers now). Every action URL
//! carries that query so the test buttons target the same register.

use askama::Template;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse, Response};
use axum::Form;
use chrono_tz::Europe::Zagreb;
use serde::Deserialize;

use super::print::{self, load_printer};
use crate::auth::{Role, Session};
use crate::error::{AppError, AppResult};
use crate::escpos::{self, PrinterCfg};
use crate::AppState;

const MODES: [&str; 7] = ["browser", "network", "webusb", "rawbt", "epos", "cloudprnt", "escpos_service"];
/// CloudPRNT printers poll every few seconds; silence longer than this reads
/// as offline.
const ONLINE_SECS: i64 = 90;
const JOB_ROWS: i64 = 8;

#[derive(Deserialize)]
pub struct RegisterQuery {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub register: Option<i64>,
}

/// The register whose printer the page manages.
struct Target {
    id: i64,
    name: String,
    office: String,
    company: String,
    /// Not this device's register: an admin editing another one from Postavke.
    foreign: bool,
    /// "?register=N" when foreign, "" otherwise — appended to every action URL.
    q: String,
}

async fn resolve(state: &AppState, s: &Session, wanted: Option<i64>) -> AppResult<Target> {
    let id = match wanted {
        None => s.register_id,
        Some(id) if id == s.register_id => id,
        Some(id) => {
            s.require(s.role.can_admin_company())?;
            id
        }
    };
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT r.name, o.name, c.name FROM registers r
         JOIN offices o ON o.id = r.office_id
         JOIN companies c ON c.id = o.company_id
         WHERE r.id = $1 AND ($2 OR c.brand_id = $3)",
    )
    .bind(id)
    .bind(s.role == Role::Admin)
    .bind(s.brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let (name, office, company) = row.ok_or(AppError::NotFound)?;
    let foreign = id != s.register_id;
    Ok(Target {
        id,
        name,
        office,
        company,
        foreign,
        q: if foreign { format!("?register={id}") } else { String::new() },
    })
}

/// Human label for the status card.
fn mode_label(cfg: &PrinterCfg) -> String {
    let addr = cfg.addr.as_deref().unwrap_or("");
    match cfg.mode.as_str() {
        "network" => format!("mrežni · {}", print::network_addr(cfg).unwrap_or_else(|_| addr.into())),
        "epos" => format!("Epson ePOS · {addr}"),
        "cloudprnt" => format!("Star CloudPRNT · {addr}"),
        "webusb" => "USB (WebUSB)".into(),
        "rawbt" => "Bluetooth (RawBT)".into(),
        "escpos_service" => "Android — ESC/POS Print Service (Bluetooth)".into(),
        _ => "bez pisača — ispis iz preglednika".into(),
    }
}

/// Same, ASCII-safe, for the slip itself (readable even with a wrong codepage).
fn slip_mode_label(cfg: &PrinterCfg) -> String {
    let addr = cfg.addr.as_deref().unwrap_or("");
    match cfg.mode.as_str() {
        "network" => format!("mrezni {}", print::network_addr(cfg).unwrap_or_else(|_| addr.into())),
        "epos" => format!("Epson ePOS {addr}"),
        "cloudprnt" => format!("Star CloudPRNT {addr}"),
        "webusb" => "USB (WebUSB)".into(),
        "rawbt" => "Bluetooth (RawBT)".into(),
        "escpos_service" => "Android ESC/POS Print Service".into(),
        _ => "preglednik".into(),
    }
}

/// Public origin of this app as the browser sees it (behind nginx), used for
/// the CloudPRNT server URL and the slip's QR code.
fn base_url(headers: &HeaderMap) -> String {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or(if host.starts_with("127.") || host.starts_with("localhost") { "http" } else { "https" });
    format!("{proto}://{host}")
}

fn test_slip(s: &Session, t: &Target, cfg: &PrinterCfg, headers: &HeaderMap) -> Vec<u8> {
    let slip = escpos::TestSlip {
        company: t.company.clone(),
        office: t.office.clone(),
        register: t.name.clone(),
        date: chrono::Utc::now().with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
        operator: s.name.clone(),
        mode_label: slip_mode_label(cfg),
        qr_data: format!("{}/printer", base_url(headers)),
    };
    escpos::test_slip_bytes(&slip, cfg)
}

fn ago(at: chrono::DateTime<chrono::Utc>) -> String {
    let secs = (chrono::Utc::now() - at).num_seconds().max(0);
    if secs < 60 {
        format!("prije {secs} s")
    } else if secs < 3600 {
        format!("prije {} min", secs / 60)
    } else if secs < 86_400 {
        format!("prije {} h", secs / 3600)
    } else {
        at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string()
    }
}

// ---------- panel ----------

struct JobRow {
    when: String,
    label: String,
    status: String,
    badge: &'static str,
    code: String,
}

#[derive(Template)]
#[template(path = "partials/printer_panel.html")]
struct PrinterPanel {
    register_id: i64,
    register_name: String,
    office_name: String,
    company_name: String,
    foreign: bool,
    can_edit: bool,
    q: String,
    mode: String,
    mode_label: String,
    addr: String,
    /// Printer host without the port — the printer's own web UI lives at
    /// https://<host>/ (certificate acceptance, factory settings such as
    /// print speed). Empty unless the mode addresses the printer by IP.
    printer_host: String,
    width: i32,
    charset: String,
    cut: bool,
    drawer: bool,
    /// Print controls matched to the delivery path (print_buttons partial);
    /// empty in browser mode.
    test_buttons: String,
    drawer_buttons: String,
    // Star CloudPRNT (only rendered when mode == "cloudprnt")
    cloud_mac: String,
    cloud_online: bool,
    cloud_seen: String,
    cloud_status: String,
    cloud_url: String,
    cloud_queued: i64,
    cloud_jobs: Vec<JobRow>,
    /// Base URL the print-service app must be able to reach (PUBLIC_URL).
    public_url: String,
}

async fn panel_html(state: &AppState, s: &Session, t: &Target, headers: &HeaderMap) -> AppResult<String> {
    let raw = print::load_printer_row(&state.pool, t.id).await?;
    let cfg = raw.cfg();

    let (test_buttons, drawer_buttons) = if cfg.mode == "browser" {
        (String::new(), String::new())
    } else {
        let test_link = if cfg.mode == "escpos_service" {
            print::service_link(state, &print::service_test_path(state, t.id))
        } else {
            String::new()
        };
        (
            print::buttons_with_link(
                &cfg,
                "Testni ispis",
                &format!("/printer/test{}", t.q),
                &format!("/printer/test.escpos{}", t.q),
                test_slip(s, t, &cfg, headers),
                test_link,
            )?,
            print::buttons_for_bytes(
                &cfg,
                "Otvori ladicu",
                &format!("/printer/drawer{}", t.q),
                &format!("/printer/drawer.escpos{}", t.q),
                escpos::drawer_only_bytes(&cfg),
            )?,
        )
    };

    let mut panel = PrinterPanel {
        register_id: t.id,
        register_name: t.name.clone(),
        office_name: t.office.clone(),
        company_name: t.company.clone(),
        foreign: t.foreign,
        can_edit: true, // own device always; foreign registers already passed resolve()
        q: t.q.clone(),
        mode_label: mode_label(&cfg),
        mode: raw.mode.clone(),
        addr: raw.addr.clone(),
        printer_host: if matches!(raw.mode.as_str(), "network" | "epos") {
            raw.addr
                .trim()
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .split(['/', ':'])
                .next()
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        },
        width: raw.width,
        charset: raw.charset.clone(),
        cut: raw.cut,
        drawer: raw.drawer,
        test_buttons,
        drawer_buttons,
        cloud_mac: String::new(),
        cloud_online: false,
        cloud_seen: String::new(),
        cloud_status: String::new(),
        cloud_url: String::new(),
        cloud_queued: 0,
        cloud_jobs: Vec::new(),
        public_url: state.config.public_url.clone(),
    };

    if raw.mode == "cloudprnt" {
        let mac = super::cloudprnt::normalize_mac(&raw.addr);
        let seen: Option<(chrono::DateTime<chrono::Utc>, String)> =
            sqlx::query_as("SELECT last_seen_at, last_status FROM cloud_printers WHERE mac = $1")
                .bind(&mac)
                .fetch_optional(&state.pool)
                .await?;
        let (queued,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM print_jobs WHERE printer_mac = $1 AND status IN ('queued','printing')",
        )
        .bind(&mac)
        .fetch_one(&state.pool)
        .await?;
        let jobs: Vec<(chrono::DateTime<chrono::Utc>, String, String, Option<String>)> = sqlx::query_as(
            "SELECT created_at, label, status, result_code FROM print_jobs
             WHERE printer_mac = $1 ORDER BY id DESC LIMIT $2",
        )
        .bind(&mac)
        .bind(JOB_ROWS)
        .fetch_all(&state.pool)
        .await?;

        panel.cloud_mac = raw.addr.clone();
        match seen {
            Some((at, status)) => {
                panel.cloud_online = (chrono::Utc::now() - at).num_seconds() < ONLINE_SECS;
                panel.cloud_seen = ago(at);
                panel.cloud_status = status;
            }
            None => panel.cloud_seen = "nikad — pisač se još nije javio".into(),
        }
        // The path secret is part of what gets typed into the printer; only
        // company admins see it spelled out.
        panel.cloud_url = match &state.config.cloudprnt_secret {
            Some(secret) if s.role.can_admin_company() => format!("{}/cloudprnt/{secret}", base_url(headers)),
            Some(_) => format!("{}/cloudprnt/<tajna — pitajte administratora>", base_url(headers)),
            None => format!("{}/cloudprnt", base_url(headers)),
        };
        panel.cloud_queued = queued;
        panel.cloud_jobs = jobs
            .into_iter()
            .map(|(at, label, status, code)| {
                let (status, badge) = match status.as_str() {
                    "queued" => ("čeka", "warn"),
                    "printing" => ("ispisuje se", "warn"),
                    "done" => ("ispisano", "ok"),
                    _ => ("neuspjelo", "err"),
                };
                let code = match code.as_deref() {
                    None | Some("") | Some("OK") => String::new(),
                    Some("expired") => "isteklo (starije od 24 h)".into(),
                    Some(c) => c.to_string(),
                };
                JobRow {
                    when: at.with_timezone(&Zagreb).format("%d.%m. %H:%M").to_string(),
                    label,
                    status: status.into(),
                    badge,
                    code,
                }
            })
            .collect();
    }

    panel.render().map_err(|e| AppError::Bad(e.to_string()))
}

// ---------- page ----------

#[derive(Template)]
#[template(path = "pages/printer.html")]
struct PrinterPage {
    s: Session,
    active: &'static str,
    panel: String,
}

pub async fn page(
    State(state): State<AppState>,
    s: Session,
    headers: HeaderMap,
    Query(q): Query<RegisterQuery>,
) -> AppResult<Html<String>> {
    let t = resolve(&state, &s, q.register).await?;
    let panel = panel_html(&state, &s, &t, &headers).await?;
    super::html(PrinterPage { s, active: "printer", panel })
}

/// htmx refresh of the panel (CloudPRNT status / queue).
pub async fn panel_fragment(
    State(state): State<AppState>,
    s: Session,
    headers: HeaderMap,
    Query(q): Query<RegisterQuery>,
) -> AppResult<Html<String>> {
    let t = resolve(&state, &s, q.register).await?;
    Ok(Html(panel_html(&state, &s, &t, &headers).await?))
}

// ---------- settings ----------

#[derive(Deserialize)]
pub struct SettingsForm {
    pub register_id: i64,
    pub printer_mode: String,
    #[serde(default)]
    pub printer_addr: String,
    pub printer_width: i32,
    pub printer_charset: String,
    #[serde(default)]
    pub printer_cut: bool,
    #[serde(default)]
    pub printer_drawer: bool,
}

pub async fn save_settings(
    State(state): State<AppState>,
    s: Session,
    headers: HeaderMap,
    Form(f): Form<SettingsForm>,
) -> AppResult<impl IntoResponse> {
    // Anyone may fix the printer on their own device (Pezo, 13.9.2026: the
    // salon tablets log in as cashiers); other registers stay admin-only
    // (enforced in resolve()).
    let t = resolve(&state, &s, Some(f.register_id)).await?;

    if !MODES.contains(&f.printer_mode.as_str()) {
        return Err(AppError::Bad("Nepoznat način ispisa.".into()));
    }
    if !matches!(f.printer_charset.as_str(), "cp852" | "ascii") {
        return Err(AppError::Bad("Nepoznata kodna stranica pisača.".into()));
    }
    let addr = f.printer_addr.trim();
    match f.printer_mode.as_str() {
        "network" | "epos" if addr.is_empty() => {
            return Err(AppError::Bad(
                "Za mrežni / ePOS pisač upišite IP adresu (npr. 192.168.1.50).".into(),
            ))
        }
        "cloudprnt" if super::cloudprnt::normalize_mac(addr).len() != 12 => {
            return Err(AppError::Bad(
                "Za CloudPRNT upišite MAC adresu pisača (npr. 00:11:62:aa:bb:cc — piše na samotestu pisača).".into(),
            ))
        }
        _ => {}
    }

    // The address is kept even for modes that don't use it, so switching to
    // "preglednik" while a printer is broken doesn't lose its IP.
    sqlx::query(
        "UPDATE registers SET printer_mode = $2, printer_addr = $3, printer_width = $4,
                              printer_charset = $5, printer_cut = $6, printer_drawer = $7
         WHERE id = $1",
    )
    .bind(t.id)
    .bind(&f.printer_mode)
    .bind(if addr.is_empty() { None } else { Some(addr) })
    .bind(f.printer_width.clamp(24, 64))
    .bind(&f.printer_charset)
    .bind(f.printer_cut)
    .bind(f.printer_drawer)
    .execute(&state.pool)
    .await?;

    let html = panel_html(&state, &s, &t, &headers).await?;
    Ok((super::toast("Postavke pisača spremljene."), Html(html)))
}

// ---------- test print / drawer / ping ----------

pub async fn test_print(
    State(state): State<AppState>,
    s: Session,
    headers: HeaderMap,
    Query(q): Query<RegisterQuery>,
) -> AppResult<impl IntoResponse> {
    let t = resolve(&state, &s, q.register).await?;
    let cfg = load_printer(&state.pool, t.id).await?;
    let bytes = test_slip(&s, &t, &cfg, &headers);
    print::deliver(&state, &cfg, "Test pisača", bytes).await?;
    let msg = if cfg.mode == "cloudprnt" {
        "Test je u redu za ispis — pisač ga preuzima pri sljedećem javljanju."
    } else {
        "Testni listić poslan na pisač."
    };
    Ok((super::toast(msg), Html(String::new())))
}

pub async fn test_escpos(
    State(state): State<AppState>,
    s: Session,
    headers: HeaderMap,
    Query(q): Query<RegisterQuery>,
) -> AppResult<Response> {
    let t = resolve(&state, &s, q.register).await?;
    let cfg = load_printer(&state.pool, t.id).await?;
    Ok(print::escpos_response(test_slip(&s, &t, &cfg, &headers)))
}

pub async fn drawer_kick(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<RegisterQuery>,
) -> AppResult<impl IntoResponse> {
    let t = resolve(&state, &s, q.register).await?;
    let cfg = load_printer(&state.pool, t.id).await?;
    print::deliver(&state, &cfg, "Otvaranje ladice", escpos::drawer_only_bytes(&cfg)).await?;
    Ok((super::toast("Nalog za otvaranje ladice poslan."), Html(String::new())))
}

pub async fn drawer_escpos(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<RegisterQuery>,
) -> AppResult<Response> {
    let t = resolve(&state, &s, q.register).await?;
    let cfg = load_printer(&state.pool, t.id).await?;
    Ok(print::escpos_response(escpos::drawer_only_bytes(&cfg)))
}

/// Network mode only: open and close a TCP connection to host:9100 and
/// report the round trip — separates "printer unreachable" from "printer
/// reachable but prints garbage" without spending paper.
pub async fn ping(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<RegisterQuery>,
) -> AppResult<impl IntoResponse> {
    let t = resolve(&state, &s, q.register).await?;
    let cfg = load_printer(&state.pool, t.id).await?;
    let started = std::time::Instant::now();
    let (stream, addr) = print::connect_network_printer(&cfg).await?;
    drop(stream);
    let ms = started.elapsed().as_millis();
    Ok((
        super::toast(&format!("Pisač {addr} odgovara ({ms} ms).")),
        Html(String::new()),
    ))
}
