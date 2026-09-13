//! Croatian fiscalization (Fiskalizacija, CIS) — schema f73.
//!
//! Flow: compute ZKI locally (works offline), store it on the invoice,
//! then try to obtain a JIR from CIS. If CIS is unreachable the invoice is
//! legal with ZKI only; a background sweeper retries with NakDost=true
//! within the mandated 48h window.

mod xmldsig;
#[cfg(test)]
mod tests;

use chrono::{DateTime, Utc};
use chrono_tz::Europe::Zagreb;
use openssl::hash::{hash, MessageDigest};
use openssl::pkcs12::Pkcs12;
use openssl::pkey::{PKey, Private};
use openssl::sign::Signer;
use openssl::x509::X509;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::{round2, PaymentMethod};
use crate::error::{AppError, AppResult};

const URL_PROD: &str = "https://cis.porezna-uprava.hr:8449/FiskalizacijaService";
const URL_TEST: &str = "https://cistest.apis-it.hr:8449/FiskalizacijaServiceTest";
pub const NS_F73: &str = "http://www.apis-it.hr/fin/2012/types/f73";

pub struct FiscalContext {
    pub company_oib: String,
    pub vat_liable: bool,
    pub env: String, // test | production | disabled
    pub key: PKey<Private>,
    pub cert: X509,
}

impl FiscalContext {
    /// Load a company's fiscal identity from the DB (PKCS#12 stored as bytea).
    pub async fn load(pool: &PgPool, company_id: i64) -> AppResult<Option<Self>> {
        let row: Option<(String, bool, String, Option<Vec<u8>>, Option<String>)> = sqlx::query_as(
            "SELECT oib, vat_liable, fiscal_env, fiscal_cert_p12, fiscal_cert_pass
             FROM companies WHERE id = $1",
        )
        .bind(company_id)
        .fetch_optional(pool)
        .await?;
        let Some((oib, vat_liable, env, p12, pass)) = row else { return Ok(None) };
        if env == "disabled" {
            return Ok(None);
        }
        let (Some(p12), Some(pass)) = (p12, pass) else {
            return Err(AppError::Fiscal("tvrtka nema učitan fiskalni certifikat".into()));
        };
        let parsed = Pkcs12::from_der(&p12)
            .and_then(|p| p.parse2(&pass))
            .map_err(|e| AppError::Fiscal(format!("certifikat se ne može otvoriti: {e}")))?;
        let (Some(key), Some(cert)) = (parsed.pkey, parsed.cert) else {
            return Err(AppError::Fiscal("certifikat ne sadrži ključ".into()));
        };
        Ok(Some(Self { company_oib: oib.trim().to_string(), vat_liable, env, key, cert }))
    }

    fn endpoint(&self) -> &'static str {
        if self.env == "production" { URL_PROD } else { URL_TEST }
    }
}

pub struct FiscalInvoice {
    pub issued_at: DateTime<Utc>,
    pub number: i32,          // BrOznRac
    pub premises_code: String, // OznPosPr
    pub device_code: i32,     // OznNapUr
    pub total: Decimal,
    pub vat_lines: Vec<(Decimal, Decimal, Decimal)>, // (rate %, base, amount)
    pub payment: PaymentMethod,
    pub operator_oib: String,
    pub late_delivery: bool, // NakDost
}

/// Napojnica for an already fiscalized receipt: reported through the
/// dedicated `napojnica` CIS method (NapojnicaZahtjev), never inside the
/// receipt message — spec v2.5+ §2.3. Outside the total and the ZKI.
pub struct FiscalTip {
    pub amount: Decimal,
    pub method: PaymentMethod,
}

/// Amounts in fiscal messages: dot decimal, exactly 2 places, no grouping.
pub fn fmt_amount(v: Decimal) -> String {
    format!("{:.2}", round2(v))
}

/// DatVrijeme: dd.MM.yyyyTHH:mm:ss in Europe/Zagreb.
pub fn fmt_datetime(t: DateTime<Utc>) -> String {
    t.with_timezone(&Zagreb).format("%d.%m.%YT%H:%M:%S").to_string()
}

