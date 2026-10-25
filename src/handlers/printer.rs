//! Printer page (`/printer`): everything printer-related in one place for the
//! register this device is logged into — a prefilled settings form, a
//! connection check, a test slip and a drawer kick delivered over the exact
//! path receipts use, and the Star CloudPRNT poll status / job queue.
//!
//! Company admins reach any register in the brand via `?register=` from
//! Postavke → Blagajne (which only creates registers now). Every action URL
//! carries that query so the test buttons target the same register.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::{Form, Json};
use chrono_tz::Europe::Zagreb;
use serde::Deserialize;

use super::print::{self, load_printer};
use crate::auth::{Role, Session};
use crate::error::{AppError, AppResult};
use crate::escpos::{self, PrinterCfg};
use crate::printer_cert::{self, host_of, CertVersion};
use crate::AppState;

const MODES: [&str; 7] = ["browser", "network", "webusb", "rawbt", "epos", "cloudprnt", "escpos_service"];
/// CloudPRNT printers poll every few seconds; silence longer than this reads
/// as offline.
const ONLINE_SECS: i64 = 90;
const JOB_ROWS: i64 = 8;
/// Rows of the browser-side print log shown on the page (ePOS mode).
const LOG_ROWS: i64 = 15;
/// Browser print-log rows older than this are pruned on insert.
const LOG_KEEP_DAYS: i32 = 90;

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
    /// ePOS mode: the browser-side print log (receipts, tests, certificate
    /// probes) reported by static/js/print.js, newest first.
    epos_log: Vec<LogRow>,
    /// The printer certificate bundle exists on the server (deploy/printer-cert).
    cert_ready: bool,
    /// PKCS#12 password for the printer import ("" when the bundle is missing).
    cert_password: String,
    /// Current server-issued certificate: "printers-v3.pfx", "v3", its IPs.
    cert_pfx: String,
    cert_version: i32,
    cert_ips: String,
    cert_issued: String,
    /// On-site diagnosis for this register (ePOS mode).
    diag: Diag,
    /// Company admins: every ePOS register in reach, so the next salon visit
    /// can be planned from home.
    fleet: Vec<FleetRow>,
}

/// One item of the on-site checklist.
struct Step {
    done: bool,
    title: String,
    detail: String,
    /// "printer" / "tablet": the step has a mark button; "" otherwise.
    action: &'static str,
    /// "označio Pezo 6.10.2026 12:40" when marked.
    marked: String,
}

/// What the next visit must do here, derived from the checklist marks and
/// the browser print log.
#[derive(Default)]
struct Diag {
    all_ok: bool,
    open: usize,
    headline: String,
    steps: Vec<Step>,
    last_ok: String,
    last_tls: String,
    tls_days: i64,
}

struct FleetRow {
    id: i64,
    office: String,
    register: String,
    host: String,
    all_ok: bool,
    open: usize,
    headline: String,
    last_ok: String,
    tls_days: i64,
}

/// One row of `print_log` as rendered on the page.
struct LogRow {
    when: String,
    what: String,
    browser: String,
    ok: bool,
    stage: String,
    detail: String,
}

/// "/invoices/123/escpos" → "Račun #123" etc.; probe targets name their trigger.
fn log_what(kind: &str, target: &str) -> String {
    if kind == "probe" {
        return match target {
            "kasa" => "Provjera certifikata (Kasa)".into(),
            "pisac" => "Provjera certifikata (Pisač)".into(),
            "banner" => "Provjera certifikata (upozorenje)".into(),
            t => format!("Provjera certifikata ({t})"),
        };
    }
    let parts: Vec<&str> = target.trim_start_matches('/').split(['/', '?']).collect();
    match parts.as_slice() {
        ["invoices", id, "tip", ..] => format!("Napojnica #{id}"),
        ["invoices", id, ..] => format!("Račun #{id}"),
        ["bonovi", id, ..] => format!("Poklon bon #{id}"),
        ["printer", "test.escpos", ..] => "Testni ispis".into(),
        ["printer", "drawer.escpos", ..] => "Otvaranje ladice".into(),
        ["register", ..] => "Izvještaj blagajne".into(),
        ["docs", id, ..] => format!("Dokument #{id}"),
        _ => target.to_string(),
    }
}

