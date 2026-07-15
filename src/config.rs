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
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