/// ZKI = md5_hex( rsa_sha256_sign( oib + "dd.MM.yyyy HH:mm:ss" + number + premises + device + total ) )
/// RSA-SHA256 per spec v2.7; RSA-SHA1 is rejected in TEST since 1.7.2026 and
/// in production from 1.1.2027.
pub fn compute_zki(ctx: &FiscalContext, inv: &FiscalInvoice) -> AppResult<String> {
    let input = format!(
        "{}{}{}{}{}{}",
        ctx.company_oib,
        inv.issued_at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M:%S"),
        inv.number,
        inv.premises_code,
        inv.device_code,
        fmt_amount(inv.total),
    );
    let mut signer = Signer::new(MessageDigest::sha256(), &ctx.key)
        .map_err(|e| AppError::Fiscal(e.to_string()))?;
    signer.update(input.as_bytes()).map_err(|e| AppError::Fiscal(e.to_string()))?;
    let sig = signer.sign_to_vec().map_err(|e| AppError::Fiscal(e.to_string()))?;
    let digest = hash(MessageDigest::md5(), &sig).map_err(|e| AppError::Fiscal(e.to_string()))?;
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The `<tns:Racun>` body shared by RacunZahtjev and NapojnicaZahtjev
/// (`extra` is appended after NakDost — the Napojnica element).
fn racun_body(ctx: &FiscalContext, inv: &FiscalInvoice, zki: &str, extra: &str) -> String {
    let mut pdv = String::new();
    if ctx.vat_liable && !inv.vat_lines.is_empty() {
        pdv.push_str("<tns:Pdv>");
        for (rate, base, amount) in &inv.vat_lines {
            pdv.push_str(&format!(
                "<tns:Porez><tns:Stopa>{}</tns:Stopa><tns:Osnovica>{}</tns:Osnovica><tns:Iznos>{}</tns:Iznos></tns:Porez>",
                fmt_amount(*rate),
                fmt_amount(*base),
                fmt_amount(*amount)
            ));
        }
        pdv.push_str("</tns:Pdv>");
    }
    format!(
        "<tns:Racun>\
<tns:Oib>{oib}</tns:Oib>\
<tns:USustPdv>{vat}</tns:USustPdv>\
<tns:DatVrijeme>{dat}</tns:DatVrijeme>\
<tns:OznSlijed>N</tns:OznSlijed>\
<tns:BrRac><tns:BrOznRac>{num}</tns:BrOznRac><tns:OznPosPr>{pos}</tns:OznPosPr><tns:OznNapUr>{dev}</tns:OznNapUr></tns:BrRac>\
{pdv}\
<tns:IznosUkupno>{total}</tns:IznosUkupno>\
<tns:NacinPlac>{pay}</tns:NacinPlac>\
<tns:OibOper>{oper}</tns:OibOper>\
<tns:ZastKod>{zki}</tns:ZastKod>\
<tns:NakDost>{nak}</tns:NakDost>\
{extra}\
</tns:Racun>",
        oib = esc(&ctx.company_oib),
        vat = ctx.vat_liable,
        dat = fmt_datetime(inv.issued_at),
        num = inv.number,
        pos = esc(&inv.premises_code),
        dev = inv.device_code,
        pdv = pdv,
        total = fmt_amount(inv.total),
        pay = inv.payment.fiscal_symbol(),
        oper = esc(&inv.operator_oib),
        zki = zki,
        nak = inv.late_delivery,
        extra = extra,
    )
}

/// Build the canonical (exc-C14N-shaped) RacunZahtjev element, unsigned.
fn build_racun_zahtjev(ctx: &FiscalContext, inv: &FiscalInvoice, zki: &str, msg_id: &Uuid) -> String {
    format!(
        "<tns:RacunZahtjev xmlns:tns=\"{ns}\" Id=\"RacunZahtjev\">\
<tns:Zaglavlje><tns:IdPoruke>{id}</tns:IdPoruke><tns:DatumVrijeme>{now}</tns:DatumVrijeme></tns:Zaglavlje>\
{racun}\
</tns:RacunZahtjev>",
        ns = NS_F73,
        id = msg_id,
        now = fmt_datetime(Utc::now()),
        racun = racun_body(ctx, inv, zki, ""),
    )
}

/// Build the canonical NapojnicaZahtjev element, unsigned: the fiscalized
/// receipt's data (must match what CIS holds, else s010) plus the tip.
fn build_napojnica_zahtjev(
    ctx: &FiscalContext,
    inv: &FiscalInvoice,
    zki: &str,
    tip: &FiscalTip,
    msg_id: &Uuid,
) -> String {
    let napojnica = format!(
        "<tns:Napojnica><tns:iznosNapojnice>{}</tns:iznosNapojnice>\
<tns:nacinPlacanjaNapojnice>{}</tns:nacinPlacanjaNapojnice></tns:Napojnica>",
        fmt_amount(tip.amount),
        tip.method.fiscal_symbol()
    );
    format!(
        "<tns:NapojnicaZahtjev xmlns:tns=\"{ns}\" Id=\"NapojnicaZahtjev\">\
<tns:Zaglavlje><tns:IdPoruke>{id}</tns:IdPoruke><tns:DatumVrijeme>{now}</tns:DatumVrijeme></tns:Zaglavlje>\
{racun}\
</tns:NapojnicaZahtjev>",
        ns = NS_F73,
        id = msg_id,
        now = fmt_datetime(Utc::now()),
        racun = racun_body(ctx, inv, zki, &napojnica),
    )
}

pub struct CisResponse {
    pub jir: Option<String>,
    /// NapojnicaOdgovor confirmation code (p002) — None for receipt messages.
    pub code: Option<String>,
    pub error: Option<String>,
}

fn between<'a>(haystack: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let s = haystack.find(start)? + start.len();
    let e = haystack[s..].find(end)? + s;
    Some(&haystack[s..e])
}