fn stage_label(ok: bool, stage: &str) -> &'static str {
    if ok {
        return "u redu";
    }
    match stage {
        "server" => "bytes nisu dohvaćeni s poslužitelja",
        "tls" => "preglednik odbio vezu (certifikat?)",
        "unreachable" => "pisač nedostupan",
        "timeout" => "pisač nije odgovorio (istek)",
        "printer" => "pisač javio grešku",
        "response" => "pisač odbio ispis",
        _ => "neuspjelo",
    }
}

async fn load_log(pool: &sqlx::PgPool, register_id: i64) -> AppResult<Vec<LogRow>> {
    let rows: Vec<(chrono::DateTime<chrono::Utc>, String, String, bool, String, String, i32, String)> = sqlx::query_as(
        "SELECT created_at, kind, target, ok, stage, error, ms, browser FROM print_log
         WHERE register_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(register_id)
    .bind(LOG_ROWS)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(at, kind, target, ok, stage, error, ms, browser)| LogRow {
            when: at.with_timezone(&Zagreb).format("%d.%m. %H:%M:%S").to_string(),
            what: log_what(&kind, &target),
            browser,
            ok,
            stage: stage_label(ok, &stage).into(),
            detail: if error.is_empty() { format!("{ms} ms") } else { format!("{ms} ms · {error}") },
        })
        .collect())
}

fn cert_path(state: &AppState, name: &str) -> std::path::PathBuf {
    std::path::Path::new(&state.config.printer_cert_dir).join(name)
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
        epos_log: Vec::new(),
        cert_ready: false,
        cert_password: String::new(),
        cert_pfx: String::new(),
        cert_version: 0,
        cert_ips: String::new(),
        cert_issued: String::new(),
        diag: Diag::default(),
        fleet: Vec::new(),
    };

    if raw.mode == "epos" {
        panel.epos_log = load_log(&state.pool, t.id).await?;
        // The server issues the certificate for the current set of printer
        // addresses (printer_cert.rs); a failure here (no openssl, unwritable
        // dir) must not take the page down — the card explains instead.
        let current = match printer_cert::ensure_current(&state.pool, &state.config.printer_cert_dir).await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(error = %e, "printer certificate issue failed");
                None
            }
        };
        if let Some(c) = &current {
            panel.cert_ready = cert_path(state, "ca.crt").is_file() && cert_path(state, &c.pfx_name()).is_file();
            panel.cert_pfx = c.pfx_name();
            panel.cert_version = c.version;
            panel.cert_ips = c.ips.join(", ");
            panel.cert_issued = c.issued_at.with_timezone(&Zagreb).format("%d.%m.%Y").to_string();
        }
        // Pezo 21.9.2026: anyone on the tablet may do the install, so the
        // .pfx password is shown to every signed-in user (LAN printer only).
        if panel.cert_ready {
            panel.cert_password = std::fs::read_to_string(cert_path(state, "password.txt"))
                .map(|p| p.trim().to_string())
                .unwrap_or_default();
        }
        panel.diag = diagnose(&state.pool, t.id, &panel.printer_host, current.as_ref()).await?;
        if s.role.can_admin_company() {
            panel.fleet = fleet(state, s, current.as_ref()).await?;
        }
    }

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

// ---------- browser print log + certificate bundle ----------

/// What static/js/print.js reports after every ePOS attempt or probe.
#[derive(Deserialize)]
pub struct LogBody {
    #[serde(default)]
    pub register: Option<i64>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub printer: String,
    pub ok: bool,
    #[serde(default)]
    pub stage: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub ms: i32,
    #[serde(default)]
    pub browser: String,
    #[serde(default)]
    pub client: serde_json::Value,
}

fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// POST /printer/log — the browser's account of an ePOS print or certificate
/// probe. Failures also go to the app journal so `journalctl -u nimbus-pos`
/// shows them without a DB query.
pub async fn log_event(State(state): State<AppState>, s: Session, Json(b): Json<LogBody>) -> AppResult<StatusCode> {
    let register_id = match b.register {
        Some(id) if id != s.register_id => {
            s.require(s.role.can_admin_company())?;
            id
        }
        _ => s.register_id,
    };
    let kind = if b.kind == "probe" { "probe" } else { "print" };
    let client = if b.client.is_object() { b.client.clone() } else { serde_json::json!({}) };
    sqlx::query(
        "INSERT INTO print_log (register_id, user_id, kind, target, printer, ok, stage, error, ms, browser, client)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(register_id)
    .bind(s.sub)
    .bind(kind)
    .bind(clip(&b.target, 200))
    .bind(clip(&b.printer, 200))
    .bind(b.ok)
    .bind(clip(&b.stage, 40))
    .bind(clip(&b.error, 500))
    .bind(b.ms)
    .bind(clip(&b.browser, 80))
    .bind(&client)
    .execute(&state.pool)
    .await?;
    if b.ok {
        tracing::info!(register_id, user = s.sub, kind, target = %b.target, ms = b.ms, browser = %b.browser, "ePOS ok");
    } else {
        tracing::warn!(register_id, user = s.sub, kind, target = %b.target, printer = %b.printer,
            stage = %b.stage, error = %b.error, ms = b.ms, browser = %b.browser, client = %client, "ePOS failed");
    }
    if kind == "probe" {
        sqlx::query("DELETE FROM print_log WHERE created_at < now() - make_interval(days => $1)")
            .bind(LOG_KEEP_DAYS)
            .execute(&state.pool)
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// GET /printer/cert/{ca.crt|printers.pfx} — the bundle from PRINTER_CERT_DIR.
/// Any signed-in user may fetch it: the tablets install ca.crt themselves and
/// the .pfx is uploaded to the printer from the same tablet (password on the
/// page for admins). The private key inside the .pfx only ever protects the
/// LAN hop to a receipt printer.
pub async fn cert_file(State(state): State<AppState>, _s: Session, Path(name): Path<String>) -> AppResult<Response> {
    let versioned = name
        .strip_prefix("printers-v")
        .and_then(|r| r.strip_suffix(".pfx"))
        .map(|v| v.parse::<i32>().is_ok())
        .unwrap_or(false);
    let ctype = match name.as_str() {
        "ca.crt" => "application/x-x509-ca-cert",
        "ca.pem" => "application/x-pem-file",
        "printers.pfx" => "application/x-pkcs12",
        _ if versioned => "application/x-pkcs12",
        _ => return Err(AppError::NotFound),
    };
    let bytes = tokio::fs::read(cert_path(&state, &name)).await.map_err(|_| AppError::NotFound)?;
    Ok((
        [
            (header::CONTENT_TYPE, ctype.to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        bytes,
    )
        .into_response())
}

// ---------- on-site diagnosis + checklist marks ----------

fn fmt_at(at: Option<chrono::DateTime<chrono::Utc>>) -> String {
    at.map(|a| a.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string()).unwrap_or_default()
}

/// Build the checklist for one register. `host` = the printer's IP as the
/// browser addresses it; `current` = the certificate the server offers now.
async fn diagnose(pool: &sqlx::PgPool, register_id: i64, host: &str, current: Option<&CertVersion>) -> AppResult<Diag> {
    type At = Option<chrono::DateTime<chrono::Utc>>;
    let (pv, pat, pby, tat, tby): (Option<i32>, At, Option<String>, At, Option<String>) = sqlx::query_as(
        "SELECT printer_cert_version, printer_cert_at, printer_cert_by, tablet_ca_at, tablet_ca_by
         FROM registers WHERE id = $1",
    )
    .bind(register_id)
    .fetch_one(pool)
    .await?;
    let marked_cert = match pv {
        Some(v) => printer_cert::by_version(pool, v).await?,
        None => None,
    };
    let (tls_days, last_tls, last_ok, ok_browser): (i64, At, At, Option<String>) = sqlx::query_as(
        "SELECT count(DISTINCT (created_at AT TIME ZONE 'Europe/Zagreb')::date)
                  FILTER (WHERE NOT ok AND stage = 'tls' AND created_at > now() - interval '30 days'),
                max(created_at) FILTER (WHERE NOT ok AND stage = 'tls'),
                max(created_at) FILTER (WHERE ok),
                (array_agg(browser ORDER BY id DESC) FILTER (WHERE ok))[1]
         FROM print_log WHERE register_id = $1 AND created_at > now() - interval '60 days'",
    )
    .bind(register_id)
    .fetch_one(pool)
    .await?;
    let hops: Vec<(String,)> = sqlx::query_as(
        "SELECT printer FROM print_log
         WHERE register_id = $1 AND printer <> '' AND created_at > now() - interval '60 days'
         GROUP BY printer ORDER BY min(created_at)",
    )
    .bind(register_id)
    .fetch_all(pool)
    .await?;
    let mut seen: Vec<String> = Vec::new();
    for (p,) in hops {
        let h = host_of(&p);
        if !h.is_empty() && !seen.contains(&h) {
            seen.push(h);
        }
    }

    let mut steps = Vec::new();

    // 1 · the address must stay put — every hop means a certificate miss.
    let hopped = seen.len() > 1;
    steps.push(Step {
        done: !hopped,
        title: if hopped {
            format!("IP adresa pisača se mijenjala: {}", seen.join(" → "))
        } else {
            format!("Pisač ima stalnu IP adresu {host}")
        },
        detail: if hopped {
            format!("Svaka promjena adrese = certifikat više ne vrijedi za nju. U web sučelju pisača: Network → TCP/IP → Manual (statična), upišite {host} izvan DHCP raspona routera (ili je rezervirajte u routeru), pa ovdje u postavkama držite istu adresu.")
        } else {
            "U zadnjih 60 dana ispis je išao samo na ovu adresu. Ako pisač dobiva adresu od routera (DHCP), svejedno mu je postavite statičnu — hotelske mreže je mijenjaju.".into()
        },
        action: "",
        marked: String::new(),
    });

    // 2 · the certificate on the printer must list this address.
    let cur_v = current.map(|c| c.version).unwrap_or(0);
    let cur_pfx = current.map(|c| c.pfx_name()).unwrap_or_default();
    let (p_done, p_title, p_detail) = match (&marked_cert, current) {
        (_, None) => (false, "Certifikat poslužitelja nije dostupan".to_string(),
            "Poslužitelj nije uspio izdati certifikat (openssl / mapa printer-cert) — vidi dnevnik aplikacije.".to_string()),
        (Some(m), Some(c)) if m.covers(host) => (true,
            format!("Na pisaču je certifikat v{} koji pokriva {host}", m.version),
            if m.version == c.version { format!("Uvezen {}. To je i trenutna verzija.", fmt_at(pat)) }
            else { format!("Uvezen {}. Postoji novija v{} (zbog drugih salona), ali za ovaj pisač nije potrebna.", fmt_at(pat), c.version) }),
        (Some(m), Some(c)) => (false,
            format!("Na pisaču je stari certifikat v{} bez adrese {host}", m.version),
            format!("v{} (uvezen {}) pokriva samo: {}. Zato preglednik svakih 7 dana opet traži potvrdu. Uvezite {} (korak B dolje), pa označite ovdje. Trenutna verzija v{} pokriva: {}.",
                m.version, fmt_at(pat), m.ips.join(", "), c.pfx_name(), c.version, c.ips.join(", "))),
        (None, Some(c)) => (false,
            "Certifikat na pisaču nije označen".to_string(),
            format!("Nije zabilježeno da je naš certifikat ikad uvezen na ovaj pisač (ili je uvezen prije ove evidencije). Napravite korak B s {} i označite; ako je sigurno već uvezen s ovom adresom, samo označite.", c.pfx_name())),
    };
    steps.push(Step {
        done: p_done,
        title: p_title,
        detail: p_detail,
        action: if current.is_some() { "printer" } else { "" },
        marked: match (pv, &pby) {
            (Some(v), Some(b)) => format!("v{v} · {} · {}", fmt_at(pat), b),
            _ => String::new(),
        },
    });

    // 3 · our CA must be in the tablet's trust store.
    steps.push(Step {
        done: tat.is_some(),
        title: if tat.is_some() { "CA certifikat je instaliran na tabletu".into() } else { "CA certifikat nije označen kao instaliran na tabletu".into() },
        detail: if tat.is_some() {
            "Vrijedi za sve preglednike na tom tabletu. Novi ili resetirani tablet = ponoviti korak A i ponovno označiti.".into()
        } else {
            "Korak A dolje (Postavke → Sigurnost → Instaliraj s pohrane uređaja → CA certifikat → ca.crt), pa označite. Ako je sigurno već instaliran (Postavke → Korisnički certifikati → „Studio Marcela Printer CA”), samo označite.".into()
        },
        action: "tablet",
        marked: match &tby {
            Some(b) => format!("{} · {}", fmt_at(tat), b),
            None => String::new(),
        },
    });

    // 4 · what the browser actually reports.
    let recent_tls = last_tls.map(|t| (chrono::Utc::now() - t).num_days() < 10).unwrap_or(false);
    let trusts = !recent_tls && last_ok.is_some();
    let both_marked = p_done && tat.is_some();
    let (t_title, t_detail) = if last_ok.is_none() && last_tls.is_none() {
        ("Preglednik još nije ništa javio".to_string(), "Nema zapisa u dnevniku — nakon prvog ispisa ili „Provjeri certifikat” ovdje će pisati vjeruje li preglednik pisaču.".to_string())
    } else if trusts {
        (format!("Preglednik vjeruje pisaču (zadnji uspješan ispis {}{})", fmt_at(last_ok), ok_browser.as_deref().map(|b| format!(", {b}")).unwrap_or_default()),
         if both_marked { "Bez odbijanja u zadnjih 10 dana i oba koraka označena — ovdje nema posla.".to_string() }
         else { "Trenutno ispisuje, ali koraci iznad nisu označeni: ako nisu stvarno napravljeni, ovo je 7-dnevna iznimka i ispis će opet stati. Napravite ih (ili označite ako jesu).".to_string() })
    } else {
        let days = if tls_days > 0 { format!(" — u zadnjih 30 dana na {tls_days} različitih dana") } else { String::new() };
        (format!("Preglednik je odbio vezu s pisačem {}{days}", fmt_at(last_tls)),
         if both_marked {
             format!("Oba koraka su označena, a preglednik i dalje odbija — nešto nije stvarno primijenjeno. Na tabletu u Chromeu otvorite https://{host}/ i pročitajte kod greške: NET::ERR_CERT_COMMON_NAME_INVALID = na pisaču je certifikat bez ove adrese (ponovite korak B s {cur_pfx}); NET::ERR_CERT_AUTHORITY_INVALID = pisač vraća Epsonov tvornički certifikat (Server Certificate nije prebačen na CA-signed + Reboot Network) ili CA nije na tabletu (ponovite korak A). Nakon toga „Provjeri certifikat” mora reći „u redu” bez upozorenja.")
         } else {
             "To je 7-dnevna iznimka: osoblje klikne „Nastavi” i radi tjedan dana. Prestaje tek kad su koraci iznad napravljeni — pisač s certifikatom koji sadrži ovu adresu i tablet s našim CA-om.".to_string()
         })
    };
    steps.push(Step { done: trusts, title: t_title, detail: t_detail, action: "", marked: String::new() });

    let open = steps.iter().filter(|s| !s.done).count();
    let headline = steps.iter().find(|s| !s.done).map(|s| s.title.clone()).unwrap_or_else(|| "Sve u redu — nema posla".into());
    let _ = cur_v;
    Ok(Diag {
        all_ok: open == 0,
        open,
        headline,
        steps,
        last_ok: fmt_at(last_ok),
        last_tls: fmt_at(last_tls),
        tls_days,
    })
}

async fn fleet(state: &AppState, s: &Session, current: Option<&CertVersion>) -> AppResult<Vec<FleetRow>> {
    let rows: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
        "SELECT r.id, r.name, o.name, r.printer_addr FROM registers r
         JOIN offices o ON o.id = r.office_id
         JOIN companies c ON c.id = o.company_id
         WHERE r.printer_mode = 'epos' AND ($1 OR c.brand_id = $2)
         ORDER BY o.name, r.id",
    )
    .bind(s.role == Role::Admin)
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    let mut out = Vec::new();
    for (id, register, office, addr) in rows {
        let host = host_of(addr.as_deref().unwrap_or(""));
        let d = diagnose(&state.pool, id, &host, current).await?;
        out.push(FleetRow {
            id,
            office,
            register,
            host,
            all_ok: d.all_ok,
            open: d.open,
            headline: d.headline,
            last_ok: d.last_ok,
            tls_days: d.tls_days,
        });
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct MarkForm {
    pub register_id: i64,
    /// "printer" (pfx imported on the Epson) or "tablet" (ca.crt installed).
    pub what: String,
    #[serde(default)]
    pub undo: bool,
}

/// POST /printer/cert/mark — record a checklist step as done (or undo it).
/// Same rights as the settings form: own device, or an admin for any register.
pub async fn cert_mark(
    State(state): State<AppState>,
    s: Session,
    headers: HeaderMap,
    Form(f): Form<MarkForm>,
) -> AppResult<impl IntoResponse> {
    let t = resolve(&state, &s, Some(f.register_id)).await?;
    let msg = match (f.what.as_str(), f.undo) {
        ("printer", false) => {
            let cur = printer_cert::ensure_current(&state.pool, &state.config.printer_cert_dir)
                .await?
                .ok_or_else(|| AppError::Bad("Certifikat još nije izdan.".into()))?;
            sqlx::query("UPDATE registers SET printer_cert_version = $2, printer_cert_at = now(), printer_cert_by = $3 WHERE id = $1")
                .bind(t.id)
                .bind(cur.version)
                .bind(&s.name)
                .execute(&state.pool)
                .await?;
            format!("Označeno: na pisaču je certifikat v{}.", cur.version)
        }
        ("printer", true) => {
            sqlx::query("UPDATE registers SET printer_cert_version = NULL, printer_cert_at = NULL, printer_cert_by = NULL WHERE id = $1")
                .bind(t.id)
                .execute(&state.pool)
                .await?;
            "Oznaka certifikata na pisaču uklonjena.".into()
        }
        ("tablet", false) => {
            sqlx::query("UPDATE registers SET tablet_ca_at = now(), tablet_ca_by = $2 WHERE id = $1")
                .bind(t.id)
                .bind(&s.name)
                .execute(&state.pool)
                .await?;
            "Označeno: CA certifikat je na tabletu.".into()
        }
        ("tablet", true) => {
            sqlx::query("UPDATE registers SET tablet_ca_at = NULL, tablet_ca_by = NULL WHERE id = $1")
                .bind(t.id)
                .execute(&state.pool)
                .await?;
            "Oznaka CA certifikata na tabletu uklonjena.".into()
        }
        _ => return Err(AppError::Bad("Nepoznat korak.".into())),
    };
    let html = panel_html(&state, &s, &t, &headers).await?;
    Ok((super::toast(&msg), Html(html)))
}
