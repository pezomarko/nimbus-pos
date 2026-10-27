//! Remote slips: the server queues a job per office, the salon tablet pulls
//! and prints it. The Epson TM-T20IV in the salons has no Server Direct
//! Print, so the printer can never poll us — but the signed-in tablet on the
//! same LAN can (static/js/print.js: `nimbusQueuePoll`, every minute and on
//! every screen wake).
//!
//!   GET  /printer/queue            — open jobs for my office (server-side
//!                                    printer modes are delivered right here)
//!   POST /printer/queue/{id}/claim — a tablet takes the job (2-minute lock)
//!   GET  /printer/queue/{id}/escpos — the bytes for the register's printer
//!   POST /printer/queue/{id}/ack   — {ok, stage, error} from the browser
//!   POST /printer/queue/{id}/done  — printed by hand / dismissed
//!
//! Jobs: `web_order` (Rezervacija web narudžbe) and `web_order_cancel`.
//! Automatic printing gives up after 5 failed attempts or 48 h; the job then
//! stays in the Kasa banner until someone prints it by hand or dismisses it.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json, Response};
use chrono::{DateTime, Utc};
use chrono_tz::Europe::Zagreb;
use qrcode::render::svg;
use qrcode::QrCode;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::escpos::{self, PrinterCfg, WebOrderSlip};
use crate::AppState;

const MAX_AUTO_ATTEMPTS: i32 = 5;
const AUTO_MAX_AGE_HOURS: i64 = 48;
const CLAIM_LOCK_MINUTES: i64 = 2;

pub const KIND_ORDER: &str = "web_order";
pub const KIND_CANCEL: &str = "web_order_cancel";
/// A fiscal receipt reprinted remotely on the salon's printer (`ref_id` = invoices.id, 27.10.2026).
pub const KIND_INVOICE: &str = "invoice";
/// A free-form slip: `label` holds a JSON `escpos::SimpleDoc` (27.10.2026, e.g. a card-payment
/// confirmation for a Stripe link sale); the banner shows its title.
pub const KIND_DOC: &str = "doc";

// ---------- queue maintenance ----------

pub async fn enqueue(pool: &PgPool, office_id: i64, kind: &str, ref_id: i64, label: &str) -> AppResult<i64> {
    let (id,): (i64,) =
        sqlx::query_as("INSERT INTO print_queue (office_id, kind, ref_id, label) VALUES ($1, $2, $3, $4) RETURNING id")
            .bind(office_id)
            .bind(kind)
            .bind(ref_id)
            .bind(label)
            .fetch_one(pool)
            .await?;
    tracing::info!(office_id, kind, ref_id, label, job = id, "print queue: job queued");
    Ok(id)
}

/// A web order got cancelled: an unprinted reservation slip is pointless
/// (closed as 'cancelled'); if one was already printed the salon needs the
/// cancellation slip so the packed goods go back on the shelf.
pub async fn on_order_cancelled(pool: &PgPool, office_id: i64, order_id: i64, order_ref: &str) -> AppResult<()> {
    let closed = sqlx::query(
        "UPDATE print_queue SET printed_at = now(), printed_how = 'cancelled'
         WHERE kind = $1 AND ref_id = $2 AND printed_at IS NULL",
    )
    .bind(KIND_ORDER)
    .bind(order_id)
    .execute(pool)
    .await?
    .rows_affected();
    if closed > 0 {
        return Ok(());
    }
    let printed: Option<(i64,)> = sqlx::query_as(
        "SELECT id FROM print_queue WHERE kind = $1 AND ref_id = $2 AND printed_how IN ('epos', 'server', 'manual') LIMIT 1",
    )
    .bind(KIND_ORDER)
    .bind(order_id)
    .fetch_optional(pool)
    .await?;
    if printed.is_some() {
        enqueue(pool, office_id, KIND_CANCEL, order_id, &format!("Otkazana web narudžba {order_ref}")).await?;
    }
    Ok(())
}

// ---------- slip data ----------

fn fmt_dt(t: DateTime<Utc>) -> String {
    t.with_timezone(&Zagreb).format("%d.%m.%Y. %H:%M").to_string()
}

#[allow(dead_code)]
pub struct SlipRow {
    pub office_id: i64,
    pub order_ref: String,
    pub status: String,
    pub slip: WebOrderSlip,
}