/// Sign `unsigned` (root element `root`), wrap it in a SOAP envelope and post
/// it to CIS; the response is parsed for JIR / confirmation code / error.
async fn post_to_cis(
    client: &reqwest::Client,
    ctx: &FiscalContext,
    unsigned: &str,
    root: &str,
    action: &str,
) -> AppResult<CisResponse> {
    let signed = xmldsig::sign_enveloped(unsigned, root, &ctx.key, &ctx.cert)
        .map_err(|e| AppError::Fiscal(format!("XML potpis: {e}")))?;
    let envelope = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<soapenv:Envelope xmlns:soapenv=\"http://schemas.xmlsoap.org/soap/envelope/\">\
<soapenv:Body>{signed}</soapenv:Body></soapenv:Envelope>"
    );

    tracing::debug!(request = %envelope, "CIS request");
    let resp = client
        .post(ctx.endpoint())
        .header("Content-Type", "text/xml; charset=UTF-8")
        .header("SOAPAction", format!("http://www.apis-it.hr/fin/2012/services/FiskalizacijaService/{action}"))
        .body(envelope)
        .send()
        .await
        .map_err(|e| AppError::Fiscal(format!("CIS nedostupan: {e}")))?;

    let body = resp.text().await.map_err(|e| AppError::Fiscal(e.to_string()))?;
    let jir = between(&body, "<tns:Jir>", "</tns:Jir>").map(str::to_string);
    let code = between(&body, "<tns:SifraPoruke>", "</tns:SifraPoruke>").map(str::to_string);
    let err_code = between(&body, "<tns:SifraGreske>", "</tns:SifraGreske>");
    let error = between(&body, "<tns:PorukaGreske>", "</tns:PorukaGreske>")
        .or_else(|| between(&body, "faultstring>", "</"))
        .map(|msg| match err_code {
            Some(c) => format!("{c}: {msg}"),
            None => msg.to_string(),
        });
    if error.is_some() {
        tracing::debug!(response = %body, "CIS error response");
    }
    Ok(CisResponse { jir, code, error })
}

/// Send the signed RacunZahtjev to CIS and extract the JIR.
pub async fn send_to_cis(
    client: &reqwest::Client,
    ctx: &FiscalContext,
    inv: &FiscalInvoice,
    zki: &str,
) -> AppResult<CisResponse> {
    let msg_id = Uuid::new_v4();
    let unsigned = build_racun_zahtjev(ctx, inv, zki, &msg_id);
    post_to_cis(client, ctx, &unsigned, "RacunZahtjev", "racuni").await
}

/// Send the NapojnicaZahtjev for a fiscalized receipt; Ok(()) on p002.
pub async fn send_tip_to_cis(
    client: &reqwest::Client,
    ctx: &FiscalContext,
    inv: &FiscalInvoice,
    zki: &str,
    tip: &FiscalTip,
) -> AppResult<()> {
    let msg_id = Uuid::new_v4();
    let unsigned = build_napojnica_zahtjev(ctx, inv, zki, tip, &msg_id);
    let resp = post_to_cis(client, ctx, &unsigned, "NapojnicaZahtjev", "napojnica").await?;
    match (resp.code.as_deref(), resp.error) {
        (Some("p002"), _) => Ok(()),
        (_, Some(e)) => Err(AppError::Fiscal(e)),
        (other, None) => Err(AppError::Fiscal(format!(
            "CIS nije potvrdio napojnicu (odgovor: {})",
            other.unwrap_or("bez šifre")
        ))),
    }
}

