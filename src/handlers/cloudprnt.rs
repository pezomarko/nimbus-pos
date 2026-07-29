//! Star CloudPRNT server endpoints. The printer sits in the salon behind
//! NAT and polls us over outbound HTTP(S), so no port forwarding or VPN is
//! needed and jobs queue up while the salon connection is down:
//!
//!   POST   /cloudprnt — status poll; we answer whether a job is ready
//!   GET    /cloudprnt — printer fetches the job bytes (StarPRNT stream)
//!   DELETE /cloudprnt — printer confirms the print result
//!
//! Protocol: Star CloudPRNT Protocol Guide (star-m.jp). Configure the printer
//! with the server URL (plus `/{secret}` when CLOUDPRNT_SECRET is set); jobs
//! are addressed by the printer's MAC as entered in the register settings.

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::AppState;

const MEDIA_TYPE: &str = "application/vnd.star.starprnt";
/// Queued jobs older than this print nothing useful anymore (a receipt from
/// yesterday); they expire instead of surprising the salon with a paper burst.
const EXPIRE_HOURS: i32 = 24;
const PURGE_DAYS: i32 = 7;

/// Strip separators and lowercase, so "00:11:62:AB:CD:EF", "0011.62ab.cdef"
/// and whatever the admin typed all compare equal.
pub fn normalize_mac(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_lowercase()
}

/// Queue a StarPRNT job for the printer with the given MAC; it is delivered
/// on the printer's next poll.
pub async fn enqueue(pool: &sqlx::PgPool, mac: &str, label: &str, bytes: Vec<u8>) -> AppResult<()> {
    let mac = normalize_mac(mac);
    if mac.len() != 12 {
        return Err(AppError::Bad(
            "MAC adresa cloud pisača nije ispravna — upišite 12 hex znamenki (Postavke → Blagajne).".into(),
        ));
    }
    let token = {
        use rand::Rng;
        let b: [u8; 16] = rand::thread_rng().gen();
        b.iter().map(|x| format!("{x:02x}")).collect::<String>()
    };
    sqlx::query("INSERT INTO print_jobs (printer_mac, token, media_type, label, data) VALUES ($1,$2,$3,$4,$5)")
        .bind(&mac)
        .bind(&token)
        .bind(MEDIA_TYPE)
        .bind(label)
        .bind(&bytes)
        .execute(pool)
        .await?;
    Ok(())
}

fn check_secret(state: &AppState, secret: &Option<Path<String>>) -> AppResult<()> {
    match &state.config.cloudprnt_secret {
        Some(want) if secret.as_ref().map(|p| p.0.as_str()) != Some(want.as_str()) => {
            Err(AppError::NotFound)
        }
        _ => Ok(()),
    }
}

#[derive(Deserialize)]
pub struct PollBody {
    #[serde(rename = "printerMAC", default)]
    printer_mac: String,
    #[serde(rename = "statusCode", default)]
    status_code: String,
}

/// POST poll: record the printer as seen and report whether a job waits.
pub async fn poll(
    State(state): State<AppState>,
    secret: Option<Path<String>>,
    Json(body): Json<PollBody>,
) -> AppResult<Response> {
    check_secret(&state, &secret)?;
    let mac = normalize_mac(&body.printer_mac);
    if mac.len() != 12 {
        return Ok(Json(serde_json::json!({ "jobReady": false })).into_response());
    }
    sqlx::query(
        "INSERT INTO cloud_printers (mac, last_seen_at, last_status) VALUES ($1, now(), $2)
         ON CONFLICT (mac) DO UPDATE SET last_seen_at = now(), last_status = $2",
    )
    .bind(&mac)
    .bind(&body.status_code)
    .execute(&state.pool)
    .await?;

    // Housekeeping piggybacks on the poll: expire stale queue entries and
    // drop finished jobs after a retention window.
    sqlx::query(
        "UPDATE print_jobs SET status = 'failed', result_code = 'expired', done_at = now()
         WHERE status IN ('queued','printing') AND created_at < now() - make_interval(hours => $1)",
    )
    .bind(EXPIRE_HOURS)
    .execute(&state.pool)
    .await?;
    sqlx::query(
        "DELETE FROM print_jobs
         WHERE status IN ('done','failed') AND created_at < now() - make_interval(days => $1)",
    )
    .bind(PURGE_DAYS)
    .execute(&state.pool)
    .await?;

    let job: Option<(String, String)> = sqlx::query_as(
        "SELECT token, media_type FROM print_jobs
         WHERE printer_mac = $1 AND status IN ('queued','printing') ORDER BY id LIMIT 1",
    )
    .bind(&mac)
    .fetch_optional(&state.pool)
    .await?;

    Ok(match job {
        Some((token, media)) => Json(serde_json::json!({
            "jobReady": true,
            "mediaTypes": [media],
            "jobToken": token,
        }))
        .into_response(),
        None => Json(serde_json::json!({ "jobReady": false })).into_response(),
    })
}

#[derive(Deserialize)]
pub struct JobQuery {
    #[serde(default)]
    mac: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    code: String,
}

/// GET: the printer pulls the job bytes announced in the poll reply.
pub async fn job(
    State(state): State<AppState>,
    secret: Option<Path<String>>,
    Query(q): Query<JobQuery>,
) -> AppResult<Response> {
    check_secret(&state, &secret)?;
    let row: Option<(Vec<u8>, String)> = sqlx::query_as(
        "UPDATE print_jobs SET status = 'printing', fetched_at = now()
         WHERE token = $1 AND printer_mac = $2 AND status IN ('queued','printing')
         RETURNING data, media_type",
    )
    .bind(&q.token)
    .bind(normalize_mac(&q.mac))
    .fetch_optional(&state.pool)
    .await?;
    Ok(match row {
        Some((data, media)) => (
            [(header::CONTENT_TYPE, media), (header::CACHE_CONTROL, "no-store".into())],
            data,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    })
}

/// DELETE: print confirmation. Success codes are "OK" or 2xx; anything else
/// (e.g. "511 Media Decoding Error") marks the job failed.
pub async fn confirm(
    State(state): State<AppState>,
    secret: Option<Path<String>>,
    Query(q): Query<JobQuery>,
) -> AppResult<Response> {
    check_secret(&state, &secret)?;
    let ok = q.code == "OK" || q.code.starts_with('2');
    sqlx::query(
        "UPDATE print_jobs SET status = $3, result_code = $4, done_at = now()
         WHERE token = $1 AND printer_mac = $2 AND status IN ('queued','printing')",
    )
    .bind(&q.token)
    .bind(normalize_mac(&q.mac))
    .bind(if ok { "done" } else { "failed" })
    .bind(&q.code)
    .execute(&state.pool)
    .await?;
    Ok(StatusCode::OK.into_response())
}
