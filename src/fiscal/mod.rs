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
    /// Napojnica: (amount, payment method). Outside the total and the ZKI;
    /// reported through the dedicated Napojnica element.
    pub tip: Option<(Decimal, PaymentMethod)>,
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

/// Build the canonical (exc-C14N-shaped) RacunZahtjev element, unsigned.
fn build_racun_zahtjev(ctx: &FiscalContext, inv: &FiscalInvoice, zki: &str, msg_id: &Uuid) -> String {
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
    // Napojnica (since 2024): appended after NakDost per the f73 schema.
    let tip = match &inv.tip {
        Some((amount, method)) if !amount.is_zero() => format!(
            "<tns:Napojnica><tns:iznosNapojnice>{}</tns:iznosNapojnice>\
<tns:nacinPlacanjaNapojnice>{}</tns:nacinPlacanjaNapojnice></tns:Napojnica>",
            fmt_amount(*amount),
            method.fiscal_symbol()
        ),
        _ => String::new(),
    };
    format!(
        "<tns:RacunZahtjev xmlns:tns=\"{ns}\" Id=\"RacunZahtjev\">\
<tns:Zaglavlje><tns:IdPoruke>{id}</tns:IdPoruke><tns:DatumVrijeme>{now}</tns:DatumVrijeme></tns:Zaglavlje>\
<tns:Racun>\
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
{tip}\
</tns:Racun>\
</tns:RacunZahtjev>",
        ns = NS_F73,
        id = msg_id,
        now = fmt_datetime(Utc::now()),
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
        tip = tip,
    )
}

pub struct CisResponse {
    pub jir: Option<String>,
    pub error: Option<String>,
}

fn between<'a>(haystack: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let s = haystack.find(start)? + start.len();
    let e = haystack[s..].find(end)? + s;
    Some(&haystack[s..e])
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
    let signed = xmldsig::sign_enveloped(&unsigned, "RacunZahtjev", &ctx.key, &ctx.cert)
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
        .header("SOAPAction", "http://www.apis-it.hr/fin/2012/services/FiskalizacijaService/racuni")
        .body(envelope)
        .send()
        .await
        .map_err(|e| AppError::Fiscal(format!("CIS nedostupan: {e}")))?;

    let body = resp.text().await.map_err(|e| AppError::Fiscal(e.to_string()))?;
    let jir = between(&body, "<tns:Jir>", "</tns:Jir>").map(str::to_string);
    let code = between(&body, "<tns:SifraGreske>", "</tns:SifraGreske>");
    let error = between(&body, "<tns:PorukaGreske>", "</tns:PorukaGreske>")
        .or_else(|| between(&body, "faultstring>", "</"))
        .map(|msg| match code {
            Some(c) => format!("{c}: {msg}"),
            None => msg.to_string(),
        });
    if error.is_some() {
        tracing::debug!(response = %body, "CIS error response");
    }
    Ok(CisResponse { jir, error })
}

/// Fiscalize one stored invoice (by id): loads context, sends, stores JIR/error.
/// `late` marks NakDost (retry after the sale).
pub async fn fiscalize_stored_invoice(
    pool: &PgPool,
    client: &reqwest::Client,
    invoice_id: i64,
    late: bool,
) -> AppResult<Option<String>> {
    let row: Option<(i64, DateTime<Utc>, i32, String, i32, Decimal, PaymentMethod, Option<String>, String, Decimal, Option<PaymentMethod>, Decimal)> =
        sqlx::query_as(
            "SELECT i.company_id, i.issued_at, i.number, o.premises_code, r.device_code,
                    i.total, i.payment_method, u.oib, COALESCE(i.zki, ''),
                    i.tip_amount, i.tip_method, i.voucher_amount
             FROM invoices i
             JOIN offices o ON o.id = i.office_id
             JOIN registers r ON r.id = i.register_id
             JOIN users u ON u.id = i.user_id
             WHERE i.id = $1 AND i.jir IS NULL AND NOT i.is_b2b",
        )
        .bind(invoice_id)
        .fetch_optional(pool)
        .await?;
    let Some((company_id, issued_at, number, premises, device, total, payment, oper_oib, zki, tip_amount, tip_method, voucher_amount)) = row
    else {
        return Ok(None);
    };
    // Poklon bon: any part paid by a voucher reports NacinPlac "O" (ostalo);
    // the stored payment_method keeps the method of the cash/card remainder
    // for the drawer and the reports.
    let payment = if voucher_amount.is_zero() { payment } else { PaymentMethod::Other };
    let Some(ctx) = FiscalContext::load(pool, company_id).await? else { return Ok(None) };

    // VAT lines from stored items, grouped by rate.
    let vat_rows: Vec<(Decimal, Decimal)> = sqlx::query_as(
        "SELECT vat_rate, SUM(line_total)::numeric FROM invoice_items WHERE invoice_id = $1 GROUP BY vat_rate",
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
        operator_oib: oper_oib.unwrap_or_else(|| ctx.company_oib.clone()),
        late_delivery: late,
        tip: (!tip_amount.is_zero()).then(|| (tip_amount, tip_method.unwrap_or(payment))),
    };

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

/// Background sweeper: retry unfiscalized invoices (ZKI set, no JIR) with NakDost=true.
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