/// The order as a slip. `cancelled` forces the cancellation layout (the
/// order itself may already be back in 'paid' if it was re-registered).
pub async fn load_slip(state: &AppState, brand_id: i64, order_id: i64, cancelled: bool) -> AppResult<SlipRow> {
    type R = (i64, String, String, DateTime<Utc>, String, String, String, String, Decimal, bool, Value);
    let r: Option<R> = sqlx::query_as(
        "SELECT w.office_id, w.order_ref, w.status, w.created_at, o.name, w.customer_name, w.customer_phone, w.note,
                w.total, w.transfer_needed, w.items
         FROM web_orders w JOIN offices o ON o.id = w.office_id
         WHERE w.id = $1 AND w.brand_id = $2",
    )
    .bind(order_id)
    .bind(brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let (office_id, order_ref, status, created, office, customer, phone, note, total, transfer_needed, items) =
        r.ok_or(AppError::NotFound)?;
    let lines = items
        .as_array()
        .map(|a| {
            a.iter()
                .map(|l| {
                    (
                        l["qty"].as_i64().unwrap_or(0),
                        l["name"].as_str().unwrap_or("").to_string(),
                        l["atOffice"].as_bool().unwrap_or(true),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let slip = WebOrderSlip {
        office,
        qr_data: open_url(state, &order_ref),
        order_ref: order_ref.clone(),
        created: fmt_dt(created),
        customer,
        phone,
        note,
        lines,
        total: eur(total),
        transfer_needed,
        cancelled: cancelled || status == "cancelled",
    };
    Ok(SlipRow { office_id, order_ref, status, slip })
}

/// What the QR on the slip opens: the order, highlighted, on the Web
/// narudžbe page (the tablet is signed in, the camera app opens Chrome).
pub fn open_url(state: &AppState, order_ref: &str) -> String {
    format!("{}/web-narudzbe?ref={}", state.config.public_url.trim_end_matches('/'), order_ref)
}

#[derive(Template)]
#[template(path = "partials/web_order_slip.html")]
struct SlipHtml<'a> {
    w: &'a WebOrderSlip,
    qr_svg: String,
}

pub fn slip_html(slip: &WebOrderSlip) -> AppResult<String> {
    let qr_svg = if slip.qr_data.is_empty() {
        String::new()
    } else {
        QrCode::new(slip.qr_data.as_bytes())
            .map(|c| c.render::<svg::Color>().min_dimensions(128, 128).quiet_zone(false).build())
            .unwrap_or_default()
    };
    SlipHtml { w: slip, qr_svg }.render().map_err(|e| AppError::Bad(e.to_string()))
}

async fn job_slip(state: &AppState, brand_id: i64, kind: &str, ref_id: i64) -> AppResult<SlipRow> {
    load_slip(state, brand_id, ref_id, kind == KIND_CANCEL).await
}

// ---------- the poll ----------

struct Job {
    id: i64,
    kind: String,
    ref_id: i64,
    label: String,
    order_ref: String,
    created_at: DateTime<Utc>,
    attempts: i32,
    claimed_at: Option<DateTime<Utc>>,
    claimed_register: Option<i64>,
    last_error: String,
}

impl Job {
    /// May a tablet print this without anyone asking? Not after too many
    /// failures, not when it is days old (a paper burst after an outage helps
    /// nobody), and not while another register holds the claim.
    fn auto(&self, register_id: i64) -> bool {
        if self.attempts >= MAX_AUTO_ATTEMPTS {
            return false;
        }
        if Utc::now() - self.created_at > chrono::Duration::hours(AUTO_MAX_AGE_HOURS) {
            return false;
        }
        match (self.claimed_at, self.claimed_register) {
            (Some(at), Some(reg)) if reg != register_id => Utc::now() - at > chrono::Duration::minutes(CLAIM_LOCK_MINUTES),
            _ => true,
        }
    }
}

async fn open_jobs(pool: &PgPool, office_id: i64) -> AppResult<Vec<Job>> {
    type R = (i64, String, i64, String, String, DateTime<Utc>, i32, Option<DateTime<Utc>>, Option<i64>, String);
    let rows: Vec<R> = sqlx::query_as(
        "SELECT q.id, q.kind, q.ref_id, q.label, COALESCE(w.order_ref, ''), q.created_at, q.attempts, q.claimed_at,
                q.claimed_register, q.last_error
         FROM print_queue q LEFT JOIN web_orders w ON w.id = q.ref_id
         WHERE q.office_id = $1 AND q.printed_at IS NULL
         ORDER BY q.id LIMIT 20",
    )
    .bind(office_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, kind, ref_id, label, order_ref, created_at, attempts, claimed_at, claimed_register, last_error)| Job {
            id,
            kind,
            ref_id,
            label,
            order_ref,
            created_at,
            attempts,
            claimed_at,
            claimed_register,
            last_error,
        })
        .collect())
}

/// Atomic take: only one tablet prints a job. Returns false when someone
/// else holds it (or it is already printed).
async fn claim(pool: &PgPool, id: i64, office_id: i64, register_id: i64) -> AppResult<bool> {
    let n = sqlx::query(
        "UPDATE print_queue SET claimed_at = now(), claimed_register = $3, attempts = attempts + 1
         WHERE id = $1 AND office_id = $2 AND printed_at IS NULL
           AND (claimed_at IS NULL OR claimed_register = $3 OR claimed_at < now() - make_interval(mins => $4))",
    )
    .bind(id)
    .bind(office_id)
    .bind(register_id)
    .bind(CLAIM_LOCK_MINUTES as i32)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n > 0)
}

async fn mark_printed(pool: &PgPool, id: i64, register_id: i64, user_id: Option<i64>, how: &str) -> AppResult<bool> {
    let n = sqlx::query(
        "UPDATE print_queue SET printed_at = now(), printed_register = $2, printed_by = $3, printed_how = $4, claimed_at = NULL, last_error = ''
         WHERE id = $1 AND printed_at IS NULL",
    )
    .bind(id)
    .bind(register_id)
    .bind(user_id)
    .bind(how)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n > 0)
}

async fn release(pool: &PgPool, id: i64, error: &str) -> AppResult<()> {
    sqlx::query("UPDATE print_queue SET claimed_at = NULL, last_error = $2 WHERE id = $1 AND printed_at IS NULL")
        .bind(id)
        .bind(error.chars().take(300).collect::<String>())
        .execute(pool)
        .await?;
    Ok(())
}

/// GET /printer/queue — what waits for my office. Registers whose printer
/// the server reaches itself (network, CloudPRNT) get their automatic jobs
/// delivered here and reported under `printed`; the browser-side modes get
/// the job list and print it (ePOS) or show it (banner).
pub async fn poll(State(state): State<AppState>, s: Session) -> AppResult<Json<Value>> {
    if !s.role.can_sell() {
        return Ok(Json(json!({ "jobs": [] })));
    }
    let cfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let jobs = open_jobs(&state.pool, s.office_id).await?;
    let server_side = cfg.mode == "network" || cfg.mode == "cloudprnt";
    let mut printed: Vec<String> = vec![];
    let mut out: Vec<Value> = vec![];
    for j in jobs {
        let auto = j.auto(s.register_id);
        if server_side && auto {
            if claim(&state.pool, j.id, s.office_id, s.register_id).await? {
                match deliver_server(&state, &s, &cfg, &j).await {
                    Ok(()) => {
                        mark_printed(&state.pool, j.id, s.register_id, None, "server").await?;
                        printed.push(job_label(&j));
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!(job = j.id, error = %e, "print queue: server delivery failed");
                        release(&state.pool, j.id, &e.to_string()).await?;
                    }
                }
            }
        }
        let service = if cfg.mode == "escpos_service" {
            super::print::service_link(&state, &service_path(&state, &j.kind, j.ref_id))
        } else {
            String::new()
        };
        out.push(json!({
            "id": j.id,
            "kind": j.kind,
            "ref": j.order_ref,
            "orderId": j.ref_id,
            "label": job_label(&j),
            "auto": auto && !server_side,
            "attempts": j.attempts,
            "error": j.last_error,
            "escpos": format!("/printer/queue/{}/escpos", j.id),
            "slip": slip_path(&j.kind, j.ref_id),
            "open": if j.kind == KIND_INVOICE { format!("/invoices/{}", j.ref_id) } else if j.kind == KIND_DOC { "/pos".to_string() } else { format!("/web-narudzbe?ref={}", j.order_ref) },
            "service": service,
        }));
    }
    Ok(Json(json!({
        "mode": cfg.mode,
        "eposAddr": cfg.addr.clone().unwrap_or_default(),
        "jobs": out,
        "printed": printed,
    })))
}

async fn deliver_server(state: &AppState, s: &Session, cfg: &PrinterCfg, j: &Job) -> AppResult<()> {
    let bytes = job_bytes(state, s, cfg, &j.kind, j.ref_id, &j.label).await?;
    super::print::deliver(state, cfg, &j.label, bytes).await
}

/// The printable bytes of a job: a web-order slip, or a receipt for `invoice` jobs.
async fn job_bytes(state: &AppState, s: &Session, cfg: &PrinterCfg, kind: &str, ref_id: i64, label: &str) -> AppResult<Vec<u8>> {
    if kind == KIND_DOC {
        let doc: escpos::SimpleDoc = serde_json::from_str(label).map_err(|e| AppError::Bad(format!("doc job: {e}")))?;
        return Ok(escpos::simple_doc_bytes(&doc, cfg));
    }
    if kind == KIND_INVOICE {
        super::print::invoice_in_brand(state, s, ref_id).await?;
        let receipt = super::invoices::load_receipt(state, ref_id).await?;
        return Ok(escpos::receipt_bytes(&receipt, cfg));
    }
    let row = job_slip(state, s.brand_id, kind, ref_id).await?;
    Ok(escpos::web_order_slip_bytes(&row.slip, cfg))
}

/// What the Kasa banner calls the job: the slip title for `doc` jobs, the label otherwise.
fn job_label(j: &Job) -> String {
    if j.kind == KIND_DOC {
        return serde_json::from_str::<escpos::SimpleDoc>(&j.label).map(|d| d.title).unwrap_or_else(|_| j.label.clone());
    }
    j.label.clone()
}

fn slip_path(kind: &str, order_id: i64) -> String {
    if kind == KIND_DOC {
        return "/pos".to_string();
    }
    if kind == KIND_INVOICE {
        return format!("/invoices/{order_id}");
    }
    if kind == KIND_CANCEL {
        format!("/web-narudzbe/{order_id}/slip?otkazano=1")
    } else {
        format!("/web-narudzbe/{order_id}/slip")
    }
}

/// Signed, session-free slip page for the Android print-service app.
pub fn service_path(state: &AppState, kind: &str, order_id: i64) -> String {
    if kind == KIND_INVOICE {
        return super::print::service_invoice_path(state, order_id);
    }
    let c = if kind == KIND_CANCEL { 1 } else { 0 };
    format!("/print/weborder/{order_id}/{c}/{}", super::print::sign(&state.config.jwt_secret, &format!("weborder:{order_id}:{c}")))
}

async fn job_for(pool: &PgPool, id: i64, s: &Session) -> AppResult<(String, i64, String)> {
    let row: Option<(String, i64, String, i64)> =
        sqlx::query_as("SELECT kind, ref_id, label, office_id FROM print_queue WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    let (kind, ref_id, label, office_id) = row.ok_or(AppError::NotFound)?;
    if office_id != s.office_id {
        s.require(s.role.can_admin_company())?;
    }
    Ok((kind, ref_id, label))
}

/// POST /printer/queue/{id}/claim
pub async fn claim_job(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    s.require(s.role.can_sell())?;
    let _ = job_for(&state.pool, id, &s).await?;
    if claim(&state.pool, id, s.office_id, s.register_id).await? {
        Ok(StatusCode::NO_CONTENT.into_response())
    } else {
        Ok(StatusCode::CONFLICT.into_response())
    }
}

/// GET /printer/queue/{id}/escpos — bytes for this register's printer.
pub async fn job_escpos(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    s.require(s.role.can_sell())?;
    let (kind, ref_id, label) = job_for(&state.pool, id, &s).await?;
    let cfg = super::print::load_printer(&state.pool, s.register_id).await?;
    Ok(super::print::escpos_response(job_bytes(&state, &s, &cfg, &kind, ref_id, &label).await?))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct AckBody {
    pub ok: bool,
    pub stage: String,
    pub error: String,
}

/// POST /printer/queue/{id}/ack — the browser reports the ePOS result.
pub async fn ack(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Json(b): Json<AckBody>) -> AppResult<StatusCode> {
    s.require(s.role.can_sell())?;
    let (_, _, label) = job_for(&state.pool, id, &s).await?;
    if b.ok {
        mark_printed(&state.pool, id, s.register_id, Some(s.sub), "epos").await?;
        tracing::info!(job = id, label, register = s.register_id, "print queue: printed (ePOS)");
    } else {
        let err = format!("{} {}", b.stage, b.error);
        release(&state.pool, id, err.trim()).await?;
        tracing::warn!(job = id, label, register = s.register_id, error = %err.trim(), "print queue: ePOS print failed");
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct DoneBody {
    /// "manual" (printed by hand) | "dismissed"
    pub how: String,
}

/// POST /printer/queue/{id}/done — close a job without the automatic path.
pub async fn done(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Json(b): Json<DoneBody>) -> AppResult<StatusCode> {
    s.require(s.role.can_sell())?;
    let _ = job_for(&state.pool, id, &s).await?;
    let how = if b.how == "manual" { "manual" } else { "dismissed" };
    mark_printed(&state.pool, id, s.register_id, Some(s.sub), how).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- web order slip endpoints (Web narudžbe page) ----------

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct SlipQuery {
    pub otkazano: String,
    /// "1" = call window.print() on load (browser-mode registers).
    pub print: String,
}

#[derive(Template)]
#[template(path = "pages/print_service.html")]
struct SlipPage {
    title: String,
    body: String,
}

/// GET /web-narudzbe/{id}/slip — the slip as a printable page (any printer
/// mode can fall back to it; browser mode prints it with window.print()).
pub async fn order_slip_page(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    axum::extract::Query(q): axum::extract::Query<SlipQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let row = load_slip(&state, s.brand_id, id, q.otkazano == "1").await?;
    let mut body = slip_html(&row.slip)?;
    if q.print == "1" {
        body.push_str("<script>window.addEventListener('load',()=>setTimeout(()=>window.print(),150));</script>");
    }
    super::html(SlipPage { title: format!("Web narudžba {}", row.order_ref), body })
}

/// GET /print/weborder/{id}/{c}/{sig} — same page, session-free, for the
/// Android print-service app (escpos_service registers).
pub async fn service_slip(State(state): State<AppState>, Path((id, c, sig)): Path<(i64, i64, String)>) -> AppResult<Html<String>> {
    let want = super::print::sign(&state.config.jwt_secret, &format!("weborder:{id}:{c}"));
    if want.len() != sig.len() || !openssl::memcmp::eq(want.as_bytes(), sig.as_bytes()) {
        return Err(AppError::NotFound);
    }
    let row = load_slip(&state, state.config.loyalty_brand_id, id, c == 1).await?;
    let body = slip_html(&row.slip)?;
    super::html(SlipPage { title: format!("Web narudžba {}", row.order_ref), body })
}

/// GET /web-narudzbe/{id}/escpos — bytes for browser-side printer modes.
pub async fn order_escpos(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    s.require(s.role.can_sell())?;
    let cfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let row = load_slip(&state, s.brand_id, id, false).await?;
    Ok(super::print::escpos_response(escpos::web_order_slip_bytes(&row.slip, &cfg)))
}

/// POST /web-narudzbe/{id}/print — server-side delivery (network / CloudPRNT).
pub async fn order_print(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell())?;
    let cfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let row = load_slip(&state, s.brand_id, id, false).await?;
    let bytes = escpos::web_order_slip_bytes(&row.slip, &cfg);
    super::print::deliver(&state, &cfg, &format!("Web narudžba {}", row.order_ref), bytes).await?;
    Ok((super::toast("Listić poslan na pisač."), Html(String::new())))
}

/// Print controls for one order row, matched to this register's printer.
pub async fn order_buttons(state: &AppState, _s: &Session, cfg: &PrinterCfg, id: i64, slip: &WebOrderSlip) -> AppResult<String> {
    let service_href = if cfg.mode == "escpos_service" {
        super::print::service_link(state, &service_path(state, KIND_ORDER, id))
    } else {
        String::new()
    };
    let bytes = if cfg.mode == "rawbt" { escpos::web_order_slip_bytes(slip, cfg) } else { vec![] };
    super::print::buttons_with_link(
        cfg,
        "Ispiši listić",
        &format!("/web-narudzbe/{id}/print"),
        &format!("/web-narudzbe/{id}/escpos"),
        bytes,
        service_href,
    )
}

/// Slip status for the order list: printed when / waiting / failed.
pub async fn slip_status(pool: &PgPool, order_ids: &[i64]) -> AppResult<std::collections::HashMap<i64, String>> {
    type R = (i64, Option<DateTime<Utc>>, String, i32, String);
    let rows: Vec<R> = sqlx::query_as(
        "SELECT DISTINCT ON (ref_id) ref_id, printed_at, printed_how, attempts, last_error
         FROM print_queue WHERE kind = $1 AND ref_id = ANY($2)
         ORDER BY ref_id, id DESC",
    )
    .bind(KIND_ORDER)
    .bind(order_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, printed_at, how, attempts, err)| {
            let s = match (printed_at, how.as_str()) {
                (Some(t), "epos") | (Some(t), "server") => format!("listić ispisan {}", fmt_dt(t)),
                (Some(t), "manual") => format!("listić ispisan ručno {}", fmt_dt(t)),
                (Some(_), "dismissed") => "listić preskočen".into(),
                (Some(_), _) => String::new(),
                (None, _) if attempts >= MAX_AUTO_ATTEMPTS => format!("ispis nije uspio ({}) — ispiši ručno", err),
                (None, _) if attempts > 0 && !err.is_empty() => format!("ispis u tijeku (pokušaj {attempts}: {err})"),
                (None, _) => "listić čeka ispis na tabletu".into(),
            };
            (id, s)
        })
        .collect())
}