/// Everything CIS needs about a stored receipt, loaded once and shared by
/// the receipt and the tip messages (the tip message must repeat the
/// receipt's data exactly).
struct StoredInvoice {
    company_id: i64,
    inv: FiscalInvoice,
    zki: String,
    tip: Option<FiscalTip>,
}

/// `late` = NakDost on the receipt message. For a tip sent after the JIR the
/// caller passes what the receipt was sent with (see `fiscalize_tip`).
async fn load_stored_invoice(pool: &PgPool, invoice_id: i64, late: bool) -> AppResult<Option<StoredInvoice>> {
    let row: Option<(i64, DateTime<Utc>, i32, String, i32, Decimal, PaymentMethod, Option<String>, String, Decimal, Option<PaymentMethod>, Decimal, bool, String)> =
        sqlx::query_as(
            "SELECT i.company_id, i.issued_at, i.number, o.premises_code, r.device_code,
                    i.total, i.payment_method, u.oib, COALESCE(i.zki, ''),
                    i.tip_amount, i.tip_method, i.voucher_amount, c.vat_liable, c.oib
             FROM invoices i
             JOIN offices o ON o.id = i.office_id
             JOIN registers r ON r.id = i.register_id
             JOIN users u ON u.id = i.user_id
             JOIN companies c ON c.id = i.company_id
             WHERE i.id = $1 AND NOT i.is_b2b",
        )
        .bind(invoice_id)
        .fetch_optional(pool)
        .await?;
    let Some((company_id, issued_at, number, premises, device, total, payment, oper_oib, zki, tip_amount, tip_method, voucher_amount, _vat_liable, company_oib)) = row
    else {
        return Ok(None);
    };
    // Poklon bon: any part paid by a voucher reports NacinPlac "O" (ostalo);
    // the stored payment_method keeps the method of the cash/card remainder
    // for the drawer and the reports.
    let payment = if voucher_amount.is_zero() { payment } else { PaymentMethod::Other };

    // VAT lines from stored items, grouped by rate.
    let vat_rows: Vec<(Decimal, Decimal)> = sqlx::query_as(
        "SELECT vat_rate, SUM(line_total)::numeric FROM invoice_items WHERE invoice_id = $1 GROUP BY vat_rate ORDER BY vat_rate",
    )
    .bind(invoice_id)
    .fetch_all(pool)
    .await?;
    // Item lines don't carry the invoice-level discount; scale them so the
    // VAT breakdown matches the charged total.
    let items_sum: Decimal = vat_rows.iter().map(|(_, s)| *s).sum();
    let factor = if items_sum.is_zero() { Decimal::ONE } else { total / items_sum };
    let vat_lines = vat_rows
        .into_iter()
        .map(|(rate, gross)| {
            let charged = round2(gross * factor);
            let (base, vat) = crate::domain::vat_split(charged, rate);
            (rate, base, vat)
        })
        .collect();

    let inv = FiscalInvoice {
        issued_at,
        number,
        premises_code: premises,
        device_code: device,
        total,
        vat_lines,
        payment,
        operator_oib: oper_oib.unwrap_or_else(|| company_oib.trim().to_string()),
        late_delivery: late,
    };
    let tip = (!tip_amount.is_zero()).then(|| FiscalTip {
        amount: tip_amount,
        // A tip is never paid by voucher: cash unless recorded otherwise.
        method: tip_method.unwrap_or(PaymentMethod::Cash),
    });
    Ok(Some(StoredInvoice { company_id, inv, zki, tip }))
}

