//! Server-issued certificates for the Epson ePOS printers (23.10.2026).
//!
//! The salon browser posts receipts to `https://<printer-ip>/…`, so the
//! printer must present a certificate that (a) chains to a CA the tablet
//! trusts and (b) lists that exact IP in its subjectAltName. Chrome keeps a
//! "proceed anyway" exception for only 7 days per browser profile, which is
//! the "printer stops every week" symptom. Until now the bundle was made by
//! hand (deploy/printer-cert/make_printer_cert.sh) with a fixed IP list, so a
//! printer that changed address silently fell out of it.
//!
//! Now the server owns the private CA in `PRINTER_CERT_DIR` (`ca.key`,
//! `ca.pem`, `ca.crt`, `password.txt`) and issues `printers-v<N>.pfx` with
//! the addresses of *all* ePOS registers whenever that set changes; every
//! version's IP list is kept in `printer_certs` so the Pisač page can tell
//! which printer still carries a certificate that doesn't cover its address.
//! `ca.crt` never changes, so tablets that already trust it stay fine.
//! Signing shells out to the `openssl` CLI (present on both servers); the
//! PKCS#12 uses the SHA1/3DES encoding the Epson firmware parses.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use sqlx::PgPool;
use tokio::process::Command;

use crate::error::{AppError, AppResult};

const CA_DAYS: &str = "7300";
const LEAF_DAYS: i64 = 3650;

/// The current certificate version as recorded in `printer_certs`.
#[derive(Clone, Debug)]
pub struct CertVersion {
    pub version: i32,
    pub ips: Vec<String>,
    pub issued_at: chrono::DateTime<chrono::Utc>,
}

impl CertVersion {
    pub fn pfx_name(&self) -> String {
        pfx_name(self.version)
    }
    pub fn covers(&self, host: &str) -> bool {
        self.ips.iter().any(|ip| ip == host)
    }
}

pub fn pfx_name(version: i32) -> String {
    format!("printers-v{version}.pfx")
}

/// "https://192.168.1.5:443/x" / "192.168.1.5:9100" → "192.168.1.5".
pub fn host_of(addr: &str) -> String {
    addr.trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .split(['/', ':'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

fn san_entry(host: &str) -> String {
    if host.parse::<IpAddr>().is_ok() {
        format!("IP:{host}")
    } else {
        format!("DNS:{host}")
    }
}

/// Addresses the certificate must cover: every ePOS register's printer host.
pub async fn wanted_hosts(pool: &PgPool) -> AppResult<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT printer_addr FROM registers
         WHERE printer_mode = 'epos' AND printer_addr IS NOT NULL AND printer_addr <> ''",
    )
    .fetch_all(pool)
    .await?;
    let mut hosts: Vec<String> = rows.into_iter().map(|(a,)| host_of(&a)).filter(|h| !h.is_empty()).collect();
    hosts.sort();
    hosts.dedup();
    Ok(hosts)
}

pub async fn latest(pool: &PgPool) -> AppResult<Option<CertVersion>> {
    let row: Option<(i32, Vec<String>, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as("SELECT version, ips, issued_at FROM printer_certs ORDER BY version DESC LIMIT 1")
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(version, ips, issued_at)| CertVersion { version, ips, issued_at }))
}

pub async fn by_version(pool: &PgPool, version: i32) -> AppResult<Option<CertVersion>> {
    let row: Option<(i32, Vec<String>, chrono::DateTime<chrono::Utc>)> =
        sqlx::query_as("SELECT version, ips, issued_at FROM printer_certs WHERE version = $1")
            .bind(version)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|(version, ips, issued_at)| CertVersion { version, ips, issued_at }))
}

fn lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn run(dir: &Path, args: &[&str]) -> AppResult<Vec<u8>> {
    let out = Command::new("openssl")
        .args(args)
        .current_dir(dir)
        .output()
        .await
        .map_err(|e| AppError::Bad(format!("openssl nije dostupan: {e}")))?;
    if !out.status.success() {
        // Drop the key-generation progress lines ("....+++*") openssl 3 prints.
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg: Vec<&str> = stderr
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.chars().all(|c| ".+*".contains(c)))
            .collect();
        return Err(AppError::Bad(format!(
            "openssl {} nije uspio: {}",
            args.first().copied().unwrap_or(""),
            msg.join(" | ")
        )));
    }
    Ok(out.stdout)
}

/// Private CA + pfx password, created on first use. The CA key only ever
/// signs certificates for LAN receipt printers.
async fn ensure_ca(dir: &Path) -> AppResult<String> {
    tokio::fs::create_dir_all(dir).await?;
    if !dir.join("ca.key").is_file() {
        tracing::warn!(dir = %dir.display(), "printer CA key missing — creating a new CA (tablets must install the new ca.crt)");
        run(
            dir,
            &[
                "req", "-x509", "-newkey", "rsa:2048", "-sha256", "-nodes", "-days", CA_DAYS,
                "-keyout", "ca.key", "-out", "ca.pem",
                "-subj", "/O=Studio Marcela/CN=Studio Marcela Printer CA",
                "-addext", "basicConstraints=critical,CA:TRUE",
                "-addext", "keyUsage=critical,keyCertSign,cRLSign",
                "-addext", "subjectKeyIdentifier=hash",
            ],
        )
        .await?;
        let _ = tokio::fs::remove_file(dir.join("ca.crt")).await;
    }
    if !dir.join("ca.crt").is_file() {
        run(dir, &["x509", "-in", "ca.pem", "-outform", "DER", "-out", "ca.crt"]).await?;
    }
    let pw_path = dir.join("password.txt");
    let pass = match tokio::fs::read_to_string(&pw_path).await {
        Ok(p) if !p.trim().is_empty() => p.trim().to_string(),
        _ => {
            let p = format!("{:010x}", rand::random::<u64>() & 0xff_ffff_ffff);
            tokio::fs::write(&pw_path, format!("{p}\n")).await?;
            p
        }
    };
    Ok(pass)
}

