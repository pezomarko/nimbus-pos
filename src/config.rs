use std::env;

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub bind_addr: String,
    pub jwt_secret: String,
    /// Extra CA bundle (PEM) for the CIS TLS endpoints (FINA chain).
    pub fiscal_ca_pem: Option<String>,
    /// Seconds between fiscalization retry sweeps.
    pub fiscal_retry_secs: u64,
    /// ePoslovanje.hr (Fiskalizacija 2.0 / eRačun) — default API key;
    /// a company row can override it for multi-entity setups.
    pub eposlovanje_api_key: Option<String>,
    /// "test" (test.eposlovanje.hr) or "production" (eracun.eposlovanje.hr).
    pub eposlovanje_env: String,
    /// softwareId sent with every eDocument.
    pub eposlovanje_software_id: String,
    /// Optional path secret for CloudPRNT polling: printers must call
    /// /cloudprnt/{secret} instead of the open /cloudprnt endpoint.
    pub cloudprnt_secret: Option<String>,
    /// SMTP submission for invoice email (STARTTLS on 587, same relay shape
    /// as studiomarcela-rs); disabled while SMTP_HOST is empty.
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_username: String,
    pub smtp_password: String,
    /// From address — its domain's SPF/DKIM must authorize the relay, so the
    /// POS host name is irrelevant for deliverability.
    pub smtp_from: String,
    /// Public base URL of this instance (print deep links, web-order links).
    pub public_url: String,
    /// Base URL printed on gift vouchers (QR + "provjera valjanosti" link):
    /// the customer-facing brand site, e.g. https://studiomarcela.hr, whose
    /// `/bon/{code}` page reads this POS. Empty = PUBLIC_URL (28.9.2026).
    pub voucher_public_url: String,
    /// Directory with the printer certificate bundle served from the Pisač
    /// page (`ca.crt` for the tablets, `printers.pfx` + `password.txt` for the
    /// Epson printers); see deploy/printer-cert/make_printer_cert.sh.
    pub printer_cert_dir: String,
    /// Keys accepted by the loyalty API (`X-API-Key`); empty = API disabled.
    pub api_keys: Vec<String>,
    /// Brand that API-created customers join when their card isn't in the registry.
    pub loyalty_brand_id: i64,
    /// Nimbus Booking REST base (e.g. https://nimbus-development.hr/resources) +
    /// a full-scope booking API key: the accountant package pulls the month's
    /// šihterice (work-hours) from it. Empty = šihterice skipped.
    pub booking_url: String,
    pub booking_api_key: String,
}

impl Config {
    pub fn from_env() -> Self {
        let jwt_secret = env::var("JWT_SECRET").unwrap_or_else(|_| {
            tracing::warn!("JWT_SECRET not set — using a random secret; logins reset on restart");
            use rand::Rng;
            let bytes: [u8; 32] = rand::thread_rng().gen();
            hex(&bytes)
        });
        Self {
            database_url: env::var("DATABASE_URL")
                .unwrap_or_else(|_| "postgres://localhost/nimbus_pos".into()),
            bind_addr: env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".into()),
            jwt_secret,
            fiscal_ca_pem: env::var("FISCAL_CA_PEM").ok(),
            fiscal_retry_secs: env::var("FISCAL_RETRY_SECS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(120),
            eposlovanje_api_key: env::var("EPOSLOVANJE_API_KEY").ok().filter(|v| !v.trim().is_empty()),
            eposlovanje_env: env::var("EPOSLOVANJE_ENV").unwrap_or_else(|_| "test".into()),
            eposlovanje_software_id: env::var("EPOSLOVANJE_SOFTWARE_ID")
                .unwrap_or_else(|_| "NIMBUS-POS-1".into()),
            printer_cert_dir: env::var("PRINTER_CERT_DIR").unwrap_or_else(|_| "printer-cert".into()),
            cloudprnt_secret: env::var("CLOUDPRNT_SECRET").ok().filter(|v| !v.trim().is_empty()),
            smtp_host: env::var("SMTP_HOST").unwrap_or_default(),
            smtp_port: env::var("SMTP_PORT").ok().and_then(|v| v.parse().ok()).unwrap_or(587),
            smtp_username: env::var("SMTP_USERNAME").unwrap_or_default(),
            smtp_password: env::var("SMTP_PASSWORD").unwrap_or_default(),
            smtp_from: env::var("SMTP_FROM").unwrap_or_default(),
            public_url: env::var("PUBLIC_URL")
                .ok()
                .map(|v| v.trim().trim_end_matches('/').to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    format!("http://{}", env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".into()))
                }),
            voucher_public_url: env::var("VOUCHER_PUBLIC_URL")
                .ok()
                .map(|v| v.trim().trim_end_matches('/').to_string())
                .unwrap_or_default(),
            api_keys: env::var("API_KEYS")
                .unwrap_or_default()
                .split([',', ' ', ';'])
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(str::to_string)
                .collect(),
            loyalty_brand_id: env::var("LOYALTY_BRAND_ID").ok().and_then(|v| v.parse().ok()).unwrap_or(1),
            booking_url: env::var("BOOKING_URL")
                .ok()
                .map(|v| v.trim().trim_end_matches('/').to_string())
                .unwrap_or_default(),
            booking_api_key: env::var("BOOKING_API_KEY").ok().map(|v| v.trim().to_string()).unwrap_or_default(),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