/// Fiscalize one stored invoice (by id): loads context, sends, stores JIR/error.
/// `late` marks NakDost (retry after the sale). A tip recorded on the receipt
/// is reported right after the JIR arrives (its own message, see spec §2.3).
pub async fn fiscalize_stored_invoice(
    pool: &PgPool,
    client: &reqwest::Client,
    invoice_id: i64,
    late: bool,
) -> AppResult<Option<String>> {
    let pending: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM invoices WHERE id = $1 AND jir IS NULL AND NOT is_b2b")
            .bind(invoice_id)
            .fetch_optional(pool)
            .await?;
    if pending.is_none() {
        return Ok(None);
    }
    let Some(stored) = load_stored_invoice(pool, invoice_id, late).await? else { return Ok(None) };
    let Some(ctx) = FiscalContext::load(pool, stored.company_id).await? else { return Ok(None) };
    let StoredInvoice { inv, zki, tip, .. } = stored;

    let zki = if zki.is_empty() { compute_zki(&ctx, &inv)? } else { zki };
    let result = send_to_cis(client, &ctx, &inv, &zki).await;

    match result {
        Ok(CisResponse { jir: Some(jir), .. }) => {
            sqlx::query(
                "UPDATE invoices SET zki = $2, jir = $3, fiscalized_at = now(),
                        fiscal_attempts = fiscal_attempts + 1, fiscal_error = NULL WHERE id = $1",
            )
            .bind(invoice_id)
            .bind(&zki)
            .bind(&jir)
            .execute(pool)
            .await?;
            if let Some(tip) = tip {
                // Same session, same receipt data; failure lands in tip_error
                // and the sweeper retries within the 2-day window.
                if let Err(e) = report_tip(pool, client, &ctx, invoice_id, &inv, &zki, &tip).await {
                    tracing::warn!(invoice = invoice_id, error = %e, "napojnica not confirmed yet");
                }
            }
            Ok(Some(jir))
        }
        Ok(CisResponse { error, .. }) => {
            let msg = error.unwrap_or_else(|| "CIS nije vratio JIR".into());
            record_failure(pool, invoice_id, &zki, &msg).await?;
            Err(AppError::Fiscal(msg))
        }
        Err(e) => {
            record_failure(pool, invoice_id, &zki, &e.to_string()).await?;
            Err(e)
        }
    }
}

async fn record_failure(pool: &PgPool, invoice_id: i64, zki: &str, msg: &str) -> AppResult<()> {
    sqlx::query(
        "UPDATE invoices SET zki = $2, fiscal_attempts = fiscal_attempts + 1, fiscal_error = $3 WHERE id = $1",
    )
    .bind(invoice_id)
    .bind(zki)
    .bind(msg)
    .execute(pool)
    .await?;
    Ok(())
}

/// Send the tip message and record the outcome on the invoice.
async fn report_tip(
    pool: &PgPool,
    client: &reqwest::Client,
    ctx: &FiscalContext,
    invoice_id: i64,
    inv: &FiscalInvoice,
    zki: &str,
    tip: &FiscalTip,
) -> AppResult<()> {
    match send_tip_to_cis(client, ctx, inv, zki, tip).await {
        Ok(()) => {
            sqlx::query(
                "UPDATE invoices SET tip_fiscalized_at = now(), tip_error = NULL,
                        tip_attempts = tip_attempts + 1 WHERE id = $1",
            )
            .bind(invoice_id)
            .execute(pool)
            .await?;
            Ok(())
        }
        Err(e) => {
            sqlx::query("UPDATE invoices SET tip_error = $2, tip_attempts = tip_attempts + 1 WHERE id = $1")
                .bind(invoice_id)
                .bind(e.to_string())
                .execute(pool)
                .await?;
            Err(e)
        }
    }
}

/// Days CIS accepts a tip after the receipt date (s009 beyond that).
pub const TIP_WINDOW_DAYS: i64 = 2;

/// Whether a tip for a receipt issued at `issued_at` can still be reported
/// (calendar days in Zagreb time: the receipt date may be at most 2 days
/// before today).
pub fn tip_window_open(issued_at: DateTime<Utc>) -> bool {
    let issued = issued_at.with_timezone(&Zagreb).date_naive();
    let today = Utc::now().with_timezone(&Zagreb).date_naive();
    (today - issued).num_days() <= TIP_WINDOW_DAYS
}