/// Make sure `printers-v<N>.pfx` for the current set of printer addresses
/// exists and is the latest version in `printer_certs`; issue a new one when
/// an address was added/changed or the file vanished. Returns the current
/// version (None only while no ePOS register has an address and nothing was
/// ever issued).
pub async fn ensure_current(pool: &PgPool, dir: &str) -> AppResult<Option<CertVersion>> {
    // Absolute: openssl runs with cwd = dir (for ca.pem/ca.key/ca.srl) while
    // the work files are passed by path.
    let dir = PathBuf::from(dir);
    let dir = if dir.is_absolute() { dir } else { std::env::current_dir()?.join(dir) };
    let hosts = wanted_hosts(pool).await?;
    let latest = latest(pool).await?;
    if let Some(l) = &latest {
        if (hosts.is_empty() || l.ips == hosts) && dir.join(l.pfx_name()).is_file() {
            return Ok(Some(l.clone()));
        }
    }
    if hosts.is_empty() {
        return Ok(latest);
    }
    let _guard = lock().lock().await;
    // Re-check under the lock: a concurrent request may have just issued it.
    let latest = self::latest(pool).await?;
    if let Some(l) = &latest {
        if l.ips == hosts && dir.join(l.pfx_name()).is_file() {
            return Ok(Some(l.clone()));
        }
    }
    let pass = ensure_ca(&dir).await?;
    // Same IP set as the latest row (file was lost) → regenerate under the
    // same version; otherwise a new version.
    let version = match &latest {
        Some(l) if l.ips == hosts => l.version,
        Some(l) => l.version + 1,
        None => 1,
    };
    let san: Vec<String> = hosts.iter().map(|h| san_entry(h)).collect();
    let ext = format!(
        "basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\n\
         extendedKeyUsage=serverAuth\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n\
         subjectAltName={}\n",
        san.join(",")
    );
    let work = dir.join(format!(".issue-v{version}"));
    let _ = tokio::fs::remove_dir_all(&work).await;
    tokio::fs::create_dir_all(&work).await?;
    tokio::fs::write(work.join("printer.ext"), ext).await?;
    let w = |n: &str| work.join(n).to_string_lossy().into_owned();
    run(
        &dir,
        &[
            "req", "-new", "-newkey", "rsa:2048", "-sha256", "-nodes",
            "-keyout", &w("printer.key"), "-out", &w("printer.csr"),
            "-subj", "/O=Studio Marcela/CN=Epson ePOS pisac Studio Marcela",
        ],
    )
    .await?;
    run(
        &dir,
        &[
            "x509", "-req", "-in", &w("printer.csr"), "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
            "-days", &LEAF_DAYS.to_string(), "-sha256", "-extfile", &w("printer.ext"), "-out", &w("printer.pem"),
        ],
    )
    .await?;
    let pfx = pfx_name(version);
    let tmp_pfx = w("printers.pfx");
    run(
        &dir,
        &[
            "pkcs12", "-export", "-inkey", &w("printer.key"), "-in", &w("printer.pem"), "-certfile", "ca.pem",
            "-name", "Studio Marcela printer", "-out", &tmp_pfx, "-passout", &format!("pass:{pass}"),
            "-keypbe", "PBE-SHA1-3DES", "-certpbe", "PBE-SHA1-3DES", "-macalg", "sha1",
        ],
    )
    .await?;
    tokio::fs::rename(&tmp_pfx, dir.join(&pfx)).await?;
    // Keep the leaf (public) next to it for inspection; drop the key + csr.
    let _ = tokio::fs::rename(work.join("printer.pem"), dir.join(format!("printers-v{version}.pem"))).await;
    let _ = tokio::fs::remove_dir_all(&work).await;
    // Legacy name served by older links.
    let _ = tokio::fs::copy(dir.join(&pfx), dir.join("printers.pfx")).await;

    let now = chrono::Utc::now();
    sqlx::query(
        "INSERT INTO printer_certs (version, ips, issued_at, not_after) VALUES ($1, $2, $3, $4)
         ON CONFLICT (version) DO UPDATE SET ips = EXCLUDED.ips, issued_at = EXCLUDED.issued_at, not_after = EXCLUDED.not_after",
    )
    .bind(version)
    .bind(&hosts)
    .bind(now)
    .bind(now + chrono::Duration::days(LEAF_DAYS))
    .execute(pool)
    .await?;
    tracing::info!(version, ips = ?hosts, "issued printer certificate");
    Ok(Some(CertVersion { version, ips: hosts, issued_at: now }))
}