/// Report the tip of an already fiscalized receipt (added after the sale, or
/// a retry). Ok(true) = confirmed by CIS, Ok(false) = nothing to do
/// (no tip, no JIR yet, fiscalization disabled, already confirmed).
pub async fn fiscalize_tip(pool: &PgPool, client: &reqwest::Client, invoice_id: i64) -> AppResult<bool> {
    // NakDost of the tip message mirrors the receipt's: the first attempt is
    // immediate (false); anything that needed the sweeper or a manual retry
    // was sent late.
    let row: Option<(bool,)> = sqlx::query_as(
        "SELECT fiscal_attempts > 1 FROM invoices
         WHERE id = $1 AND jir IS NOT NULL AND tip_amount <> 0 AND tip_fiscalized_at IS NULL AND NOT is_b2b",
    )
    .bind(invoice_id)
    .fetch_optional(pool)
    .await?;
    let Some((late,)) = row else { return Ok(false) };
    let Some(stored) = load_stored_invoice(pool, invoice_id, late).await? else { return Ok(false) };
    let Some(ctx) = FiscalContext::load(pool, stored.company_id).await? else { return Ok(false) };
    let StoredInvoice { inv, zki, tip, .. } = stored;
    let Some(tip) = tip else { return Ok(false) };
    if !tip_window_open(inv.issued_at) {
        let msg = format!("Rok za prijavu napojnice ({TIP_WINDOW_DAYS} dana od izdavanja računa) je istekao.");
        sqlx::query("UPDATE invoices SET tip_error = $2 WHERE id = $1")
            .bind(invoice_id)
            .bind(&msg)
            .execute(pool)
            .await?;
        return Err(AppError::Fiscal(msg));
    }
    report_tip(pool, client, &ctx, invoice_id, &inv, &zki, &tip).await?;
    Ok(true)
}

/// Background sweeper: retry unfiscalized invoices (ZKI set, no JIR) with
/// NakDost=true, then tips still unconfirmed on fiscalized receipts (inside
/// the 2-day window; older ones stay flagged on the dashboard).
pub async fn retry_sweeper(pool: PgPool, client: reqwest::Client, interval_secs: u64) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(interval_secs));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let pending: Vec<(i64,)> = match sqlx::query_as(
            "SELECT i.id FROM invoices i JOIN companies c ON c.id = i.company_id
             WHERE i.jir IS NULL AND i.zki IS NOT NULL AND NOT i.is_b2b
               AND c.fiscal_env <> 'disabled' AND c.fiscal_cert_p12 IS NOT NULL
             ORDER BY i.id LIMIT 25",
        )
        .fetch_all(&pool)
        .await
        {
            Ok(rows) => rows,
            Err(e) => {
                tracing::error!(error = %e, "fiscal sweeper query failed");
                continue;
            }
        };
        for (id,) in pending {
            match fiscalize_stored_invoice(&pool, &client, id, true).await {
                Ok(Some(jir)) => tracing::info!(invoice = id, jir, "late fiscalization OK"),
                Ok(None) => {}
                Err(e) => tracing::warn!(invoice = id, error = %e, "late fiscalization failed"),
            }
        }

        let tips: Vec<(i64,)> = match sqlx::query_as(
            "SELECT i.id FROM invoices i JOIN companies c ON c.id = i.company_id
             WHERE i.jir IS NOT NULL AND i.tip_amount <> 0 AND i.tip_fiscalized_at IS NULL AND NOT i.is_b2b
               AND c.fiscal_env <> 'disabled' AND c.fiscal_cert_p12 IS NOT NULL
               AND (i.issued_at AT TIME ZONE 'Europe/Zagreb')::date >= (now() AT TIME ZONE 'Europe/Zagreb')::date - $1
             ORDER BY i.id LIMIT 25",
        )
        .bind(TIP_WINDOW_DAYS as i32)
        .fetch_all(&pool)
        .await
        {
            Ok(rows) => rows,
            Err(e) => {
                tracing::error!(error = %e, "tip sweeper query failed");
                continue;
            }
        };
        for (id,) in tips {
            match fiscalize_tip(&pool, &client, id).await {
                Ok(true) => tracing::info!(invoice = id, "napojnica confirmed (late)"),
                Ok(false) => {}
                Err(e) => tracing::warn!(invoice = id, error = %e, "napojnica report failed"),
            }
        }
    }
}

/// QR code content per the Porezna verification spec:
/// JIR when fiscalized, otherwise ZKI; datv yyyyMMdd_HHmm; izn in cents.
pub fn qr_url(jir: Option<&str>, zki: &str, issued_at: DateTime<Utc>, total: Decimal) -> String {
    let datv = issued_at.with_timezone(&Zagreb).format("%Y%m%d_%H%M");
    let cents = (round2(total) * Decimal::from(100)).trunc();
    match jir {
        Some(j) if !j.is_empty() => format!("https://porezna.gov.hr/rn?jir={j}&datv={datv}&izn={cents}"),
        _ => format!("https://porezna.gov.hr/rn?zki={zki}&datv={datv}&izn={cents}"),
    }
}
