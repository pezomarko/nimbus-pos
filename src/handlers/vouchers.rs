//! Poklon bonovi — višenamjenski vrijednosni kuponi (čl. 7.c ZPDV).
//!
//! Every company of the brand issues the vouchers sold at its own registers
//! (web/B2B/bank-transfer sales: the brand's online issuer); every company
//! accepts any voucher of the brand. Selling a voucher is not a supply: no
//! invoice, no VAT, no fiscalization — the customer gets the voucher and a
//! non-fiscal "Potvrda o kupnji", the issuer books a liability. Redemption
//! is the redeemer's ordinary fiscal receipt with the voucher as *payment*
//! (NacinPlac "O"). Same-company redemption is internal; cross-company
//! redemption is settled monthly per (issuer, redeemer) pair with the
//! issuer's commission (eRačun) netted against the payout.
//! Plan and bookkeeping: docs/poklon-bon-plan.md.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use chrono::{DateTime, Datelike, Months, NaiveDate, Utc};
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;
use sqlx::{PgPool, Postgres, Transaction};

use crate::auth::Session;
use crate::domain::{eur, round2, PaymentMethod};
use crate::error::{AppError, AppResult};
use crate::AppState;

// ---------- codes ----------

/// Crockford base32: no I/L/O/U, so typed and printed codes survive fonts and
/// handwriting; input normalization folds O→0, I/L→1.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const BODY_LEN: usize = 8;
/// Face value bounds per the inter-company contract (čl. 4. st. 4.).
const MIN_VALUE: Decimal = Decimal::from_parts(10, 0, 0, false, 0);
const MAX_VALUE: Decimal = Decimal::from_parts(1000, 0, 0, false, 0);

pub fn normalize_code(input: &str) -> String {
    input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect()
}

/// Weighted checksum over the 8-char body, one character from the same alphabet.
fn check_char(body: &[u8]) -> u8 {
    let mut sum = 0usize;
    for (i, b) in body.iter().enumerate() {
        let v = ALPHABET.iter().position(|a| a == b).unwrap_or(0);
        sum += (i + 1) * v;
    }
    ALPHABET[sum % 32]
}

pub fn code_checks(canon: &str) -> bool {
    let b = canon.as_bytes();
    if b.len() < BODY_LEN + 1 {
        return false;
    }
    let (head, chk) = b.split_at(b.len() - 1);
    let body = &head[head.len() - BODY_LEN..];
    body.iter().all(|c| ALPHABET.contains(c)) && check_char(body) == chk[0]
}

/// Canonical code: PREFIX + 8 random chars + check char, no separators.
pub fn generate_code(prefix: &str) -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let body: Vec<u8> = (0..BODY_LEN).map(|_| ALPHABET[rng.gen_range(0..32)]).collect();
    let chk = check_char(&body);
    format!("{prefix}{}{}", String::from_utf8_lossy(&body), chk as char)
}

/// "SM-A7K3-9Q2X-M" — the printed form.
pub fn format_code(canon: &str) -> String {
    let n = canon.len();
    if n < BODY_LEN + 1 {
        return canon.to_string();
    }
    let (prefix, rest) = canon.split_at(n - BODY_LEN - 1);
    let (b1, rest) = rest.split_at(4);
    let (b2, chk) = rest.split_at(4);
    if prefix.is_empty() { format!("{b1}-{b2}-{chk}") } else { format!("{prefix}-{b1}-{b2}-{chk}") }
}

/// "SM-A7K3-····-M" — for receipts and lists (the code is a bearer secret).
pub fn mask_code(canon: &str) -> String {
    let n = canon.len();
    if n < BODY_LEN + 1 {
        return "····".to_string();
    }
    let (prefix, rest) = canon.split_at(n - BODY_LEN - 1);
    let (b1, rest) = rest.split_at(4);
    let (_, chk) = rest.split_at(4);
    if prefix.is_empty() { format!("{b1}-····-{chk}") } else { format!("{prefix}-{b1}-····-{chk}") }
}

pub(crate) fn today_zg() -> NaiveDate {
    Utc::now().with_timezone(&Zagreb).date_naive()
}

pub(crate) fn fmt_date(d: NaiveDate) -> String {
    d.format("%d.%m.%Y.").to_string()
}

pub(crate) fn fmt_dt(t: DateTime<Utc>) -> String {
    t.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string()
}

fn parse_amount(raw: &str) -> Option<Decimal> {
    raw.trim().replace(',', ".").parse::<Decimal>().ok().map(round2)
}

// ---------- brand programme settings ----------

pub struct BrandCfg {
    pub brand_name: String,
    pub prefix: String,
    pub online_issuer: Option<i64>,
    pub commission_pct: Decimal,
    pub commission_product_id: Option<i64>,
    pub validity_months: i32,
    pub reactivation_months: i32,
    pub reactivated_months: i32,
    pub terms: String,
}

fn default_prefix(brand_name: &str) -> String {
    let p: String = brand_name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_uppercase())
        .take(3)
        .collect();
    if p.is_empty() { "PB".into() } else { p }
}

pub async fn brand_cfg(pool: &PgPool, brand_id: i64) -> AppResult<BrandCfg> {
    let (name, prefix, online, pct, product, vm, rm, xm, terms): (String, String, Option<i64>, Decimal, Option<i64>, i32, i32, i32, String) =
        sqlx::query_as(
            "SELECT name, voucher_prefix, voucher_online_issuer_company_id, voucher_commission_pct,
                    voucher_commission_product_id, voucher_validity_months,
                    voucher_reactivation_months, voucher_reactivated_months, voucher_terms
             FROM brands WHERE id = $1",
        )
        .bind(brand_id)
        .fetch_one(pool)
        .await?;
    let prefix = normalize_code(&prefix);
    Ok(BrandCfg {
        prefix: if prefix.is_empty() { default_prefix(&name) } else { prefix },
        brand_name: name,
        online_issuer: online,
        commission_pct: pct,
        commission_product_id: product,
        validity_months: vm.max(1),
        reactivation_months: rm.max(0),
        reactivated_months: xm.max(1),
        terms,
    })
}

impl BrandCfg {
    /// Printed summary of the Opći uvjeti (built-in text unless overridden).
    pub fn terms_lines(&self) -> Vec<String> {
        if !self.terms.trim().is_empty() {
            return self.terms.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        }
        vec![
            format!("Vrijedi {} mj. od kupnje za sve usluge i proizvode.", self.validity_months),
            "Može se iskoristiti u više navrata; ostatak ostaje na bonu.".into(),
            format!("Istekli bon reaktivira se na zahtjev do {} mj. nakon isteka.", self.reactivation_months),
            "Nije zamjenjiv za gotovinu. Glasi na donositelja — čuvajte ga kao novac.".into(),
            "Ovo nije račun: PDV se obračunava i račun izdaje pri korištenju bona.".into(),
        ]
    }

    pub fn valid_in(&self) -> String {
        format!("Vrijedi u svim salonima {}", self.brand_name)
    }
}

// ---------- rows ----------

#[derive(sqlx::FromRow)]
pub struct VoucherRow {
    pub id: i64,
    pub brand_id: i64,
    pub issuer_company_id: i64,
    pub issuer_name: String,
    pub issuer_addr: String,
    pub issuer_street: String,
    pub issuer_city: String,
    pub issuer_iban: Option<String>,
    pub issuer_oib: String,
    pub display_number: String,
    pub code: String,
    pub face_value: Decimal,
    pub balance: Decimal,
    pub status: String,
    pub valid_until: NaiveDate,
    pub reactivation_until: NaiveDate,
    pub label: String,
    pub sold_at: DateTime<Utc>,
    pub office_name: Option<String>,
    pub sold_register_id: Option<i64>,
    pub seller: Option<String>,
    pub channel: String,
    pub payment_method: Option<PaymentMethod>,
    pub buyer_name: String,
    pub buyer_email: String,
    pub recipient_name: String,
    pub message: String,
    pub email_sent_at: Option<DateTime<Utc>>,
    pub email_error: Option<String>,
    pub note: String,
    /// Person whose loyalty card carries the voucher (optional).
    pub holder_customer_id: Option<i64>,
    pub holder_name: Option<String>,
    pub holder_card: Option<String>,
    /// Printed card the voucher is loaded on (registered to a person or not).
    pub card_uid: Option<String>,
}

const VOUCHER_SQL: &str = "
    SELECT v.id, v.brand_id, v.issuer_company_id, c.name AS issuer_name,
           trim(both ', ' FROM c.address || ', ' || c.city) AS issuer_addr,
           c.address AS issuer_street, c.city AS issuer_city, c.iban AS issuer_iban, trim(c.oib) AS issuer_oib,
           v.display_number, v.code, v.face_value, v.balance, v.status::text AS status,
           v.valid_until, v.reactivation_until, v.label, v.sold_at, o.name AS office_name,
           v.sold_register_id, u.display_name AS seller, v.channel, v.payment_method,
           v.buyer_name, v.buyer_email, v.recipient_name, v.message, v.email_sent_at, v.email_error, v.note,
           v.holder_customer_id, h.name AS holder_name, h.loyalty_card_uid AS holder_card, v.card_uid
    FROM vouchers v
    JOIN companies c ON c.id = v.issuer_company_id
    LEFT JOIN offices o ON o.id = v.sold_office_id
    LEFT JOIN users u ON u.id = v.sold_user_id
    LEFT JOIN customers h ON h.id = v.holder_customer_id";

pub async fn load_voucher(pool: &PgPool, brand_id: i64, id: i64) -> AppResult<VoucherRow> {
    sqlx::query_as::<_, VoucherRow>(&format!("{VOUCHER_SQL} WHERE v.id = $1 AND v.brand_id = $2"))
        .bind(id)
        .bind(brand_id)
        .fetch_optional(pool)
        .await?
        .ok_or(AppError::NotFound)
}

pub fn status_hr(s: &str) -> &'static str {
    match s {
        "pending" => "čeka uplatu",
        "active" => "aktivan",
        "expired" => "istekao",
        "lapsed" => "prihod (istekao)",
        "used" => "iskorišten",
        "refunded" => "vraćen",
        "void" => "poništen",
        _ => "?",
    }
}

pub fn tx_kind_hr(k: &str) -> &'static str {
    match k {
        "sale" => "Prodaja",
        "redeem" => "Iskorištenje",
        "redeem_reversal" => "Storno iskorištenja",
        "expire" => "Istek → prihod",
        "reactivate" => "Reaktivacija",
        "refund" => "Povrat",
        "void" => "Poništenje",
        _ => "?",
    }
}

/// Customer-facing check link (QR on the PDF / slip, e-mail): the brand site's
/// `/bon/{code}` page when VOUCHER_PUBLIC_URL is set, else this POS.
pub(crate) fn verify_url(state: &AppState, code: &str) -> String {
    let base = if state.config.voucher_public_url.is_empty() { &state.config.public_url } else { &state.config.voucher_public_url };
    format!("{}/bon/{}", base.trim_end_matches('/'), format_code(code))
}

/// "100 €" for whole euros, "12,50 €" otherwise — the amount on the card.
fn card_amount(v: Decimal) -> String {
    if v.fract().is_zero() { format!("{} €", v.trunc().normalize()) } else { format!("{} €", eur(v)) }
}

/// The "how to use" bullets shared by the PDF and the e-mail.
fn how_to_lines(cfg: &BrandCfg, verify: &str) -> Vec<String> {
    let short = verify.trim_start_matches("https://").trim_start_matches("http://");
    vec![
        format!("Na blagajni bilo kojeg salona {} pokažite kod ili QR s ovog bona — s mobitela je dovoljno.", cfg.brand_name),
        "Bon vrijedi za sve usluge i proizvode i može se iskoristiti u više navrata; ostatak ostaje na bonu.".into(),
        format!("Stanje i valjanost bona provjerite na {short}."),
    ]
}

// ---------- sale ----------

#[derive(Deserialize, Default)]
pub struct SellForm {
    #[serde(default)]
    pub amount: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub recipient_name: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub buyer_name: String,
    #[serde(default)]
    pub buyer_email: String,
    #[serde(default)]
    pub payment: String,
    #[serde(default)]
    pub token: String,
    /// Bonovi page only: issuer company for a bank-transfer sale.
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub issuer_company_id: Option<i64>,
    /// Bank-transfer sale: the payment has already arrived (else pending).
    /// Checkbox: "true"/"on"/"1" when ticked, absent or "" otherwise.
    #[serde(default)]
    pub paid: String,
    /// Person (loyalty card) the voucher is loaded onto — optional.
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub holder_customer_id: Option<i64>,
    /// Printed card UID (from the registry) — with or without a registered person.
    #[serde(default)]
    pub card_uid: String,
}

/// Card UID as stored in the registry: upper-case, trimmed.
pub fn norm_card(uid: &str) -> String {
    uid.trim().to_uppercase()
}

/// Registry sources a voucher may be loaded onto: a printed pool card
/// (registered or not) or a card auto-generated for an online registration.
/// A UID typed into the customer editor ('customer') or added by hand
/// ('manual') is a real card for discounts, but never a voucher carrier.
const VOUCHER_CARD_SOURCES: [&str; 2] = ["pool", "generated"];

/// A card a voucher may be bound to → its UID, or an error the cashier can act on.
async fn brand_card(pool: &PgPool, brand_id: i64, uid: &str) -> AppResult<String> {
    let uid = norm_card(uid);
    let row: Option<(String, String, bool)> =
        sqlx::query_as("SELECT uid, source, retired_at IS NOT NULL FROM loyalty_cards WHERE uid = $1 AND brand_id = $2")
            .bind(&uid)
            .bind(brand_id)
            .fetch_optional(pool)
            .await?;
    match row {
        None => Err(AppError::Bad(format!(
            "Kartica {uid} nije u registru tiskanih kartica — bon se može vezati samo na karticu iz naše serije."
        ))),
        Some((_, _, true)) => Err(AppError::Bad(format!(
            "Kartica {uid} je poništena (prijavljena kao izgubljena ili zamijenjena) — bon se ne može vezati na nju."
        ))),
        Some((_, src, _)) if !VOUCHER_CARD_SOURCES.contains(&src.as_str()) => Err(AppError::Bad(format!(
            "Kartica {uid} nije iz serije tiskanih kartica (ručno upisana) — bon se ne može vezati na nju."
        ))),
        Some((u, _, _)) => Ok(u),
    }
}

/// The holder's own registered card, but only when it is one a voucher may
/// ride on (see [`VOUCHER_CARD_SOURCES`]); otherwise the voucher stays on the
/// person alone.
async fn holder_voucher_card(pool: &PgPool, brand_id: i64, customer_id: i64) -> AppResult<Option<String>> {
    Ok(sqlx::query_as::<_, (String,)>(
        "SELECT lc.uid FROM customers c JOIN loyalty_cards lc
           ON lc.uid = upper(trim(c.loyalty_card_uid)) AND lc.brand_id = $2
         WHERE c.id = $1 AND lc.source = ANY($3)",
    )
    .bind(customer_id)
    .bind(brand_id)
    .bind(&VOUCHER_CARD_SOURCES[..])
    .fetch_optional(pool)
    .await?
    .map(|(u,)| u))
}

/// The registered owner of a card, if any.
async fn card_owner(pool: &PgPool, brand_id: i64, uid: &str) -> AppResult<Option<(i64, String)>> {
    Ok(sqlx::query_as(
        "SELECT id, name FROM customers WHERE brand_id = $1 AND active AND upper(trim(loyalty_card_uid)) = $2",
    )
    .bind(brand_id)
    .bind(norm_card(uid))
    .fetch_optional(pool)
    .await?)
}

/// A customer of the brand, or an error the cashier can act on.
async fn brand_customer(pool: &PgPool, brand_id: i64, id: i64) -> AppResult<i64> {
    let ok: Option<(i64,)> = sqlx::query_as("SELECT id FROM customers WHERE id = $1 AND brand_id = $2 AND active")
        .bind(id)
        .bind(brand_id)
        .fetch_optional(pool)
        .await?;
    ok.map(|(i,)| i).ok_or(AppError::Bad("Kupac nije pronađen.".into()))
}

fn checkbox(v: &str) -> bool {
    matches!(v.trim(), "true" | "on" | "1")
}

/// Mint a voucher inside its own transaction: issuer number, unique code,
/// ledger row. Never touches invoices, stock or invoice_counters.
pub(crate) async fn create_voucher(
    state: &AppState,
    brand_id: i64,
    user_id: Option<i64>,
    f: &SellForm,
    issuer_company_id: i64,
    office_id: Option<i64>,
    register_id: Option<i64>,
    channel: &str,
    payment: Option<PaymentMethod>,
    active: bool,
) -> AppResult<i64> {
    let amount = parse_amount(&f.amount).ok_or(AppError::Bad("Neispravan iznos bona.".into()))?;
    if amount < MIN_VALUE || amount > MAX_VALUE {
        return Err(AppError::Bad("Iznos bona mora biti između 10,00 i 1.000,00 €.".into()));
    }
    let email = f.buyer_email.trim().to_string();
    if !email.is_empty() && !email.contains('@') {
        return Err(AppError::Bad("E-mail kupca nije ispravan.".into()));
    }
    let cfg = brand_cfg(&state.pool, brand_id).await?;
    let mut holder = match f.holder_customer_id {
        Some(cid) => Some(brand_customer(&state.pool, brand_id, cid).await?),
        None => None,
    };
    // Card given → registry check; a registered card also gives the holder.
    // Holder given without a card → the holder's own card, if they have one.
    let mut card: Option<String> = None;
    if !f.card_uid.trim().is_empty() {
        let uid = brand_card(&state.pool, brand_id, &f.card_uid).await?;
        if holder.is_none() {
            holder = card_owner(&state.pool, brand_id, &uid).await?.map(|(id, _)| id);
        }
        card = Some(uid);
    } else if let Some(cid) = holder {
        card = holder_voucher_card(&state.pool, brand_id, cid).await?;
    }
    let token: Option<uuid::Uuid> = f.token.trim().parse().ok();
    if let Some(t) = token {
        let existing: Option<(i64,)> = sqlx::query_as("SELECT id FROM vouchers WHERE sale_token = $1")
            .bind(t)
            .fetch_optional(&state.pool)
            .await?;
        if let Some((id,)) = existing {
            return Ok(id);
        }
    }

    let today = today_zg();
    let valid_until = today
        .checked_add_months(Months::new(cfg.validity_months as u32))
        .unwrap_or(today);
    let reactivation_until = valid_until
        .checked_add_months(Months::new(cfg.reactivation_months as u32))
        .unwrap_or(valid_until);
    let year = today.year();

    let mut tx = state.pool.begin().await?;
    let (number,): (i32,) = sqlx::query_as(
        "INSERT INTO document_counters (company_id, kind, year, last_number) VALUES ($1, 'poklon_bon', $2, 1)
         ON CONFLICT (company_id, kind, year)
         DO UPDATE SET last_number = document_counters.last_number + 1
         RETURNING last_number",
    )
    .bind(issuer_company_id)
    .bind(year)
    .fetch_one(&mut *tx)
    .await?;
    let display_number = format!("PB-{number}/{year}");

    // A collision on the 40-bit body is astronomically unlikely; retry anyway.
    let mut voucher_id = None;
    for _ in 0..5 {
        let code = generate_code(&cfg.prefix);
        let res: Result<(i64,), sqlx::Error> = sqlx::query_as(
            "INSERT INTO vouchers (brand_id, issuer_company_id, number, year, display_number, code,
                                   face_value, balance, status, valid_until, reactivation_until, label,
                                   sold_office_id, sold_register_id, sold_user_id, channel, payment_method,
                                   sale_token, buyer_name, buyer_email, recipient_name, message, holder_customer_id, card_uid)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$7,$8::voucher_status,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23)
             RETURNING id",
        )
        .bind(brand_id)
        .bind(issuer_company_id)
        .bind(number)
        .bind(year)
        .bind(&display_number)
        .bind(&code)
        .bind(amount)
        .bind(if active { "active" } else { "pending" })
        .bind(valid_until)
        .bind(reactivation_until)
        .bind(f.label.trim())
        .bind(office_id)
        .bind(register_id)
        .bind(user_id)
        .bind(channel)
        .bind(payment)
        .bind(token)
        .bind(f.buyer_name.trim())
        .bind(&email)
        .bind(f.recipient_name.trim())
        .bind(f.message.trim())
        .bind(holder)
        .bind(&card)
        .fetch_one(&mut *tx)
        .await;
        match res {
            Ok((id,)) => {
                voucher_id = Some(id);
                break;
            }
            Err(sqlx::Error::Database(e)) if e.constraint() == Some("vouchers_code_key") => continue,
            Err(e) => return Err(e.into()),
        }
    }
    let Some(voucher_id) = voucher_id else {
        return Err(AppError::Bad("Nije moguće generirati jedinstveni kod bona — pokušajte ponovno.".into()));
    };
    if active {
        sqlx::query(
            "INSERT INTO voucher_transactions (voucher_id, kind, amount, balance_after, company_id, office_id, register_id, user_id, note)
             VALUES ($1, 'sale', $2, $2, $3, $4, $5, $6, $7)",
        )
        .bind(voucher_id)
        .bind(amount)
        .bind(issuer_company_id)
        .bind(office_id)
        .bind(register_id)
        .bind(user_id)
        .bind(channel)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(voucher_id)
}

#[derive(Template)]
#[template(path = "partials/voucher_done.html")]
struct VoucherDone {
    id: i64,
    display_number: String,
    code_fmt: String,
    amount: String,
    valid_until: String,
    issuer: String,
    status: String,
    print_html: String,
    email_to: String,
    email_ok: String,
    email_error: String,
    mail_configured: bool,
}

async fn render_done(state: &AppState, s: &Session, id: i64, auto_print: bool, email_ok: String, email_error: String) -> AppResult<Html<String>> {
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    let pcfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let bytes = job_bytes(state, &cfg, &v, &pcfg);
    // Till sale: the two slips print by themselves, like a receipt — on the
    // LAN/CloudPRNT path AND the browser-side ePOS path (Prečko 25.9.2026:
    // ePOS registers got only a button, so nothing came out on issue).
    let print_html = super::print::buttons_for_bytes_auto(
        &pcfg,
        "Ispis bona",
        &format!("/bonovi/{id}/print"),
        &format!("/bonovi/{id}/escpos"),
        bytes,
        auto_print,
        "Ispiši bon ponovno",
        "Bon je već ispisan (2 trake). Ispisati ponovno?",
    )?;
    super::html(VoucherDone {
        id,
        display_number: v.display_number.clone(),
        code_fmt: format_code(&v.code),
        amount: eur(v.face_value),
        valid_until: fmt_date(v.valid_until),
        issuer: v.issuer_name.clone(),
        status: status_hr(&v.status).to_string(),
        print_html,
        email_to: v.buyer_email.clone(),
        email_ok,
        email_error,
        mail_configured: state.mailer.is_some(),
    })
}

/// POS tile: sell a voucher at this register — the issuer is the register's
/// company, cash/card go into this drawer.
pub async fn sell(State(state): State<AppState>, s: Session, Form(f): Form<SellForm>) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let payment = match f.payment.as_str() {
        "cash" => PaymentMethod::Cash,
        "card" => PaymentMethod::Card,
        _ => return Err(AppError::Bad("Bon se na kasi naplaćuje gotovinom ili karticom.".into())),
    };
    let id = create_voucher(&state, s.brand_id, Some(s.sub), &f, s.company_id, Some(s.office_id), Some(s.register_id), "pos", Some(payment), true).await?;
    // E-mail the PDF right away when the buyer left an address.
    let (ok, err) = if !f.buyer_email.trim().is_empty() && state.mailer.is_some() {
        match email_voucher(&state, s.brand_id, id, f.buyer_email.trim()).await {
            Ok(r) => (r, String::new()),
            Err(e) => (String::new(), e),
        }
    } else {
        (String::new(), String::new())
    };
    render_done(&state, &s, id, true, ok, err).await
}

/// Bonovi page (owner): a voucher paid to the bank account — issuer chosen
/// explicitly (any company of the brand); active once the payment is in.
pub async fn create_transfer(State(state): State<AppState>, s: Session, Form(f): Form<SellForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    let issuer = f.issuer_company_id.ok_or(AppError::Bad("Odaberite izdavatelja.".into()))?;
    let ok: Option<(i64,)> = sqlx::query_as("SELECT id FROM companies WHERE id = $1 AND brand_id = $2")
        .bind(issuer)
        .bind(s.brand_id)
        .fetch_optional(&state.pool)
        .await?;
    if ok.is_none() {
        return Err(AppError::Bad("Izdavatelj nije tvrtka ovog branda.".into()));
    }
    let paid = checkbox(&f.paid);
    let id = create_voucher(&state, s.brand_id, Some(s.sub), &f, issuer, None, None, "transfer", Some(PaymentMethod::Transfer), paid).await?;
    if !f.buyer_email.trim().is_empty() && state.mailer.is_some() {
        // Paid → the voucher itself; unpaid → the offer with the HUB3 slip.
        let sent = if paid {
            email_voucher(&state, s.brand_id, id, f.buyer_email.trim()).await
        } else {
            email_offer(&state, s.brand_id, id, f.buyer_email.trim()).await
        };
        if let Err(e) = sent {
            tracing::warn!(voucher = id, error = %e, "voucher e-mail failed");
        }
    }
    Ok(Redirect::to(&format!("/bonovi/{id}")).into_response())
}

// ---------- redemption hooks (called from the POS checkout) ----------

pub struct VoucherUse {
    pub id: i64,
    pub display_number: String,
    pub code: String,
    pub amount: Decimal,
}

/// Which vouchers pay how much of a sale.
pub struct VoucherPlan {
    pub uses: Vec<VoucherUse>,
    pub amount: Decimal,
    pub remainder: Decimal,
}

struct Candidate {
    id: i64,
    display_number: String,
    code: String,
    balance: Decimal,
}

/// One voucher by id, validated for the brand: active, in date, with balance.
async fn candidate(pool: &PgPool, brand_id: i64, id: i64) -> AppResult<Candidate> {
    let row: Option<(i64, String, String, Decimal, String, NaiveDate)> = sqlx::query_as(
        "SELECT id, display_number, code, balance, status::text, valid_until
         FROM vouchers WHERE id = $1 AND brand_id = $2",
    )
    .bind(id)
    .bind(brand_id)
    .fetch_optional(pool)
    .await?;
    let Some((id, display_number, code, balance, status, valid_until)) = row else {
        return Err(AppError::Bad("Poklon bon nije pronađen.".into()));
    };
    if status != "active" {
        return Err(AppError::Bad(format!("Poklon bon {display_number} nije aktivan ({}).", status_hr(&status))));
    }
    if valid_until < today_zg() {
        return Err(AppError::Bad(format!("Poklon bon {display_number} je istekao {} — potrebna reaktivacija.", fmt_date(valid_until))));
    }
    if balance <= Decimal::ZERO {
        return Err(AppError::Bad(format!("Poklon bon {display_number} nema saldo.")));
    }
    Ok(Candidate { id, display_number, code, balance })
}

/// Validate the chosen vouchers (comma-separated ids from the pay dialog) for
/// a sale of `total` and allocate the requested amount across them in order
/// (default: as much as they cover).
pub async fn resolve_for_checkout(
    pool: &PgPool,
    s: &Session,
    ids: &str,
    requested: &str,
    total: Decimal,
) -> AppResult<Option<VoucherPlan>> {
    let mut cands = vec![];
    for tok in ids.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let id: i64 = tok.parse().map_err(|_| AppError::Bad("Neispravan bon.".into()))?;
        if cands.iter().any(|c: &Candidate| c.id == id) {
            continue;
        }
        cands.push(candidate(pool, s.brand_id, id).await?);
    }
    if cands.is_empty() {
        return Ok(None);
    }
    let cover: Decimal = cands.iter().map(|c| c.balance).sum::<Decimal>().min(total);
    let amount = match parse_amount(requested) {
        Some(a) if a > Decimal::ZERO => a,
        _ => cover,
    };
    if amount > cover {
        return Err(AppError::Bad(format!("Bonovima se može platiti najviše {} €.", eur(cover))));
    }
    let mut left = amount;
    let mut uses = vec![];
    for c in cands {
        if left <= Decimal::ZERO {
            break;
        }
        let take = c.balance.min(left);
        left -= take;
        uses.push(VoucherUse { id: c.id, display_number: c.display_number, code: c.code, amount: take });
    }
    Ok(Some(VoucherPlan { uses, amount, remainder: round2(total - amount) }))
}

/// Draw every voucher of the plan inside the sale's transaction and record
/// which voucher paid what. The conditional UPDATE is the double-spend
/// guard: two concurrent sales on one voucher cannot both pass.
pub async fn redeem_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    s: &Session,
    plan: &VoucherPlan,
    invoice_id: i64,
) -> AppResult<()> {
    for vu in &plan.uses {
        let row: Option<(Decimal,)> = sqlx::query_as(
            "UPDATE vouchers SET balance = balance - $1,
                    status = CASE WHEN balance - $1 <= 0 THEN 'used'::voucher_status ELSE status END
             WHERE id = $2 AND status = 'active' AND balance >= $1 AND valid_until >= $3
             RETURNING balance",
        )
        .bind(vu.amount)
        .bind(vu.id)
        .bind(today_zg())
        .fetch_optional(&mut **tx)
        .await?;
        let Some((after,)) = row else {
            return Err(AppError::Bad(format!("Poklon bon {} nema pokriće ili više nije aktivan.", vu.display_number)));
        };
        sqlx::query(
            "INSERT INTO voucher_transactions (voucher_id, kind, amount, balance_after, company_id, office_id, register_id, user_id, invoice_id)
             VALUES ($1, 'redeem', $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(vu.id)
        .bind(-vu.amount)
        .bind(after)
        .bind(s.company_id)
        .bind(s.office_id)
        .bind(s.register_id)
        .bind(s.sub)
        .bind(invoice_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query("INSERT INTO invoice_vouchers (invoice_id, voucher_id, amount) VALUES ($1, $2, $3)")
            .bind(invoice_id)
            .bind(vu.id)
            .bind(vu.amount)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Storno of an invoice paid (partly) by vouchers: every drawn amount goes
/// back on its voucher. An expired voucher becomes `expired` (needs
/// reactivation), not `active`.
pub async fn reverse_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    s: &Session,
    original_invoice_id: i64,
    storno_invoice_id: i64,
) -> AppResult<()> {
    let rows: Vec<(i64, Decimal)> = sqlx::query_as(
        "SELECT voucher_id, amount FROM invoice_vouchers WHERE invoice_id = $1 AND amount > 0 ORDER BY voucher_id",
    )
    .bind(original_invoice_id)
    .fetch_all(&mut **tx)
    .await?;
    for (voucher_id, amount) in rows {
        let (after,): (Decimal,) = sqlx::query_as(
            "UPDATE vouchers SET balance = balance + $1,
                    status = CASE WHEN status IN ('used', 'active') AND valid_until >= $3 THEN 'active'::voucher_status
                                  WHEN status IN ('used', 'active', 'expired') THEN 'expired'::voucher_status
                                  ELSE status END
             WHERE id = $2 RETURNING balance",
        )
        .bind(amount)
        .bind(voucher_id)
        .bind(today_zg())
        .fetch_one(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO voucher_transactions (voucher_id, kind, amount, balance_after, company_id, office_id, register_id, user_id, invoice_id)
             VALUES ($1, 'redeem_reversal', $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(voucher_id)
        .bind(amount)
        .bind(after)
        .bind(s.company_id)
        .bind(s.office_id)
        .bind(s.register_id)
        .bind(s.sub)
        .bind(storno_invoice_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query("INSERT INTO invoice_vouchers (invoice_id, voucher_id, amount) VALUES ($1, $2, $3)")
            .bind(storno_invoice_id)
            .bind(voucher_id)
            .bind(-amount)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Receipt block line for each voucher that paid an invoice.
pub struct ReceiptVoucher {
    pub label: String,   // "Poklon bon PB-17/2026 SM-A7K3-····-M"
    pub amount: String,  // "50,00"
    pub rest: String,    // balance left on the voucher after this sale
}

pub async fn receipt_vouchers(pool: &PgPool, invoice_id: i64) -> AppResult<Vec<ReceiptVoucher>> {
    let rows: Vec<(String, String, Decimal, Option<Decimal>)> = sqlx::query_as(
        "SELECT v.display_number, v.code, iv.amount,
                (SELECT t.balance_after FROM voucher_transactions t
                  WHERE t.invoice_id = iv.invoice_id AND t.voucher_id = iv.voucher_id ORDER BY t.id DESC LIMIT 1)
         FROM invoice_vouchers iv JOIN vouchers v ON v.id = iv.voucher_id
         WHERE iv.invoice_id = $1 ORDER BY v.id",
    )
    .bind(invoice_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(num, code, amount, after)| ReceiptVoucher {
            label: format!("Poklon bon {num} {}", mask_code(&code)),
            amount: eur(amount),
            rest: after.map(eur).unwrap_or_default(),
        })
        .collect())
}

/// Every customer row that is the same person as `customer_id`: the row itself
/// plus active rows of the brand with the same name and the same e-mail or the
/// same phone (last nine digits). Legacy imports left many people with several
/// rows, and a web voucher lands on one of them — the till must find it whichever
/// row the cashier picks or whichever card is scanned. Phones compare as the
/// national number without +385 / trunk 0 ("+385 98 804 023" = "098804023").
pub async fn person_ids(pool: &PgPool, brand_id: i64, customer_id: i64) -> AppResult<Vec<i64>> {
    let rows: Vec<(i64,)> = sqlx::query_as(
        "SELECT c2.id FROM customers c1
           JOIN customers c2 ON c2.brand_id = c1.brand_id AND c2.active
            AND (c2.id = c1.id
                 OR (lower(trim(c2.name)) = lower(trim(c1.name))
                     AND ((c1.email IS NOT NULL AND c1.email <> '' AND lower(trim(c2.email)) = lower(trim(c1.email)))
                          OR (length(regexp_replace(regexp_replace(coalesce(c1.phone, ''), '\\D', '', 'g'), '^(385)?0*', '')) >= 8
                              AND regexp_replace(regexp_replace(coalesce(c2.phone, ''), '\\D', '', 'g'), '^(385)?0*', '')
                                  = regexp_replace(regexp_replace(coalesce(c1.phone, ''), '\\D', '', 'g'), '^(385)?0*', '')))))
         WHERE c1.id = $2 AND c1.brand_id = $1",
    )
    .bind(brand_id)
    .bind(customer_id)
    .fetch_all(pool)
    .await?;
    let mut ids: Vec<i64> = rows.into_iter().map(|(i,)| i).collect();
    if ids.is_empty() {
        ids.push(customer_id);
    }
    Ok(ids)
}

/// Active vouchers of a person — linked to them or loaded on their card:
/// (sum, count). The cart shows it as a hint.
/// Active poklon bon balance sitting on a loyalty card by UID (registered or
/// not). None = no such card in the registry and no voucher on it.
pub async fn card_balance(pool: &PgPool, brand_id: i64, uid: &str) -> AppResult<Option<(Decimal, i64)>> {
    if uid.is_empty() {
        return Ok(None);
    }
    let known: Option<(String,)> = sqlx::query_as("SELECT uid FROM loyalty_cards WHERE uid = $1 AND brand_id = $2")
        .bind(uid)
        .bind(brand_id)
        .fetch_optional(pool)
        .await?;
    let (sum, n): (Option<Decimal>, i64) = sqlx::query_as(
        "SELECT SUM(balance), COUNT(*) FROM vouchers
         WHERE brand_id = $1 AND card_uid = $2 AND status = 'active' AND balance > 0 AND valid_until >= $3",
    )
    .bind(brand_id)
    .bind(uid)
    .bind(today_zg())
    .fetch_one(pool)
    .await?;
    if known.is_none() && n == 0 {
        return Ok(None);
    }
    Ok(Some((sum.unwrap_or_default(), n)))
}

/// Active vouchers a cart can draw from: the person's (every duplicate row,
/// their card) and/or a scanned card's. (id, balance, display_number), oldest expiry first.
pub async fn holder_vouchers(
    pool: &PgPool,
    brand_id: i64,
    customer_id: Option<i64>,
    card_uid: Option<&str>,
) -> AppResult<Vec<(i64, Decimal, String)>> {
    let persons: Vec<i64> = match customer_id {
        Some(cid) => person_ids(pool, brand_id, cid).await?,
        None => vec![],
    };
    let card = card_uid.map(str::to_string).filter(|u| !u.is_empty());
    if persons.is_empty() && card.is_none() {
        return Ok(vec![]);
    }
    let rows: Vec<(i64, Decimal, String)> = sqlx::query_as(
        "SELECT id, balance, display_number FROM vouchers WHERE brand_id = $1
           AND (holder_customer_id = ANY($2) OR ($4::text IS NOT NULL AND card_uid = $4)
                OR card_uid IN (SELECT upper(trim(loyalty_card_uid)) FROM customers WHERE id = ANY($2) AND loyalty_card_uid IS NOT NULL))
           AND status = 'active' AND balance > 0 AND valid_until >= $3 ORDER BY valid_until, id",
    )
    .bind(brand_id)
    .bind(&persons)
    .bind(today_zg())
    .bind(&card)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn customer_balance(pool: &PgPool, brand_id: i64, customer_id: i64) -> AppResult<(Decimal, i64)> {
    let ids = person_ids(pool, brand_id, customer_id).await?;
    let (sum, n): (Option<Decimal>, i64) = sqlx::query_as(
        "SELECT SUM(v.balance), COUNT(*) FROM vouchers v
         WHERE v.brand_id = $1 AND v.status = 'active' AND v.valid_until >= $3 AND v.balance > 0
           AND (v.holder_customer_id = ANY($2)
                OR v.card_uid IN (SELECT upper(trim(loyalty_card_uid)) FROM customers WHERE id = ANY($2) AND loyalty_card_uid IS NOT NULL))",
    )
    .bind(brand_id)
    .bind(&ids)
    .bind(today_zg())
    .fetch_one(pool)
    .await?;
    Ok((sum.unwrap_or_default(), n))
}

// ---------- lookup partial (pay dialog) ----------

#[derive(Deserialize)]
pub struct LookupQuery {
    /// Voucher code or loyalty card UID (scanned or typed); "" = use customer_id.
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub total: String,
    /// The cart's selected customer — their vouchers are offered without scanning.
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub customer_id: Option<i64>,
}

pub struct LookupVoucher {
    pub id: i64,
    pub display_number: String,
    pub code_masked: String,
    pub issuer: String,
    pub balance: String,
    pub balance_raw: String,
    pub valid_until: String,
}

#[derive(Template)]
#[template(path = "partials/voucher_lookup.html")]
struct LookupPartial {
    error: String,
    customer_name: String,
    card_uid: String,
    vouchers: Vec<LookupVoucher>,
    suggested_raw: String,
    total_raw: String,
}

pub async fn lookup(State(state): State<AppState>, s: Session, Query(q): Query<LookupQuery>) -> AppResult<Html<String>> {
    s.require(s.role.can_sell())?;
    let total = parse_amount(&q.total).unwrap_or_default();
    let mut out = LookupPartial {
        error: String::new(),
        customer_name: String::new(),
        card_uid: String::new(),
        vouchers: vec![],
        suggested_raw: String::new(),
        total_raw: format!("{total:.2}"),
    };
    let today = today_zg();
    // A scanned voucher QR carries the public verify URL — keep only the code.
    let raw_in = q.code.trim();
    // A scanned loyalty card carries https://studiomarcela.hr/loyalty/<UID>.
    let raw = match (raw_in.rfind("/bon/"), raw_in.rfind("/loyalty/")) {
        (Some(i), _) => raw_in[i + 5..].trim_matches('/'),
        (None, Some(i)) => raw_in[i + 9..].trim_matches('/'),
        (None, None) => raw_in,
    };
    // 1) a voucher code; 2) a loyalty card (registry — registered to a person
    // or not); 3) the cart's customer. Vouchers are found by card and by person.
    let mut customer: Option<(i64, String, Option<String>)> = None;
    let mut card: Option<String> = None;
    let mut ids: Vec<i64> = vec![];
    if !raw.is_empty() {
        let canon = normalize_code(raw);
        let by_code: Option<(i64,)> = sqlx::query_as("SELECT id FROM vouchers WHERE code = $1 AND brand_id = $2")
            .bind(&canon)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
        if let Some((id,)) = by_code {
            ids.push(id);
        } else {
            let uid = norm_card(raw);
            let known: Option<(String,)> = sqlx::query_as("SELECT uid FROM loyalty_cards WHERE uid = $1 AND brand_id = $2")
                .bind(&uid)
                .bind(s.brand_id)
                .fetch_optional(&state.pool)
                .await?;
            customer = sqlx::query_as(
                "SELECT id, name, loyalty_card_uid FROM customers
                 WHERE brand_id = $1 AND active AND upper(trim(loyalty_card_uid)) = $2",
            )
            .bind(s.brand_id)
            .bind(&uid)
            .fetch_optional(&state.pool)
            .await?;
            if known.is_none() && customer.is_none() {
                out.error = "Nije pronađen ni poklon bon ni kartica s tim kodom.".into();
                return super::html(out);
            }
            card = Some(uid);
        }
    } else if let Some(cid) = q.customer_id {
        customer = sqlx::query_as("SELECT id, name, loyalty_card_uid FROM customers WHERE id = $1 AND brand_id = $2")
            .bind(cid)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
        card = customer.as_ref().and_then(|c| c.2.as_deref()).map(norm_card).filter(|u| !u.is_empty());
    } else {
        out.error = "Skenirajte bon ili karticu, ili odaberite kupca.".into();
        return super::html(out);
    }
    if customer.is_some() || card.is_some() {
        // The person = every duplicate row of them (same name + e-mail/phone), so
        // a web voucher on one row is found from any row or from their card.
        let persons: Vec<i64> = match customer.as_ref().map(|c| c.0) {
            Some(cid) => person_ids(&state.pool, s.brand_id, cid).await?,
            None => vec![],
        };
        out.customer_name = customer.as_ref().map(|c| c.1.clone()).unwrap_or_default();
        out.card_uid = card.clone().unwrap_or_default();
        let rows: Vec<(i64,)> = sqlx::query_as(
            "SELECT id FROM vouchers WHERE brand_id = $1
               AND (holder_customer_id = ANY($2) OR ($4::text IS NOT NULL AND card_uid = $4)
                    OR card_uid IN (SELECT upper(trim(loyalty_card_uid)) FROM customers WHERE id = ANY($2) AND loyalty_card_uid IS NOT NULL))
               AND status = 'active' AND balance > 0 AND valid_until >= $3 ORDER BY valid_until, id",
        )
        .bind(s.brand_id)
        .bind(&persons)
        .bind(today)
        .bind(&card)
        .fetch_all(&state.pool)
        .await?;
        ids.extend(rows.into_iter().map(|(i,)| i));
        if ids.is_empty() {
            out.error = match &customer {
                Some((_, name, _)) => format!("{name} nema aktivnih poklon bonova na kartici."),
                None => format!("Kartica {} nema bonova (i nije registrirana).", card.clone().unwrap_or_default()),
            };
            return super::html(out);
        }
    }
    let mut cover = Decimal::ZERO;
    for id in ids {
        let c = match candidate(&state.pool, s.brand_id, id).await {
            Ok(c) => c,
            Err(AppError::Bad(msg)) => {
                out.error = msg;
                return super::html(out);
            }
            Err(e) => return Err(e),
        };
        let (issuer, valid_until): (String, NaiveDate) = sqlx::query_as(
            "SELECT c.name, v.valid_until FROM vouchers v JOIN companies c ON c.id = v.issuer_company_id WHERE v.id = $1",
        )
        .bind(c.id)
        .fetch_one(&state.pool)
        .await?;
        cover += c.balance;
        out.vouchers.push(LookupVoucher {
            id: c.id,
            display_number: c.display_number,
            code_masked: mask_code(&c.code),
            issuer,
            balance: eur(c.balance),
            balance_raw: format!("{:.2}", c.balance),
            valid_until: fmt_date(valid_until),
        });
    }
    out.suggested_raw = format!("{:.2}", cover.min(total));
    super::html(out)
}

// ---------- customer search (sell / transfer / assign dialogs) ----------

#[derive(Deserialize)]
pub struct CustomerQuery {
    /// The picker inputs are named `holder_q` (so the enclosing sale/transfer
    /// form does not collide with other `q` fields) — accept both.
    #[serde(default, alias = "holder_q")]
    pub q: String,
    /// Element-id prefix of the dialog to fill ("sell", "transfer", "assign").
    #[serde(default)]
    pub target: String,
}

#[derive(Template)]
#[template(path = "partials/voucher_customers.html")]
struct CustomerResults {
    target: String,
    /// (customer id or 0, name, hint, card uid) — a pool card without an owner has id 0.
    results: Vec<(i64, String, String, String)>,
    /// Exactly one row and the query was that card's UID (a scan): pick it automatically.
    auto: bool,
}

pub async fn customer_search(State(state): State<AppState>, s: Session, Query(q): Query<CustomerQuery>) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let term = q.q.trim();
    let target: String = q.target.chars().filter(|c| c.is_ascii_alphanumeric()).take(16).collect();
    if term.is_empty() {
        return super::html(CustomerResults { target, results: vec![], auto: false });
    }
    let rows: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT id, name, loyalty_card_uid FROM customers
         WHERE brand_id = $1 AND active AND NOT is_company
           AND (upper(trim(loyalty_card_uid)) = $3 OR name ILIKE '%' || $2 || '%')
         ORDER BY (upper(trim(loyalty_card_uid)) = $3) DESC, name LIMIT 8",
    )
    .bind(s.brand_id)
    .bind(term)
    .bind(norm_card(term))
    .fetch_all(&state.pool)
    .await?;
    let mut results: Vec<(i64, String, String, String)> = Vec::with_capacity(rows.len());
    for (id, name, card) in rows {
        let uid = card.as_deref().map(norm_card).unwrap_or_default();
        let mut hint = if uid.is_empty() { String::new() } else { format!("kartica {uid}") };
        // Balance already on the card/person: the new bon is added to it.
        let (sum, n) = customer_balance(&state.pool, s.brand_id, id).await?;
        if n > 0 {
            if !hint.is_empty() {
                hint.push_str(" · ");
            }
            hint.push_str(&format!("već {} € na bonu", eur(sum)));
        }
        results.push((id, name, hint, uid));
    }
    // A printed card nobody has registered yet: the voucher goes on the card,
    // the person follows when the card is registered.
    if results.is_empty() {
        let pool_card: Option<(String,)> = sqlx::query_as("SELECT uid FROM loyalty_cards WHERE uid = $1 AND brand_id = $2")
            .bind(norm_card(term))
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
        if let Some((uid,)) = pool_card {
            let hint = match card_balance(&state.pool, s.brand_id, &uid).await? {
                Some((sum, n)) if n > 0 => format!("neregistrirana · već {} € na bonu", eur(sum)),
                _ => "neregistrirana — bon ide na karticu".into(),
            };
            results.push((0, format!("Kartica {uid}"), hint, uid));
        }
    }
    let auto = results.len() == 1 && !results[0].3.is_empty() && results[0].3 == norm_card(term);
    super::html(CustomerResults { target, results, auto })
}

#[derive(Deserialize)]
pub struct HolderForm {
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub customer_id: Option<i64>,
    #[serde(default)]
    pub card_uid: String,
}

/// Link (or unlink) a voucher to a loyalty card and/or a person. Empty form = unlink both.
pub async fn set_holder(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<HolderForm>) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog() || s.role.can_sell())?;
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    let mut holder = match f.customer_id {
        Some(cid) => Some(brand_customer(&state.pool, s.brand_id, cid).await?),
        None => None,
    };
    let mut card: Option<String> = None;
    if !f.card_uid.trim().is_empty() {
        let uid = brand_card(&state.pool, s.brand_id, &f.card_uid).await?;
        if holder.is_none() {
            holder = card_owner(&state.pool, s.brand_id, &uid).await?.map(|(i, _)| i);
        }
        card = Some(uid);
    } else if let Some(cid) = holder {
        card = holder_voucher_card(&state.pool, s.brand_id, cid).await?;
    }
    sqlx::query("UPDATE vouchers SET holder_customer_id = $2, card_uid = $3 WHERE id = $1")
        .bind(v.id)
        .bind(holder)
        .bind(&card)
        .execute(&state.pool)
        .await?;
    Ok(Redirect::to(&format!("/bonovi/{id}")).into_response())
}

// ---------- admin: card registry ----------

#[derive(Deserialize)]
pub struct CardsForm {
    /// One UID or QR URL per line (https://…/loyalty/<UID> or the bare UID).
    #[serde(default)]
    pub uids: String,
}

/// Import a printed batch of cards into the registry.
pub async fn import_cards(State(state): State<AppState>, s: Session, Form(f): Form<CardsForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    let mut n = 0usize;
    let mut tx = state.pool.begin().await?;
    for line in f.uids.lines() {
        let tok = line.trim().trim_end_matches('/').rsplit('/').next().unwrap_or("").trim();
        let uid = norm_card(tok);
        if uid.len() < 6 || uid.len() > 24 || !uid.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let r = sqlx::query("INSERT INTO loyalty_cards (uid, brand_id, source) VALUES ($1, $2, 'pool') ON CONFLICT DO NOTHING")
            .bind(&uid)
            .bind(s.brand_id)
            .execute(&mut *tx)
            .await?;
        n += r.rows_affected() as usize;
    }
    tx.commit().await?;
    Ok((super::toast(&format!("Uvezeno {n} novih kartica.")), Redirect::to("/admin#vouchers")).into_response())
}

// ---------- printing / PDF / e-mail ----------

fn voucher_slip(state: &AppState, cfg: &BrandCfg, v: &VoucherRow) -> crate::escpos::VoucherSlip {
    crate::escpos::VoucherSlip {
        issuer: vec![v.issuer_name.clone(), v.issuer_addr.clone(), format!("OIB: {}", v.issuer_oib)],
        number: v.display_number.clone(),
        amount: eur(v.face_value),
        label: v.label.clone(),
        code_fmt: format_code(&v.code),
        code_raw: v.code.clone(),
        qr_data: verify_url(state, &v.code),
        recipient: v.recipient_name.clone(),
        message: v.message.clone(),
        valid_until: fmt_date(v.valid_until),
        valid_in: cfg.valid_in(),
        terms: cfg.terms_lines(),
    }
}

const NOT_AN_INVOICE: &str = "Ovo nije račun u smislu Zakona o PDV-u i Zakona o fiskalizaciji. Poklon bon je višenamjenski vrijednosni kupon (čl. 7.c Zakona o PDV-u): PDV se obračunava i račun izdaje pri korištenju bona za usluge ili proizvode.";

/// Which copy of the purchase confirmation a thermal slip is: the salon
/// keeps one with the day's takings (it explains bon cash in the drawer at a
/// Porezna count), the customer gets the other together with the bon.
#[derive(Clone, Copy, PartialEq)]
enum PotvrdaCopy {
    Salon,
    Customer,
}

fn potvrda_doc(v: &VoucherRow, copy: PotvrdaCopy) -> crate::escpos::SimpleDoc {
    let (copy_label, footer) = match copy {
        PotvrdaCopy::Salon => (
            "ZA SALON",
            format!("{NOT_AN_INVOICE}\n\nPRIMJERAK ZA SALON - cuvati uz dnevni utrzak.\n\nPotpis blagajnika: ____________________"),
        ),
        PotvrdaCopy::Customer => ("ZA KUPCA", NOT_AN_INVOICE.to_string()),
    };
    crate::escpos::SimpleDoc {
        title: format!("POTVRDA O KUPNJI POKLON BONA {}", v.display_number),
        header: vec![v.issuer_name.clone(), v.issuer_addr.clone(), format!("OIB: {}", v.issuer_oib)],
        meta: vec![
            ("Primjerak".into(), copy_label.into()),
            ("Datum".into(), fmt_dt(v.sold_at)),
            ("Poslovnica".into(), v.office_name.clone().unwrap_or_default()),
            ("Prodao".into(), v.seller.clone().unwrap_or_default()),
            ("Placanje".into(), v.payment_method.map(|p| p.label().to_string()).unwrap_or_default()),
            ("Bon".into(), mask_code(&v.code)),
        ],
        items: vec![(
            format!("Poklon bon {}{}", v.display_number, if v.label.is_empty() { String::new() } else { format!(" - {}", v.label) }),
            format!("vrijedi do {}", fmt_date(v.valid_until)),
            eur(v.face_value),
        )],
        totals: vec![("UKUPNO".into(), format!("{} EUR", eur(v.face_value)))],
        footer,
    }
}

/// One thermal job, two slips: (1) the salon's copy of the purchase
/// confirmation, cut — the cashier keeps it; (2) the customer's copy joined
/// to the voucher on one strip, cut — the cashier hands it over.
fn job_bytes(state: &AppState, cfg: &BrandCfg, v: &VoucherRow, pcfg: &crate::escpos::PrinterCfg) -> Vec<u8> {
    let mut bytes = crate::escpos::simple_doc_bytes(&potvrda_doc(v, PotvrdaCopy::Salon), pcfg);
    bytes.extend(crate::escpos::simple_doc_bytes_ext(&potvrda_doc(v, PotvrdaCopy::Customer), pcfg, false));
    bytes.extend(crate::escpos::voucher_bytes(&voucher_slip(state, cfg, v), pcfg));
    bytes
}

pub async fn escpos(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    let pcfg = super::print::load_printer(&state.pool, s.register_id).await?;
    Ok(super::print::escpos_response(job_bytes(&state, &cfg, &v, &pcfg)))
}

pub async fn print(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<impl IntoResponse> {
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    let pcfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let bytes = job_bytes(&state, &cfg, &v, &pcfg);
    super::print::deliver(&state, &pcfg, &format!("Poklon bon {}", v.display_number), bytes).await?;
    Ok((super::toast("Bon poslan na pisač."), Html(String::new())))
}

/// The customer's PDF: branded gift card (28.9.2026 redesign — the earlier
/// generic business-document layout with "Za uslugu: Web narudžba …" is gone).
fn voucher_pdf(state: &AppState, cfg: &BrandCfg, v: &VoucherRow) -> AppResult<(String, Vec<u8>)> {
    let verify = verify_url(state, &v.code);
    let mut terms = vec![format!("{}.", cfg.valid_in())];
    terms.extend(cfg.terms_lines());
    let bytes = crate::pdf::render_gift_card(crate::pdf::GiftCard {
        brand: cfg.brand_name.clone(),
        amount: card_amount(v.face_value),
        code_fmt: format_code(&v.code),
        number: v.display_number.clone(),
        valid_until: fmt_date(v.valid_until),
        recipient: v.recipient_name.clone(),
        message: v.message.clone(),
        how_to: how_to_lines(cfg, &verify),
        verify_url: verify,
        terms,
        issuer: vec![format!("Izdavatelj: {}, {}, OIB {}", v.issuer_name, v.issuer_addr, v.issuer_oib)],
        not_invoice: NOT_AN_INVOICE.to_string(),
    })?;
    Ok((format!("poklon-bon-{}.pdf", v.display_number.replace('/', "-")), bytes))
}

/// Branded HTML for the voucher e-mail (dark gold card + plain instructions).
fn voucher_email_html(cfg: &BrandCfg, v: &VoucherRow, verify: &str, footer: &str) -> String {
    let e = crate::mailer::escape_html;
    let mut personal = String::new();
    if !v.recipient_name.trim().is_empty() {
        personal.push_str(&format!(
            "<div style=\"font-family:Georgia,'Times New Roman',serif;font-style:italic;font-size:20px;color:#c9a84c;margin-top:18px\">Za {}</div>",
            e(v.recipient_name.trim())
        ));
    }
    if !v.message.trim().is_empty() {
        personal.push_str(&format!(
            "<div style=\"font-family:Georgia,'Times New Roman',serif;font-style:italic;font-size:16px;color:#f4f1ea;margin-top:8px;line-height:1.5\">„{}“</div>",
            e(v.message.trim())
        ));
    }
    let how: String = how_to_lines(cfg, verify).iter().map(|l| format!("<li style=\"margin:0 0 8px\">{}</li>", e(l))).collect();
    format!(
        concat!(
            "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"><meta name=\"viewport\" content=\"width=device-width\"></head>",
            "<body style=\"margin:0;padding:0;background:#f3f1ec;\">",
            "<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"background:#f3f1ec;\"><tr><td align=\"center\" style=\"padding:28px 12px;\">",
            "<table role=\"presentation\" width=\"560\" cellpadding=\"0\" cellspacing=\"0\" style=\"max-width:560px;width:100%;\">",
            "<tr><td style=\"background:#0b0b0b;border:1px solid #c9a84c;padding:36px 30px 32px;text-align:center;\">",
            "<div style=\"font-family:Arial,Helvetica,sans-serif;font-size:11px;letter-spacing:5px;color:#c9a84c;\">{brand_sp}</div>",
            "<div style=\"font-family:Georgia,'Times New Roman',serif;font-style:italic;font-size:34px;color:#ffffff;margin:20px 0 6px;\">Poklon bon</div>",
            "<div style=\"font-family:Georgia,'Times New Roman',serif;font-size:56px;line-height:1.05;color:#ffffff;\">{amount}</div>",
            "{personal}",
            "<div style=\"display:inline-block;margin-top:28px;border:1px solid #6e5e2e;padding:12px 22px;font-family:Arial,Helvetica,sans-serif;font-size:19px;letter-spacing:3px;color:#c9a84c;\">{code}</div>",
            "<div style=\"font-family:Arial,Helvetica,sans-serif;font-size:10px;letter-spacing:2px;color:#c9a84c;margin-top:24px;\">VRIJEDI DO {valid} &nbsp;·&nbsp; SVI SALONI &nbsp;·&nbsp; SVE USLUGE I PROIZVODI</div>",
            "</td></tr>",
            "<tr><td style=\"background:#ffffff;border:1px solid #e4dfd4;border-top:0;padding:26px 30px 22px;font-family:Arial,Helvetica,sans-serif;font-size:14px;line-height:1.6;color:#333333;\">",
            "<p style=\"margin:0 0 12px;\">Poštovani,</p>",
            "<p style=\"margin:0 0 16px;\">u privitku je Vaš poklon bon <strong>{number}</strong> u vrijednosti <strong>{amount}</strong>, koji vrijedi do <strong>{valid}</strong> u svim salonima {brand}. Isti kod možete pokazati i izravno iz ovog e-maila.</p>",
            "<p style=\"margin:0 0 6px;font-weight:bold;\">Kako iskoristiti bon</p>",
            "<ol style=\"margin:0 0 16px;padding-left:20px;\">{how}</ol>",
            "<p style=\"margin:0 0 16px;\"><a href=\"{url}\" style=\"color:#8a6d22;\">Provjera stanja i valjanosti bona</a></p>",
            "<p style=\"margin:0 0 16px;color:#777777;font-size:12px;\">Bon glasi na donositelja — čuvajte ga kao novac. Ovo nije račun: PDV se obračunava i račun izdaje pri korištenju bona.</p>",
            "<p style=\"margin:0;\">S poštovanjem,<br><strong>{brand}</strong></p>",
            "<p style=\"margin:22px 0 0;padding-top:10px;border-top:1px solid #eeeeee;font-size:11px;color:#999999;\">{footer}</p>",
            "</td></tr></table></td></tr></table></body></html>"
        ),
        brand_sp = e(&cfg.brand_name.to_uppercase()),
        brand = e(&cfg.brand_name),
        amount = e(&card_amount(v.face_value)),
        personal = personal,
        code = e(&format_code(&v.code)),
        valid = e(&fmt_date(v.valid_until)),
        number = e(&v.display_number),
        how = how,
        url = e(verify),
        footer = e(footer),
    )
}

fn potvrda_pdf(v: &VoucherRow) -> AppResult<(String, Vec<u8>)> {
    use crate::pdf::{Col, PdfDoc};
    let bytes = crate::pdf::render(&PdfDoc {
        title: format!("Potvrda o kupnji {}", v.display_number),
        issuer: vec![v.issuer_name.clone(), v.issuer_addr.clone(), format!("OIB: {}", v.issuer_oib)],
        meta: vec![
            ("Datum".into(), fmt_dt(v.sold_at)),
            ("Poslovnica".into(), v.office_name.clone().unwrap_or_default()),
            ("Prodao".into(), v.seller.clone().unwrap_or_default()),
            ("Način plaćanja".into(), v.payment_method.map(|p| p.label().to_string()).unwrap_or_default()),
        ],
        columns: vec![
            Col { header: "Naziv", weight: 12, right: false },
            Col { header: "Bon", weight: 4, right: false },
            Col { header: "Iznos", weight: 3, right: true },
        ],
        rows: vec![vec![
            format!("Poklon bon {}{}", v.display_number, if v.label.is_empty() { String::new() } else { format!(" — {}", v.label) }),
            mask_code(&v.code),
            format!("{} €", eur(v.face_value)),
        ]],
        totals: vec![("UKUPNO".into(), format!("{} €", eur(v.face_value)))],
        note: NOT_AN_INVOICE.to_string(),
        ..Default::default()
    })?;
    Ok((format!("potvrda-{}.pdf", v.display_number.replace('/', "-")), bytes))
}

/// Days the buyer has to pay a bank-transfer offer.
const OFFER_DAYS: i64 = 7;

/// Ponuda (offer) for a voucher that waits for a bank transfer: what to pay,
/// where, with a HUB3 slip. The voucher number doubles as the offer number
/// and as the poziv na broj (model HR00). Not an invoice — an MPV sale is no
/// supply; the voucher PDF with the code follows once the money is in.
fn offer_pdf(cfg: &BrandCfg, v: &VoucherRow) -> AppResult<(String, Vec<u8>)> {
    use crate::pdf::{Col, PaymentSlip, PdfDoc};
    use rust_decimal::prelude::ToPrimitive;
    let created = v.sold_at.with_timezone(&Zagreb).date_naive();
    let due = created + chrono::Duration::days(OFFER_DAYS);
    let number = v.display_number.clone();
    let reference = crate::hub3::reference_hr00(&number);
    let iban = v.issuer_iban.as_deref().map(str::trim).filter(|i| !i.is_empty());
    let mut meta = vec![
        ("Datum ponude".to_string(), fmt_date(created)),
        ("Ponuda vrijedi do".to_string(), fmt_date(due)),
        ("IBAN".to_string(), iban.unwrap_or("—").to_string()),
        ("Model / poziv na broj".to_string(), format!("HR00 {reference}")),
        ("Opis plaćanja".to_string(), format!("Poklon bon {number}")),
    ];
    if !v.label.is_empty() {
        meta.push(("Namjena (želja kupca)".into(), v.label.clone()));
    }
    if !v.recipient_name.is_empty() {
        meta.push(("Bon glasi za".into(), v.recipient_name.clone()));
    }
    let mut party = Vec::new();
    if !v.buyer_name.is_empty() {
        party.push(v.buyer_name.clone());
    }
    if !v.buyer_email.is_empty() {
        party.push(v.buyer_email.clone());
    }
    let note = format!(
        "Ponuda nije račun. Poklon bon je višenamjenski vrijednosni kupon (čl. 7.c Zakona o PDV-u): PDV se ne obračunava pri prodaji bona, nego se račun s PDV-om izdaje pri korištenju bona za usluge ili proizvode. \
         Nakon primitka uplate na gore navedeni IBAN poklon bon s jedinstvenim kodom šaljemo na e-mail kupca (ili ga kupac preuzima u salonu). \
         Bon glasi na donositelja, vrijedi {} mjeseci od aktivacije i može se iskoristiti u više navrata do iskorištenja iznosa. {}. \
         Opći uvjeti: https://studiomarcela.hr/poklon-bon",
        cfg.validity_months,
        cfg.valid_in()
    );
    let payment = iban.map(|iban| PaymentSlip {
        hub3: crate::hub3::Hub3 {
            amount_cents: (round2(v.face_value) * Decimal::from(100)).trunc().to_i64().unwrap_or(0),
            payer: [v.buyer_name.clone(), String::new(), String::new()],
            receiver: [v.issuer_name.clone(), v.issuer_street.clone(), v.issuer_city.clone()],
            iban: iban.to_string(),
            model: "00".into(),
            reference: number.clone(),
            purpose: String::new(),
            description: format!("Poklon bon {number}"),
        },
        amount: format!("={}", eur(v.face_value)),
    });
    let bytes = crate::pdf::render(&PdfDoc {
        title: format!("Ponuda {number}"),
        issuer: vec![v.issuer_name.clone(), v.issuer_addr.clone(), format!("OIB: {}", v.issuer_oib)],
        meta,
        party_label: if party.is_empty() { String::new() } else { "Kupac".into() },
        party,
        columns: vec![
            Col { header: "Naziv", weight: 12, right: false },
            Col { header: "Kol.", weight: 2, right: true },
            Col { header: "Iznos", weight: 4, right: true },
        ],
        rows: vec![vec![
            format!("Poklon bon {} — višenamjenski vrijednosni kupon. {}", cfg.brand_name, cfg.valid_in()),
            "1".into(),
            format!("{} €", eur(v.face_value)),
        ]],
        totals: vec![
            ("PDV".into(), "ne obračunava se (čl. 7.c ZPDV)".into()),
            ("ZA UPLATU".into(), format!("{} €", eur(v.face_value))),
        ],
        note,
        payment,
        ..Default::default()
    })?;
    Ok((format!("ponuda-{}.pdf", number.replace('/', "-")), bytes))
}

/// Offer PDF — only while the voucher waits for the transfer.
pub async fn offer(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    if v.status != "pending" {
        return Err(AppError::Bad("Ponuda postoji samo za bon koji čeka uplatu.".into()));
    }
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    let (name, bytes) = offer_pdf(&cfg, &v)?;
    Ok(crate::pdf::response(&name, bytes))
}

pub(crate) async fn email_offer(state: &AppState, brand_id: i64, id: i64, to: &str) -> Result<String, String> {
    let Some(mailer) = state.mailer.as_ref() else {
        return Err("Slanje e-maila nije konfigurirano na poslužitelju.".into());
    };
    let v = load_voucher(&state.pool, brand_id, id).await.map_err(|e| e.to_string())?;
    if v.status != "pending" {
        return Err("Ponuda postoji samo za bon koji čeka uplatu.".into());
    }
    let cfg = brand_cfg(&state.pool, brand_id).await.map_err(|e| e.to_string())?;
    let (pdf_name, pdf) = offer_pdf(&cfg, &v).map_err(|e| e.to_string())?;
    let due = v.sold_at.with_timezone(&Zagreb).date_naive() + chrono::Duration::days(OFFER_DAYS);
    let footer = format!("{} · {} · OIB: {}", v.issuer_name, v.issuer_addr, v.issuer_oib);
    let result = crate::mailer::send_document(
        mailer,
        &state.config.smtp_from,
        crate::mailer::DocumentEmail {
            to: to.to_string(),
            subject: format!("Ponuda {} — poklon bon {}", v.display_number, cfg.brand_name),
            intro: format!(
                "u privitku je ponuda {} za poklon bon u vrijednosti {} €. Uplatu možete izvršiti skeniranjem 2D koda iz privitka u m-bankingu ili na IBAN {} (model HR00, poziv na broj {}, opis „Poklon bon {}“). Čim uplata sjedne, poklon bon s kodom šaljemo na ovu e-mail adresu.",
                v.display_number,
                eur(v.face_value),
                v.issuer_iban.clone().unwrap_or_default(),
                crate::hub3::reference_hr00(&v.display_number),
                v.display_number
            ),
            note: format!("Ponuda vrijedi do {}. Ovo nije račun; račun se izdaje pri korištenju bona.", fmt_date(due)),
            company: v.issuer_name.clone(),
            footer,
            pdf_name,
            pdf,
            html: None,
        },
    )
    .await;
    match &result {
        Ok(_) => {
            let _ = sqlx::query("UPDATE vouchers SET buyer_email = $2, email_error = NULL, note = CASE WHEN note = '' THEN $3 ELSE note || ' | ' || $3 END WHERE id = $1")
                .bind(id)
                .bind(to)
                .bind(format!("ponuda poslana na {to} {}", fmt_date(today_zg())))
                .execute(&state.pool)
                .await;
        }
        Err(e) => {
            let _ = sqlx::query("UPDATE vouchers SET email_error = $2 WHERE id = $1")
                .bind(id)
                .bind(e)
                .execute(&state.pool)
                .await;
        }
    }
    result
}

pub async fn offer_email_send(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<EmailForm>) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    match email_offer(&state, s.brand_id, id, f.to.trim()).await {
        Ok(resp) => Ok(Html(format!(
            "<div class=\"alert ok\">Ponuda poslana na {} ({}).</div>",
            askama::filters::escape(askama::Html, f.to.trim()).map(|v| v.to_string()).unwrap_or_default(),
            askama::filters::escape(askama::Html, &resp).map(|v| v.to_string()).unwrap_or_default()
        ))),
        Err(e) => Err(AppError::Bad(e)),
    }
}

pub async fn pdf(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    let (name, bytes) = voucher_pdf(&state, &cfg, &v)?;
    Ok(crate::pdf::response(&name, bytes))
}

pub async fn potvrda(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    let (name, bytes) = potvrda_pdf(&v)?;
    Ok(crate::pdf::response(&name, bytes))
}

pub(crate) async fn email_voucher(state: &AppState, brand_id: i64, id: i64, to: &str) -> Result<String, String> {
    let Some(mailer) = state.mailer.as_ref() else {
        return Err("Slanje e-maila nije konfigurirano na poslužitelju.".into());
    };
    let v = load_voucher(&state.pool, brand_id, id).await.map_err(|e| e.to_string())?;
    let cfg = brand_cfg(&state.pool, brand_id).await.map_err(|e| e.to_string())?;
    let (pdf_name, pdf) = voucher_pdf(state, &cfg, &v).map_err(|e| e.to_string())?;
    let verify = verify_url(state, &v.code);
    let footer = format!("{} · {} · OIB: {}", v.issuer_name, v.issuer_addr, v.issuer_oib);
    let html = voucher_email_html(&cfg, &v, &verify, &footer);
    let result = crate::mailer::send_document(
        mailer,
        &state.config.smtp_from,
        crate::mailer::DocumentEmail {
            to: to.to_string(),
            subject: format!("Vaš poklon bon {} — {}", card_amount(v.face_value), cfg.brand_name),
            intro: format!(
                "u privitku je Vaš poklon bon {} u vrijednosti {}, koji vrijedi do {} u svim salonima {}. Kod bona: {}. {}",
                v.display_number,
                card_amount(v.face_value),
                fmt_date(v.valid_until),
                cfg.brand_name,
                format_code(&v.code),
                how_to_lines(&cfg, &verify).join(" ")
            ),
            note: "Bon glasi na donositelja — čuvajte ga kao novac. Ovo nije račun; račun se izdaje pri korištenju bona.".into(),
            // Sender display name = the brand the customer knows; the issuer stays in the footer.
            company: cfg.brand_name.clone(),
            footer,
            pdf_name,
            pdf,
            html: Some(html),
        },
    )
    .await;
    match &result {
        Ok(_) => {
            let _ = sqlx::query("UPDATE vouchers SET buyer_email = $2, email_sent_at = now(), email_error = NULL WHERE id = $1")
                .bind(id)
                .bind(to)
                .execute(&state.pool)
                .await;
        }
        Err(e) => {
            let _ = sqlx::query("UPDATE vouchers SET email_error = $2 WHERE id = $1")
                .bind(id)
                .bind(e)
                .execute(&state.pool)
                .await;
        }
    }
    result
}

#[derive(Deserialize)]
pub struct EmailForm {
    pub to: String,
}

pub async fn email_send(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<EmailForm>) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    match email_voucher(&state, s.brand_id, id, f.to.trim()).await {
        Ok(resp) => Ok(Html(format!(
            "<div class=\"alert ok\">Bon poslan na {} ({}).</div>",
            askama::filters::escape(askama::Html, f.to.trim()).map(|v| v.to_string()).unwrap_or_default(),
            askama::filters::escape(askama::Html, &resp).map(|v| v.to_string()).unwrap_or_default()
        ))),
        Err(e) => Err(AppError::Bad(e)),
    }
}

// ---------- list / detail / actions ----------

#[derive(Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub month: String,
}

pub struct VoucherListRow {
    pub id: i64,
    pub display_number: String,
    pub code_masked: String,
    pub issuer: String,
    pub face_value: String,
    pub balance: String,
    pub status: &'static str,
    pub status_key: String,
    pub valid_until: String,
    pub sold: String,
    pub office: String,
    pub recipient: String,
}

#[derive(Template)]
#[template(path = "pages/vouchers.html")]
struct VouchersPage {
    s: Session,
    active: &'static str,
    rows: Vec<VoucherListRow>,
    q: String,
    status: String,
    month: String,
    companies: Vec<(i64, String)>,
    /// Open liability per issuer: (company, active+expired balance).
    liability: Vec<(String, String)>,
    prefix: String,
    token: String,
}

pub async fn list(State(state): State<AppState>, s: Session, Query(q): Query<ListQuery>) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let status = match q.status.as_str() {
        "pending" | "active" | "expired" | "lapsed" | "used" | "refunded" | "void" => q.status.clone(),
        _ => String::new(),
    };
    let search = normalize_code(&q.q);
    let raw = q.q.trim().to_string();
    let rows: Vec<(i64, String, String, String, Decimal, Decimal, String, NaiveDate, DateTime<Utc>, Option<String>, String)> = sqlx::query_as(
        "SELECT v.id, v.display_number, v.code, c.name, v.face_value, v.balance, v.status::text,
                v.valid_until, v.sold_at, o.name, v.recipient_name
         FROM vouchers v
         JOIN companies c ON c.id = v.issuer_company_id
         LEFT JOIN offices o ON o.id = v.sold_office_id
         WHERE v.brand_id = $1
           AND ($2 = '' OR v.status::text = $2)
           AND ($3 = '' OR to_char(v.sold_at AT TIME ZONE 'Europe/Zagreb', 'YYYY-MM') = $3)
           AND ($4 = '' OR v.code = $4 OR v.display_number ILIKE '%' || $5 || '%'
                OR v.buyer_name ILIKE '%' || $5 || '%' OR v.recipient_name ILIKE '%' || $5 || '%'
                OR v.buyer_email ILIKE '%' || $5 || '%' OR v.card_uid = upper($5)
                OR EXISTS (SELECT 1 FROM customers hc WHERE hc.id = v.holder_customer_id AND hc.name ILIKE '%' || $5 || '%'))
         ORDER BY v.id DESC LIMIT 300",
    )
    .bind(s.brand_id)
    .bind(&status)
    .bind(q.month.trim())
    .bind(&search)
    .bind(&raw)
    .fetch_all(&state.pool)
    .await?;
    let rows = rows
        .into_iter()
        .map(|(id, num, code, issuer, face, bal, st, vu, sold, office, recipient)| VoucherListRow {
            id,
            display_number: num,
            code_masked: mask_code(&code),
            issuer,
            face_value: eur(face),
            balance: eur(bal),
            status: status_hr(&st),
            status_key: st,
            valid_until: fmt_date(vu),
            sold: fmt_dt(sold),
            office: office.unwrap_or_default(),
            recipient,
        })
        .collect();
    let companies: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM companies WHERE brand_id = $1 ORDER BY id")
        .bind(s.brand_id)
        .fetch_all(&state.pool)
        .await?;
    let liability: Vec<(String, Option<Decimal>)> = sqlx::query_as(
        "SELECT c.name, SUM(v.balance) FROM vouchers v JOIN companies c ON c.id = v.issuer_company_id
         WHERE v.brand_id = $1 AND v.status IN ('active', 'expired') GROUP BY c.name ORDER BY c.name",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    super::html(VouchersPage {
        s,
        active: "vouchers",
        rows,
        q: raw,
        status,
        month: q.month.trim().to_string(),
        companies,
        liability: liability.into_iter().map(|(n, v)| (n, eur(v.unwrap_or_default()))).collect(),
        prefix: cfg.prefix,
        token: uuid::Uuid::new_v4().to_string(),
    })
}

pub struct TxRow {
    pub when: String,
    pub kind: &'static str,
    pub amount: String,
    pub balance_after: String,
    pub company: String,
    pub office: String,
    pub user: String,
    pub invoice: Option<(i64, String)>,
    pub settlement: Option<(i64, String)>,
    pub note: String,
}

#[derive(Template)]
#[template(path = "pages/voucher_detail.html")]
struct VoucherDetailPage {
    s: Session,
    active: &'static str,
    v: VoucherRow,
    code_fmt: String,
    status: &'static str,
    face_value: String,
    balance: String,
    valid_until: String,
    reactivation_until: String,
    sold: String,
    payment: String,
    email_sent: String,
    txs: Vec<TxRow>,
    can_reactivate: bool,
    can_reactivate_late: bool,
    can_refund: bool,
    can_void: bool,
    can_activate: bool,
    print_html: String,
    mail_configured: bool,
    verify_url: String,
}

pub async fn detail(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    let rows: Vec<(DateTime<Utc>, String, Decimal, Decimal, String, Option<String>, Option<String>, Option<i64>, Option<String>, Option<i64>, Option<String>, String)> = sqlx::query_as(
        "SELECT t.created_at, t.kind::text, t.amount, t.balance_after, c.name, o.name, u.display_name,
                i.id, i.display_number, st.id, st.display_number, t.note
         FROM voucher_transactions t
         JOIN companies c ON c.id = t.company_id
         LEFT JOIN offices o ON o.id = t.office_id
         LEFT JOIN users u ON u.id = t.user_id
         LEFT JOIN invoices i ON i.id = t.invoice_id
         LEFT JOIN voucher_settlements st ON st.id = t.settlement_id
         WHERE t.voucher_id = $1 ORDER BY t.id",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    let txs = rows
        .into_iter()
        .map(|(at, kind, amount, after, company, office, user, iid, inum, sid, snum, note)| TxRow {
            when: fmt_dt(at),
            kind: tx_kind_hr(&kind),
            amount: eur(amount),
            balance_after: eur(after),
            company,
            office: office.unwrap_or_default(),
            user: user.unwrap_or_default(),
            invoice: iid.zip(inum),
            settlement: sid.zip(snum),
            note,
        })
        .collect();
    let today = today_zg();
    let pcfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let print_html = super::print::buttons_for_bytes(
        &pcfg,
        "Ispis bona",
        &format!("/bonovi/{id}/print"),
        &format!("/bonovi/{id}/escpos"),
        job_bytes(&state, &cfg, &v, &pcfg),
    )?;
    let manager = s.role.can_manage_catalog();
    let owner = s.role.can_admin_company();
    let sold_today = v.sold_at.with_timezone(&Zagreb).date_naive() == today;
    let has_redemption: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM voucher_transactions WHERE voucher_id = $1 AND kind = 'redeem' LIMIT 1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?;
    super::html(VoucherDetailPage {
        code_fmt: format_code(&v.code),
        status: status_hr(&v.status),
        face_value: eur(v.face_value),
        balance: eur(v.balance),
        valid_until: fmt_date(v.valid_until),
        reactivation_until: fmt_date(v.reactivation_until),
        sold: fmt_dt(v.sold_at),
        payment: v.payment_method.map(|p| p.label().to_string()).unwrap_or_default(),
        email_sent: v.email_sent_at.map(fmt_dt).unwrap_or_default(),
        can_reactivate: manager && v.status == "expired" && v.balance > Decimal::ZERO && v.reactivation_until >= today,
        can_reactivate_late: owner && matches!(v.status.as_str(), "expired" | "lapsed") && (v.status == "lapsed" || v.reactivation_until < today),
        can_refund: owner && matches!(v.status.as_str(), "active" | "expired") && v.balance > Decimal::ZERO,
        can_void: owner && (v.status == "pending" || (v.status == "active" && sold_today && has_redemption.is_none())),
        can_activate: owner && v.status == "pending",
        print_html,
        mail_configured: state.mailer.is_some(),
        verify_url: verify_url(&state, &v.code),
        txs,
        s,
        active: "vouchers",
        v,
    })
}

#[derive(Deserialize, Default)]
pub struct NoteForm {
    #[serde(default)]
    pub note: String,
}

/// Reactivation: within the window by a manager; after it only by the owner
/// (the accountant then reverses the recognized income — the ledger shows it).
pub async fn reactivate(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<NoteForm>) -> AppResult<Response> {
    s.require(s.role.can_manage_catalog())?;
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    let today = today_zg();
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    let late = v.status == "lapsed" || v.reactivation_until < today;
    if !matches!(v.status.as_str(), "expired" | "lapsed") {
        return Err(AppError::Bad("Samo istekli bon može se reaktivirati.".into()));
    }
    if late && !s.role.can_admin_company() {
        return Err(AppError::Bad("Rok za reaktivaciju je prošao — reaktivirati može samo vlasnik.".into()));
    }
    if late && f.note.trim().is_empty() {
        return Err(AppError::Bad("Za reaktivaciju nakon roka upišite napomenu (razlog).".into()));
    }
    // A lapsed voucher had its balance booked as income; the balance comes
    // back from the last expire transaction.
    let amount = if v.status == "lapsed" {
        let (a,): (Decimal,) = sqlx::query_as(
            "SELECT COALESCE(-SUM(amount), 0) FROM voucher_transactions WHERE voucher_id = $1 AND kind = 'expire'",
        )
        .bind(id)
        .fetch_one(&state.pool)
        .await?;
        a
    } else {
        Decimal::ZERO
    };
    let new_until = today.checked_add_months(Months::new(cfg.reactivated_months as u32)).unwrap_or(today);
    let mut tx = state.pool.begin().await?;
    let (after,): (Decimal,) = sqlx::query_as(
        "UPDATE vouchers SET status = 'active', balance = balance + $2, valid_until = $3,
                reactivation_until = $3, note = CASE WHEN $4 = '' THEN note ELSE note || CASE WHEN note = '' THEN '' ELSE ' | ' END || $4 END
         WHERE id = $1 RETURNING balance",
    )
    .bind(id)
    .bind(amount)
    .bind(new_until)
    .bind(f.note.trim())
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO voucher_transactions (voucher_id, kind, amount, balance_after, company_id, office_id, register_id, user_id, note)
         VALUES ($1, 'reactivate', $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(amount)
    .bind(after)
    .bind(v.issuer_company_id)
    .bind(s.office_id)
    .bind(s.register_id)
    .bind(s.sub)
    .bind(if late { format!("nakon roka: {}", f.note.trim()) } else { format!("vrijedi do {}", fmt_date(new_until)) })
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/bonovi/{id}")).into_response())
}

/// Refund of the unused balance — by the issuer, to the customer's IBAN,
/// never from a drawer (contract čl. 10. st. 4.).
pub async fn refund(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<NoteForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    if !matches!(v.status.as_str(), "active" | "expired") || v.balance <= Decimal::ZERO {
        return Err(AppError::Bad("Povrat je moguć samo za aktivan/istekli bon sa saldom.".into()));
    }
    if f.note.trim().is_empty() {
        return Err(AppError::Bad("Upišite napomenu (razlog i IBAN/datum povrata).".into()));
    }
    let mut tx = state.pool.begin().await?;
    let (amount,): (Decimal,) = sqlx::query_as(
        "UPDATE vouchers SET status = 'refunded', balance = 0,
                note = note || CASE WHEN note = '' THEN '' ELSE ' | ' END || $2
         WHERE id = $1 AND status IN ('active', 'expired') RETURNING (SELECT balance FROM vouchers WHERE id = $1)",
    )
    .bind(id)
    .bind(format!("povrat: {}", f.note.trim()))
    .fetch_one(&mut *tx)
    .await?;
    // RETURNING inside the same statement sees the old row for the subselect
    // only on some versions — read the ledger-consistent amount from v.
    let amount = if amount.is_zero() { v.balance } else { amount };
    sqlx::query(
        "INSERT INTO voucher_transactions (voucher_id, kind, amount, balance_after, company_id, user_id, note)
         VALUES ($1, 'refund', $2, 0, $3, $4, $5)",
    )
    .bind(id)
    .bind(-amount)
    .bind(v.issuer_company_id)
    .bind(s.sub)
    .bind(f.note.trim())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/bonovi/{id}")).into_response())
}

/// Same-day correction of a mistaken sale (no redemption yet). Cash is
/// returned through the drawer; the register report excludes voided sales.
pub async fn void(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<NoteForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    let today = today_zg();
    let same_day = v.sold_at.with_timezone(&Zagreb).date_naive() == today;
    if !(v.status == "pending" || (v.status == "active" && same_day)) {
        return Err(AppError::Bad("Poništiti se može samo bon prodan danas ili ponuda koja čeka uplatu.".into()));
    }
    let used: Option<(i64,)> = sqlx::query_as("SELECT id FROM voucher_transactions WHERE voucher_id = $1 AND kind = 'redeem' LIMIT 1")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?;
    if used.is_some() {
        return Err(AppError::Bad("Bon je već korišten — nije moguće poništiti.".into()));
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE vouchers SET status = 'void', balance = 0, note = note || CASE WHEN note = '' THEN '' ELSE ' | ' END || $2 WHERE id = $1")
        .bind(id)
        .bind(format!("poništeno: {}", f.note.trim()))
        .execute(&mut *tx)
        .await?;
    if v.status == "active" {
        sqlx::query(
            "INSERT INTO voucher_transactions (voucher_id, kind, amount, balance_after, company_id, office_id, register_id, user_id, note)
             VALUES ($1, 'void', $2, 0, $3, $4, $5, $6, $7)",
        )
        .bind(id)
        .bind(-v.balance)
        .bind(v.issuer_company_id)
        .bind(s.office_id)
        .bind(s.register_id)
        .bind(s.sub)
        .bind(f.note.trim())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/bonovi/{id}")).into_response())
}

#[derive(Deserialize, Default)]
pub struct ActivateForm {
    /// Checkbox: e-mail the voucher PDF (with the code) on activation.
    #[serde(default)]
    pub send_email: String,
    #[serde(default)]
    pub to: String,
}

/// Bank-transfer sale: the payment arrived — the voucher goes live from today.
/// Delivery is the owner's choice: e-mail the PDF to the given address and/or
/// leave it on the loyalty card / customer bound on the detail page.
pub async fn activate(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<ActivateForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    let v = load_voucher(&state.pool, s.brand_id, id).await?;
    if v.status != "pending" {
        return Err(AppError::Bad("Bon nije u statusu čekanja uplate.".into()));
    }
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    let today = today_zg();
    let valid_until = today.checked_add_months(Months::new(cfg.validity_months as u32)).unwrap_or(today);
    let react = valid_until.checked_add_months(Months::new(cfg.reactivation_months as u32)).unwrap_or(valid_until);
    let mut tx = state.pool.begin().await?;
    sqlx::query("UPDATE vouchers SET status = 'active', sold_at = now(), valid_until = $2, reactivation_until = $3 WHERE id = $1")
        .bind(id)
        .bind(valid_until)
        .bind(react)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO voucher_transactions (voucher_id, kind, amount, balance_after, company_id, user_id, note)
         VALUES ($1, 'sale', $2, $2, $3, $4, 'uplata na račun')",
    )
    .bind(id)
    .bind(v.face_value)
    .bind(v.issuer_company_id)
    .bind(s.sub)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let to = f.to.trim();
    if checkbox(&f.send_email) && !to.is_empty() && state.mailer.is_some() {
        if let Err(e) = email_voucher(&state, s.brand_id, id, to).await {
            tracing::warn!(voucher = id, error = %e, "voucher e-mail failed");
        }
    }
    Ok(Redirect::to(&format!("/bonovi/{id}")).into_response())
}

// ---------- public verification (QR on the voucher) ----------

#[derive(Template)]
#[template(path = "pages/voucher_public.html")]
struct PublicPage {
    found: bool,
    display_number: String,
    status: &'static str,
    ok: bool,
    balance: String,
    valid_until: String,
    issuer: String,
    brand: String,
}

pub async fn public_check(State(state): State<AppState>, Path(code): Path<String>) -> AppResult<Html<String>> {
    let canon = normalize_code(&code);
    let row: Option<(String, String, Decimal, NaiveDate, String, String)> = if code_checks(&canon) {
        sqlx::query_as(
            "SELECT v.display_number, v.status::text, v.balance, v.valid_until, c.name, b.name
             FROM vouchers v JOIN companies c ON c.id = v.issuer_company_id JOIN brands b ON b.id = v.brand_id
             WHERE v.code = $1",
        )
        .bind(&canon)
        .fetch_optional(&state.pool)
        .await?
    } else {
        None
    };
    let page = match row {
        Some((num, status, balance, valid_until, issuer, brand)) => PublicPage {
            found: true,
            display_number: num,
            ok: status == "active" && valid_until >= today_zg() && balance > Decimal::ZERO,
            status: status_hr(&status),
            balance: eur(balance),
            valid_until: fmt_date(valid_until),
            issuer,
            brand,
        },
        None => PublicPage {
            found: false,
            display_number: String::new(),
            status: "",
            ok: false,
            balance: String::new(),
            valid_until: String::new(),
            issuer: String::new(),
            brand: String::new(),
        },
    };
    super::html(page)
}

// ---------- monthly report (per issuer) ----------

fn month_bounds(month: &str) -> AppResult<(NaiveDate, NaiveDate)> {
    let start: NaiveDate = format!("{month}-01")
        .parse()
        .map_err(|_| AppError::Bad("Mjesec mora biti u obliku GGGG-MM.".into()))?;
    let end = start.checked_add_months(Months::new(1)).unwrap_or(start);
    Ok((start, end))
}

fn prev_month() -> String {
    let today = today_zg();
    let prev = today.with_day(1).unwrap_or(today) - chrono::Duration::days(1);
    prev.format("%Y-%m").to_string()
}

pub struct ReportCompany {
    pub company: String,
    pub sold_count: i64,
    pub sold: String,
    pub sold_cash: String,
    pub sold_card: String,
    pub sold_transfer: String,
    pub redeemed_internal: String,
    pub redeemed_cross: String,
    pub reversed: String,
    pub expired_income: String,
    pub refunded: String,
    pub voided: String,
    pub accepted_foreign: String, // as redeemer: other issuers' vouchers redeemed here
    pub liability_end: String,
}

#[derive(Template)]
#[template(path = "pages/voucher_report.html")]
struct ReportPage {
    s: Session,
    active: &'static str,
    month: String,
    rows: Vec<ReportCompany>,
    end_date: String,
}

pub(crate) struct ReportData {
    pub rows: Vec<ReportCompany>,
    pub end_date: NaiveDate,
}

pub(crate) async fn report_data(pool: &PgPool, brand_id: i64, month: &str) -> AppResult<ReportData> {
    let (start, end) = month_bounds(month)?;
    let companies: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM companies WHERE brand_id = $1 ORDER BY id")
        .bind(brand_id)
        .fetch_all(pool)
        .await?;
    let mut rows = vec![];
    for (cid, name) in companies {
        // Sales by payment method (active sales only; void excluded).
        let sales: Vec<(Option<PaymentMethod>, i64, Option<Decimal>)> = sqlx::query_as(
            "SELECT v.payment_method, COUNT(*), SUM(t.amount)
             FROM voucher_transactions t JOIN vouchers v ON v.id = t.voucher_id
             WHERE v.issuer_company_id = $1 AND t.kind = 'sale'
               AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
               AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date < $3
             GROUP BY 1",
        )
        .bind(cid)
        .bind(start)
        .bind(end)
        .fetch_all(pool)
        .await?;
        let (mut sold_count, mut sold, mut cash, mut card, mut transfer) = (0i64, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        for (pm, n, sum) in sales {
            let sum = sum.unwrap_or_default();
            sold_count += n;
            sold += sum;
            match pm {
                Some(PaymentMethod::Cash) => cash += sum,
                Some(PaymentMethod::Card) => card += sum,
                _ => transfer += sum,
            }
        }
        // Ledger sums by kind for this issuer's vouchers in the month.
        let kinds: Vec<(String, bool, Option<Decimal>)> = sqlx::query_as(
            "SELECT t.kind::text, (t.company_id = v.issuer_company_id), SUM(t.amount)
             FROM voucher_transactions t JOIN vouchers v ON v.id = t.voucher_id
             WHERE v.issuer_company_id = $1 AND t.kind <> 'sale'
               AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
               AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date < $3
             GROUP BY 1, 2",
        )
        .bind(cid)
        .bind(start)
        .bind(end)
        .fetch_all(pool)
        .await?;
        let (mut ri, mut rc, mut rev, mut exp, mut refund, mut voided) =
            (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        for (kind, internal, sum) in kinds {
            let sum = sum.unwrap_or_default();
            match kind.as_str() {
                "redeem" if internal => ri += -sum,
                "redeem" => rc += -sum,
                "redeem_reversal" => rev += sum,
                "expire" => exp += -sum,
                "reactivate" => exp -= sum,
                "refund" => refund += -sum,
                "void" => voided += -sum,
                _ => {}
            }
        }
        let (foreign,): (Option<Decimal>,) = sqlx::query_as(
            "SELECT -SUM(t.amount) FROM voucher_transactions t JOIN vouchers v ON v.id = t.voucher_id
             WHERE t.company_id = $1 AND v.issuer_company_id <> $1 AND t.kind IN ('redeem', 'redeem_reversal')
               AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
               AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date < $3",
        )
        .bind(cid)
        .bind(start)
        .bind(end)
        .fetch_one(pool)
        .await?;
        // Liability at month end = ledger sum up to the end (sale − use − expire …).
        let (liab,): (Option<Decimal>,) = sqlx::query_as(
            "SELECT SUM(t.amount) FROM voucher_transactions t JOIN vouchers v ON v.id = t.voucher_id
             WHERE v.issuer_company_id = $1 AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date < $2",
        )
        .bind(cid)
        .bind(end)
        .fetch_one(pool)
        .await?;
        rows.push(ReportCompany {
            company: name,
            sold_count,
            sold: eur(sold),
            sold_cash: eur(cash),
            sold_card: eur(card),
            sold_transfer: eur(transfer),
            redeemed_internal: eur(ri),
            redeemed_cross: eur(rc),
            reversed: eur(rev),
            expired_income: eur(exp),
            refunded: eur(refund),
            voided: eur(voided),
            accepted_foreign: eur(foreign.unwrap_or_default()),
            liability_end: eur(liab.unwrap_or_default()),
        });
    }
    Ok(ReportData { rows, end_date: end - chrono::Duration::days(1) })
}

#[derive(Deserialize)]
pub struct MonthQuery {
    pub month: Option<String>,
}

pub async fn report(State(state): State<AppState>, s: Session, Query(q): Query<MonthQuery>) -> AppResult<Html<String>> {
    s.require(s.role.can_view_reports())?;
    let month = q.month.filter(|m| !m.is_empty()).unwrap_or_else(|| today_zg().format("%Y-%m").to_string());
    let data = report_data(&state.pool, s.brand_id, &month).await?;
    super::html(ReportPage { s, active: "vouchers", month, rows: data.rows, end_date: fmt_date(data.end_date) })
}

fn csv_response(filename: &str, body: String) -> Response {
    use axum::http::header;
    let mut bytes = vec![0xef, 0xbb, 0xbf];
    bytes.extend(body.into_bytes());
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\"")),
        ],
        bytes,
    )
        .into_response()
}

fn csv_field(v: &str) -> String {
    if v.contains(';') || v.contains('"') || v.contains('\n') {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_string()
    }
}

pub async fn report_csv(State(state): State<AppState>, s: Session, Query(q): Query<MonthQuery>) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let month = q.month.filter(|m| !m.is_empty()).unwrap_or_else(prev_month);
    let out = report_csv_body(&state.pool, s.brand_id, &month).await?;
    Ok(csv_response(&format!("bonovi_{month}.csv"), out))
}

/// Per-issuer monthly voucher summary as CSV (all companies of the brand).
pub(crate) async fn report_csv_body(pool: &PgPool, brand_id: i64, month: &str) -> AppResult<String> {
    let data = report_data(pool, brand_id, month).await?;
    let mut out = String::from(
        "Tvrtka (izdavatelj);Prodano bonova;Prodano ukupno;Gotovina;Kartica;Virman;Iskorišteno interno;Iskorišteno kod drugih firmi;Storno iskorištenja;Istek → prihod;Povrati;Poništeno;Tuđi bonovi iskorišteni kod nas;Saldo obveza na kraju mjeseca\n",
    );
    for r in data.rows {
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
            csv_field(&r.company),
            r.sold_count,
            r.sold,
            r.sold_cash,
            r.sold_card,
            r.sold_transfer,
            r.redeemed_internal,
            r.redeemed_cross,
            r.reversed,
            r.expired_income,
            r.refunded,
            r.voided,
            r.accepted_foreign,
            r.liability_end
        ));
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct DateQuery {
    pub date: Option<String>,
}

/// Open vouchers with their balance on a given day (konto usklađenje).
pub async fn open_csv(State(state): State<AppState>, s: Session, Query(q): Query<DateQuery>) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let date: NaiveDate = match q.date.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => d.parse().map_err(|_| AppError::Bad("Neispravan datum.".into()))?,
        None => today_zg(),
    };
    let out = open_csv_body(&state.pool, s.brand_id, date).await?;
    Ok(csv_response(&format!("bonovi_saldo_{date}.csv"), out))
}

/// Open vouchers (balance > 0) of every issuer on `date` as CSV.
pub(crate) async fn open_csv_body(pool: &PgPool, brand_id: i64, date: NaiveDate) -> AppResult<String> {
    let rows: Vec<(String, String, String, DateTime<Utc>, NaiveDate, Decimal, Option<Decimal>)> = sqlx::query_as(
        "SELECT c.name, v.display_number, v.code, v.sold_at, v.valid_until, v.face_value,
                (SELECT SUM(t.amount) FROM voucher_transactions t WHERE t.voucher_id = v.id
                  AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date <= $2)
         FROM vouchers v JOIN companies c ON c.id = v.issuer_company_id
         WHERE v.brand_id = $1 ORDER BY c.id, v.id",
    )
    .bind(brand_id)
    .bind(date)
    .fetch_all(pool)
    .await?;
    let mut out = String::from("Izdavatelj;Broj bona;Kod;Prodano;Vrijedi do;Nominala;Saldo na dan\n");
    let mut total = Decimal::ZERO;
    for (company, num, code, sold, vu, face, bal) in rows {
        let bal = bal.unwrap_or_default();
        if bal <= Decimal::ZERO {
            continue;
        }
        total += bal;
        out.push_str(&format!(
            "{};{};{};{};{};{};{}\n",
            csv_field(&company),
            num,
            mask_code(&code),
            fmt_dt(sold),
            fmt_date(vu),
            eur(face),
            eur(bal)
        ));
    }
    out.push_str(&format!(";;;;;UKUPNO;{}\n", eur(total)));
    Ok(out)
}

// ---------- settlements (namire) ----------

pub struct SettlementLine {
    pub when: String,
    pub kind: &'static str,
    pub invoice: String,
    pub office: String,
    pub voucher: String,
    pub holder: String,
    pub amount: String,
}

#[derive(sqlx::FromRow)]
pub struct SettlementHead {
    pub id: i64,
    pub issuer_company_id: i64,
    pub redeemer_company_id: i64,
    pub issuer: String,
    pub issuer_addr: String,
    pub issuer_city: String,
    pub issuer_oib: String,
    pub issuer_vat: bool,
    pub redeemer: String,
    pub redeemer_addr: String,
    pub redeemer_city: String,
    pub redeemer_oib: String,
    pub redeemer_iban: Option<String>,
    pub period_month: NaiveDate,
    pub display_number: Option<String>,
    pub redeemed: Decimal,
    pub reversed: Decimal,
    pub net: Decimal,
    pub commission_pct: Decimal,
    pub commission_net: Decimal,
    pub commission_vat: Decimal,
    pub payable: Decimal,
    pub status: String,
    pub commission_invoice_id: Option<i64>,
    pub commission_invoice_number: Option<String>,
    pub offset_settlement_id: Option<i64>,
    pub offset_number: Option<String>,
    pub offset_payable: Option<Decimal>,
    pub locked_at: Option<DateTime<Utc>>,
    pub paid_at: Option<NaiveDate>,
    pub paid_amount: Option<Decimal>,
    pub paid_ref: String,
}

const SETTLEMENT_SQL: &str = "
    SELECT st.id, st.issuer_company_id, st.redeemer_company_id,
           ci.name AS issuer, ci.address AS issuer_addr, ci.city AS issuer_city, trim(ci.oib) AS issuer_oib, ci.vat_liable AS issuer_vat,
           cr.name AS redeemer, cr.address AS redeemer_addr, cr.city AS redeemer_city, trim(cr.oib) AS redeemer_oib, cr.iban AS redeemer_iban,
           st.period_month, st.display_number, st.redeemed, st.reversed, st.net, st.commission_pct,
           st.commission_net, st.commission_vat, st.payable, st.status, st.commission_invoice_id,
           i.display_number AS commission_invoice_number, st.offset_settlement_id,
           os.display_number AS offset_number, os.payable AS offset_payable,
           st.locked_at, st.paid_at, st.paid_amount, st.paid_ref
    FROM voucher_settlements st
    JOIN companies ci ON ci.id = st.issuer_company_id
    JOIN companies cr ON cr.id = st.redeemer_company_id
    LEFT JOIN invoices i ON i.id = st.commission_invoice_id
    LEFT JOIN voucher_settlements os ON os.id = st.offset_settlement_id";

async fn load_settlement(pool: &PgPool, brand_id: i64, id: i64) -> AppResult<SettlementHead> {
    sqlx::query_as::<_, SettlementHead>(&format!("{SETTLEMENT_SQL} WHERE st.id = $1 AND ci.brand_id = $2"))
        .bind(id)
        .bind(brand_id)
        .fetch_optional(pool)
        .await?
        .ok_or(AppError::NotFound)
}

/// Create the missing draft settlements for every (issuer, redeemer) pair
/// with unsettled cross-company redemptions dated before the period end.
pub async fn ensure_drafts(pool: &PgPool, brand_id: i64, period: NaiveDate) -> AppResult<usize> {
    let end = period.checked_add_months(Months::new(1)).unwrap_or(period);
    let pairs: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT v.issuer_company_id, t.company_id
         FROM voucher_transactions t JOIN vouchers v ON v.id = t.voucher_id
         WHERE v.brand_id = $1 AND t.kind IN ('redeem', 'redeem_reversal') AND t.settlement_id IS NULL
           AND t.company_id <> v.issuer_company_id
           AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date < $2
         GROUP BY 1, 2",
    )
    .bind(brand_id)
    .bind(end)
    .fetch_all(pool)
    .await?;
    let mut created = 0;
    for (issuer, redeemer) in pairs {
        let res = sqlx::query(
            "INSERT INTO voucher_settlements (issuer_company_id, redeemer_company_id, period_month)
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(issuer)
        .bind(redeemer)
        .bind(period)
        .execute(pool)
        .await?;
        created += res.rows_affected() as usize;
    }
    Ok(created)
}

type SettlementLineRow = (i64, DateTime<Utc>, String, Decimal, Option<String>, Option<String>, String, Option<String>, Option<String>);

async fn settlement_lines(pool: &PgPool, h: &SettlementHead) -> AppResult<Vec<SettlementLineRow>> {
    let end = h.period_month.checked_add_months(Months::new(1)).unwrap_or(h.period_month);
    let locked = h.status != "draft";
    Ok(sqlx::query_as(
        "SELECT t.id, t.created_at, t.kind::text, t.amount, i.display_number, o.name, v.display_number,
                hc.name, COALESCE(hc.loyalty_card_uid, v.card_uid)
         FROM voucher_transactions t
         JOIN vouchers v ON v.id = t.voucher_id
         LEFT JOIN invoices i ON i.id = t.invoice_id
         LEFT JOIN offices o ON o.id = t.office_id
         LEFT JOIN customers hc ON hc.id = v.holder_customer_id
         WHERE v.issuer_company_id = $1 AND t.company_id = $2 AND t.kind IN ('redeem', 'redeem_reversal')
           AND (($3 AND t.settlement_id = $4)
                OR (NOT $3 AND t.settlement_id IS NULL AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date < $5))
         ORDER BY t.id",
    )
    .bind(h.issuer_company_id)
    .bind(h.redeemer_company_id)
    .bind(locked)
    .bind(h.id)
    .bind(end)
    .fetch_all(pool)
    .await?)
}

struct Totals {
    redeemed: Decimal,
    reversed: Decimal,
    net: Decimal,
    pct: Decimal,
    commission_net: Decimal,
    commission_vat: Decimal,
    payable: Decimal,
}

async fn commission_pct(pool: &PgPool, brand_id: i64, issuer: i64, redeemer: i64, period: NaiveDate) -> AppResult<Decimal> {
    let over: Option<(Decimal,)> = sqlx::query_as(
        "SELECT commission_pct FROM voucher_agreements
         WHERE issuer_company_id = $1 AND redeemer_company_id = $2 AND valid_from <= $3
           AND (valid_to IS NULL OR valid_to >= $3)
         ORDER BY valid_from DESC LIMIT 1",
    )
    .bind(issuer)
    .bind(redeemer)
    .bind(period)
    .fetch_optional(pool)
    .await?;
    if let Some((p,)) = over {
        return Ok(p);
    }
    Ok(brand_cfg(pool, brand_id).await?.commission_pct)
}

fn totals(lines: &[SettlementLineRow], pct: Decimal, issuer_vat: bool) -> Totals {
    let redeemed: Decimal = lines.iter().filter(|l| l.2 == "redeem").map(|l| -l.3).sum();
    let reversed: Decimal = lines.iter().filter(|l| l.2 == "redeem_reversal").map(|l| l.3).sum();
    let net = round2(redeemed - reversed);
    let commission_net = round2(net.max(Decimal::ZERO) * pct / Decimal::from(100));
    let commission_vat = if issuer_vat { round2(commission_net * Decimal::from(25) / Decimal::from(100)) } else { Decimal::ZERO };
    Totals { redeemed, reversed, net, pct, commission_net, commission_vat, payable: round2(net - commission_net - commission_vat) }
}

pub struct SettlementRow {
    pub id: i64,
    pub number: String,
    pub issuer: String,
    pub redeemer: String,
    pub period: String,
    pub net: String,
    pub commission: String,
    pub payable: String,
    pub status: String,
    pub status_key: String,
}

#[derive(Template)]
#[template(path = "pages/settlements.html")]
struct SettlementsPage {
    s: Session,
    active: &'static str,
    month: String,
    rows: Vec<SettlementRow>,
}

pub fn settlement_status_hr(s: &str) -> &'static str {
    match s {
        "draft" => "nacrt",
        "locked" => "zaključan — čeka uplatu",
        "paid" => "plaćen",
        _ => "?",
    }
}

pub async fn settlements(State(state): State<AppState>, s: Session, Query(q): Query<MonthQuery>) -> AppResult<Html<String>> {
    s.require(s.role.can_view_reports())?;
    let month = q.month.filter(|m| !m.is_empty()).unwrap_or_else(prev_month);
    let (start, _) = month_bounds(&month)?;
    ensure_drafts(&state.pool, s.brand_id, start).await?;
    let heads: Vec<SettlementHead> = sqlx::query_as(&format!(
        "{SETTLEMENT_SQL} WHERE ci.brand_id = $1 AND st.period_month = $2 ORDER BY st.issuer_company_id, st.redeemer_company_id"
    ))
    .bind(s.brand_id)
    .bind(start)
    .fetch_all(&state.pool)
    .await?;
    let mut rows = vec![];
    for h in heads {
        let (net, comm, payable) = if h.status == "draft" {
            let lines = settlement_lines(&state.pool, &h).await?;
            let pct = commission_pct(&state.pool, s.brand_id, h.issuer_company_id, h.redeemer_company_id, h.period_month).await?;
            let t = totals(&lines, pct, h.issuer_vat);
            (t.net, t.commission_net + t.commission_vat, t.payable)
        } else {
            (h.net, h.commission_net + h.commission_vat, h.payable)
        };
        rows.push(SettlementRow {
            id: h.id,
            number: h.display_number.clone().unwrap_or_else(|| "nacrt".into()),
            issuer: h.issuer.clone(),
            redeemer: h.redeemer.clone(),
            period: h.period_month.format("%m/%Y").to_string(),
            net: eur(net),
            commission: eur(comm),
            payable: eur(payable),
            status: settlement_status_hr(&h.status).to_string(),
            status_key: h.status.clone(),
        });
    }
    super::html(SettlementsPage { s, active: "vouchers", month, rows })
}

#[derive(Template)]
#[template(path = "pages/settlement_detail.html")]
struct SettlementPage {
    s: Session,
    active: &'static str,
    h: SettlementHead,
    period: String,
    number: String,
    status: &'static str,
    lines: Vec<SettlementLine>,
    redeemed: String,
    reversed: String,
    net: String,
    pct: String,
    commission_net: String,
    commission_vat: String,
    payable: String,
    offset_diff: String,
    due: String,
    locked_at: String,
    paid_at: String,
    paid_amount: String,
    paid_input: String,
    mismatch: bool,
    can_lock: bool,
    lock_after_month: String, // non-empty while the period is still running (draft, owner)
    can_offset: Option<(i64, String, String)>, // opposite locked settlement: id, number, payable
    can_pay: bool,
}

fn due_date(period: NaiveDate) -> NaiveDate {
    let next = period.checked_add_months(Months::new(1)).unwrap_or(period);
    next.with_day(15).unwrap_or(next)
}

pub async fn settlement_detail(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Html<String>> {
    s.require(s.role.can_view_reports())?;
    let h = load_settlement(&state.pool, s.brand_id, id).await?;
    let raw = settlement_lines(&state.pool, &h).await?;
    let t = if h.status == "draft" {
        let pct = commission_pct(&state.pool, s.brand_id, h.issuer_company_id, h.redeemer_company_id, h.period_month).await?;
        totals(&raw, pct, h.issuer_vat)
    } else {
        Totals {
            redeemed: h.redeemed,
            reversed: h.reversed,
            net: h.net,
            pct: h.commission_pct,
            commission_net: h.commission_net,
            commission_vat: h.commission_vat,
            payable: h.payable,
        }
    };
    let lines = raw
        .iter()
        .map(|(_, at, kind, amount, inv, office, voucher, hname, hcard)| SettlementLine {
            when: fmt_dt(*at),
            kind: tx_kind_hr(kind),
            invoice: inv.clone().unwrap_or_default(),
            office: office.clone().unwrap_or_default(),
            voucher: voucher.clone(),
            holder: holder_label(hname, hcard),
            amount: eur(-*amount),
        })
        .collect();
    // Opposite direction in the same month, locked and not yet offset.
    let opposite: Option<(i64, Option<String>, Decimal)> = sqlx::query_as(
        "SELECT id, display_number, payable FROM voucher_settlements
         WHERE issuer_company_id = $1 AND redeemer_company_id = $2 AND period_month = $3
           AND status IN ('locked', 'paid') AND offset_settlement_id IS NULL",
    )
    .bind(h.redeemer_company_id)
    .bind(h.issuer_company_id)
    .bind(h.period_month)
    .fetch_optional(&state.pool)
    .await?;
    let owner = s.role.can_admin_company();
    let can_offset = if owner && h.status == "locked" && h.offset_settlement_id.is_none() {
        opposite.map(|(oid, num, pay)| (oid, num.unwrap_or_default(), eur(pay)))
    } else {
        None
    };
    let offset_diff = match (h.offset_settlement_id, h.offset_payable) {
        (Some(_), Some(op)) => eur(t.payable - op),
        _ => String::new(),
    };
    let expected = match h.offset_payable {
        Some(op) => t.payable - op,
        None => t.payable,
    };
    let mismatch = h.paid_amount.map(|p| p != expected).unwrap_or(false);
    let period_end = h.period_month.checked_add_months(Months::new(1)).unwrap_or(h.period_month);
    let month_ended = today_zg() >= period_end;
    super::html(SettlementPage {
        lock_after_month: if owner && h.status == "draft" && !month_ended { fmt_date(period_end) } else { String::new() },
        period: h.period_month.format("%m/%Y").to_string(),
        number: h.display_number.clone().unwrap_or_else(|| "nacrt".into()),
        status: settlement_status_hr(&h.status),
        lines,
        redeemed: eur(t.redeemed),
        reversed: eur(t.reversed),
        net: eur(t.net),
        pct: t.pct.normalize().to_string(),
        commission_net: eur(t.commission_net),
        commission_vat: eur(t.commission_vat),
        payable: eur(t.payable),
        offset_diff,
        due: fmt_date(due_date(h.period_month)),
        locked_at: h.locked_at.map(fmt_dt).unwrap_or_default(),
        paid_at: h.paid_at.map(fmt_date).unwrap_or_default(),
        paid_amount: h.paid_amount.map(eur).unwrap_or_default(),
        paid_input: format!("{:.2}", expected).replace('.', ","),
        mismatch,
        can_lock: owner && h.status == "draft" && !raw.is_empty() && month_ended,
        can_offset,
        can_pay: owner && h.status == "locked",
        s,
        active: "vouchers",
        h,
    })
}

/// Lock: number the settlement, bind the transactions, freeze the totals and
/// issue the issuer's commission invoice (B2B → eRačun).
pub async fn settlement_lock(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    let h = load_settlement(&state.pool, s.brand_id, id).await?;
    if h.status != "draft" {
        return Err(AppError::Bad("Obračun je već zaključan.".into()));
    }
    let end = h.period_month.checked_add_months(Months::new(1)).unwrap_or(h.period_month);
    if today_zg() < end {
        return Err(AppError::Bad(format!(
            "Obračun za {} može se zaključati tek nakon isteka mjeseca ({}); iskorištenja do kraja mjeseca još ulaze u njega.",
            h.period_month.format("%m/%Y"),
            fmt_date(end)
        )));
    }
    let raw = settlement_lines(&state.pool, &h).await?;
    if raw.is_empty() {
        return Err(AppError::Bad("Obračun nema stavki.".into()));
    }
    let pct = commission_pct(&state.pool, s.brand_id, h.issuer_company_id, h.redeemer_company_id, h.period_month).await?;
    let t = totals(&raw, pct, h.issuer_vat);
    let year = today_zg().year();

    let mut tx = state.pool.begin().await?;
    let (number,): (i32,) = sqlx::query_as(
        "INSERT INTO document_counters (company_id, kind, year, last_number) VALUES ($1, 'namira', $2, 1)
         ON CONFLICT (company_id, kind, year)
         DO UPDATE SET last_number = document_counters.last_number + 1
         RETURNING last_number",
    )
    .bind(h.issuer_company_id)
    .bind(year)
    .fetch_one(&mut *tx)
    .await?;
    let display_number = format!("NAM-{number}/{year}");
    let bound = sqlx::query(
        "UPDATE voucher_transactions t SET settlement_id = $1
         FROM vouchers v
         WHERE v.id = t.voucher_id AND v.issuer_company_id = $2 AND t.company_id = $3
           AND t.kind IN ('redeem', 'redeem_reversal') AND t.settlement_id IS NULL
           AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date < $4",
    )
    .bind(id)
    .bind(h.issuer_company_id)
    .bind(h.redeemer_company_id)
    .bind(end)
    .execute(&mut *tx)
    .await?;
    if bound.rows_affected() == 0 {
        return Err(AppError::Bad("Obračun nema stavki.".into()));
    }
    let invoice_id = if t.commission_net > Decimal::ZERO {
        Some(create_commission_invoice(&mut tx, &state, &s, &h, &t, &display_number).await?)
    } else {
        None
    };
    sqlx::query(
        "UPDATE voucher_settlements SET number = $2, year = $3, display_number = $4, redeemed = $5, reversed = $6,
                net = $7, commission_pct = $8, commission_net = $9, commission_vat = $10, payable = $11,
                status = 'locked', commission_invoice_id = $12, locked_at = now(), locked_by = $13
         WHERE id = $1 AND status = 'draft'",
    )
    .bind(id)
    .bind(number)
    .bind(year)
    .bind(&display_number)
    .bind(t.redeemed)
    .bind(t.reversed)
    .bind(t.net)
    .bind(t.pct)
    .bind(t.commission_net)
    .bind(t.commission_vat)
    .bind(t.payable)
    .bind(invoice_id)
    .bind(s.sub)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    if let Some(iid) = invoice_id {
        let (auto,): (bool,) = sqlx::query_as("SELECT einvoice_auto FROM companies WHERE id = $1")
            .bind(h.issuer_company_id)
            .fetch_one(&state.pool)
            .await?;
        if auto {
            if let Err(e) = super::invoices::send_einvoice_core(&state, iid).await {
                tracing::warn!(invoice = iid, error = %e, "commission eRačun failed");
            }
        }
    }
    Ok(Redirect::to(&format!("/bonovi/namire/{id}")).into_response())
}

/// The issuer's fee invoice to the redeemer — same shape as the inter-company
/// delivery invoice (is_b2b, transfer, fiscalized via eRačun).
async fn create_commission_invoice(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    s: &Session,
    h: &SettlementHead,
    t: &Totals,
    settlement_number: &str,
) -> AppResult<i64> {
    let reg: Option<(i64, i64, String, i32)> = sqlx::query_as(
        "SELECT r.id, o.id, o.premises_code, r.device_code FROM registers r
         JOIN offices o ON o.id = r.office_id
         WHERE o.company_id = $1 AND r.active AND o.active ORDER BY o.id, r.device_code LIMIT 1",
    )
    .bind(h.issuer_company_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((register_id, office_id, premises, device)) = reg else {
        return Err(AppError::Bad(format!("Tvrtka {} nema aktivan naplatni uređaj za numeraciju računa provizije.", h.issuer)));
    };
    let customer: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM customers WHERE brand_id = $1 AND oib = $2 AND is_company")
            .bind(s.brand_id)
            .bind(&h.redeemer_oib)
            .fetch_optional(&mut **tx)
            .await?;
    let customer_id = match customer {
        Some((cid,)) => cid,
        None => {
            let (cid,): (i64,) = sqlx::query_as(
                "INSERT INTO customers (brand_id, name, oib, address, is_company) VALUES ($1,$2,$3,$4,true) RETURNING id",
            )
            .bind(s.brand_id)
            .bind(&h.redeemer)
            .bind(&h.redeemer_oib)
            .bind(format!("{}, {}", h.redeemer_addr.trim(), h.redeemer_city.trim()).trim_matches([',', ' ']).to_string())
            .fetch_one(&mut **tx)
            .await?;
            cid
        }
    };
    // Hidden service line with its KPD (82.99.09 — ostale poslovne pomoćne usluge).
    let cfg = brand_cfg(&state.pool, s.brand_id).await?;
    let product_id = match cfg.commission_product_id {
        Some(p) => p,
        None => {
            let (pid,): (i64,) = sqlx::query_as(
                "INSERT INTO products (brand_id, name, price, vat_rate, is_service, kpd, unit, purpose)
                 VALUES ($1, 'Naknada za distribuciju poklon bonova', 0, 25, true, '82.99.09', 'kom', 'salon') RETURNING id",
            )
            .bind(s.brand_id)
            .fetch_one(&mut **tx)
            .await?;
            sqlx::query("UPDATE brands SET voucher_commission_product_id = $2 WHERE id = $1")
                .bind(s.brand_id)
                .bind(pid)
                .execute(&mut **tx)
                .await?;
            pid
        }
    };
    let year = today_zg().year();
    let (number,): (i32,) = sqlx::query_as(
        "INSERT INTO invoice_counters (register_id, year, last_number) VALUES ($1, $2, 1)
         ON CONFLICT (register_id, year)
         DO UPDATE SET last_number = invoice_counters.last_number + 1
         RETURNING last_number",
    )
    .bind(register_id)
    .bind(year)
    .fetch_one(&mut **tx)
    .await?;
    let display_number = format!("{number}/{premises}/{device}");
    let gross = round2(t.commission_net + t.commission_vat);
    let (invoice_id,): (i64,) = sqlx::query_as(
        "INSERT INTO invoices (company_id, office_id, register_id, user_id, customer_id,
                               number, year, display_number, payment_method, total, discount_total, is_b2b, buyer_ref)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'transfer',$9,0,true,$10) RETURNING id",
    )
    .bind(h.issuer_company_id)
    .bind(office_id)
    .bind(register_id)
    .bind(s.sub)
    .bind(customer_id)
    .bind(number)
    .bind(year)
    .bind(&display_number)
    .bind(gross)
    .bind(settlement_number)
    .fetch_one(&mut **tx)
    .await?;
    let name = format!(
        "Naknada za distribuciju i administraciju poklon bonova — {} ({} % od {} €, obračun {})",
        h.period_month.format("%m/%Y"),
        t.pct.normalize(),
        eur(t.net),
        settlement_number
    );
    sqlx::query(
        "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total)
         VALUES ($1, $2, $3, 1, $4, 0, 25, $4)",
    )
    .bind(invoice_id)
    .bind(product_id)
    .bind(&name)
    .bind(gross)
    .execute(&mut **tx)
    .await?;
    Ok(invoice_id)
}

pub async fn settlement_offset(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    let h = load_settlement(&state.pool, s.brand_id, id).await?;
    if h.status != "locked" || h.offset_settlement_id.is_some() {
        return Err(AppError::Bad("Prijeboj je moguć samo za zaključan obračun bez prijeboja.".into()));
    }
    let res = sqlx::query(
        "WITH o AS (
            SELECT id FROM voucher_settlements
            WHERE issuer_company_id = $2 AND redeemer_company_id = $3 AND period_month = $4
              AND status IN ('locked', 'paid') AND offset_settlement_id IS NULL LIMIT 1)
         UPDATE voucher_settlements st SET offset_settlement_id = CASE WHEN st.id = $1 THEN o.id ELSE $1 END
         FROM o WHERE st.id IN ($1, o.id)",
    )
    .bind(id)
    .bind(h.redeemer_company_id)
    .bind(h.issuer_company_id)
    .bind(h.period_month)
    .execute(&state.pool)
    .await?;
    if res.rows_affected() < 2 {
        return Err(AppError::Bad("Nema zaključanog obračuna suprotnog smjera za isti mjesec.".into()));
    }
    Ok(Redirect::to(&format!("/bonovi/namire/{id}")).into_response())
}

#[derive(Deserialize)]
pub struct PaidForm {
    #[serde(default)]
    pub paid_on: String,
    #[serde(default)]
    pub amount: String,
    #[serde(default)]
    pub reference: String,
}

/// Record the payout. The amount must match to the cent (after an offset,
/// the difference); a mismatch keeps the settlement locked and raises the
/// dashboard alarm.
pub async fn settlement_paid(State(state): State<AppState>, s: Session, Path(id): Path<i64>, Form(f): Form<PaidForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    let h = load_settlement(&state.pool, s.brand_id, id).await?;
    if h.status != "locked" {
        return Err(AppError::Bad("Samo zaključan obračun može se označiti plaćenim.".into()));
    }
    let paid_on: NaiveDate = match f.paid_on.trim() {
        "" => today_zg(),
        v => v.parse().map_err(|_| AppError::Bad("Neispravan datum.".into()))?,
    };
    let amount = parse_amount(&f.amount).ok_or(AppError::Bad("Neispravan iznos.".into()))?;
    let expected = h.payable - h.offset_payable.unwrap_or_default();
    let status = if amount == expected { "paid" } else { "locked" };
    sqlx::query(
        "UPDATE voucher_settlements SET paid_at = $2, paid_amount = $3, paid_ref = $4, status = $5 WHERE id = $1",
    )
    .bind(id)
    .bind(paid_on)
    .bind(amount)
    .bind(f.reference.trim())
    .bind(status)
    .execute(&state.pool)
    .await?;
    if status == "paid" {
        // The commission invoice is settled by the same transfer (prijeboj).
        if let Some(iid) = h.commission_invoice_id {
            let _ = sqlx::query("UPDATE invoices SET paid_at = $2 WHERE id = $1 AND paid_at IS NULL")
                .bind(iid)
                .bind(paid_on)
                .execute(&state.pool)
                .await;
        }
        if let (Some(oid), Some(_)) = (h.offset_settlement_id, h.offset_payable) {
            let _ = sqlx::query("UPDATE voucher_settlements SET status = 'paid', paid_at = $2, paid_amount = payable, paid_ref = $3 WHERE id = $1 AND status = 'locked'")
                .bind(oid)
                .bind(paid_on)
                .bind(format!("prijeboj s {}", h.display_number.clone().unwrap_or_default()))
                .execute(&state.pool)
                .await;
        }
    }
    Ok(Redirect::to(&format!("/bonovi/namire/{id}")).into_response())
}

pub async fn settlement_pdf(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let h = load_settlement(&state.pool, s.brand_id, id).await?;
    let raw = settlement_lines(&state.pool, &h).await?;
    let t = if h.status == "draft" {
        let pct = commission_pct(&state.pool, s.brand_id, h.issuer_company_id, h.redeemer_company_id, h.period_month).await?;
        totals(&raw, pct, h.issuer_vat)
    } else {
        Totals { redeemed: h.redeemed, reversed: h.reversed, net: h.net, pct: h.commission_pct, commission_net: h.commission_net, commission_vat: h.commission_vat, payable: h.payable }
    };
    use crate::pdf::{Col, PaymentSlip, PdfDoc};
    let number = h.display_number.clone().unwrap_or_else(|| "NACRT".into());
    let rows = raw
        .iter()
        .enumerate()
        .map(|(i, (_, at, kind, amount, inv, office, voucher, hname, hcard))| {
            vec![
                format!("{}.", i + 1),
                at.with_timezone(&Zagreb).format("%d.%m.%Y").to_string(),
                match kind.as_str() {
                    "redeem_reversal" => format!("{} (storno)", inv.clone().unwrap_or_default()),
                    _ => inv.clone().unwrap_or_default(),
                },
                office.clone().unwrap_or_default(),
                voucher.clone(),
                holder_label(hname, hcard),
                format!("{} €", eur(-*amount)),
            ]
        })
        .collect();
    let mut totals_rows = vec![
        ("Iskorišteno".to_string(), format!("{} €", eur(t.redeemed))),
        ("Storno".to_string(), format!("−{} €", eur(t.reversed))),
        ("Neto međufirmina iskorištenja".to_string(), format!("{} €", eur(t.net))),
        (format!("Naknada izdavatelja {} % (čl. 8.)", t.pct.normalize()), format!("−{} €", eur(t.commission_net))),
    ];
    if h.issuer_vat {
        totals_rows.push(("PDV 25 % na naknadu".into(), format!("−{} €", eur(t.commission_vat))));
    }
    totals_rows.push(("ZA ISPLATU IZVOĐAČU".into(), format!("{} €", eur(t.payable))));
    let mut meta = vec![
        ("Razdoblje".to_string(), format!("{} – {}", fmt_date(h.period_month), fmt_date(h.period_month.checked_add_months(Months::new(1)).unwrap_or(h.period_month) - chrono::Duration::days(1)))),
        ("Status".to_string(), settlement_status_hr(&h.status).to_string()),
        ("Rok plaćanja".to_string(), fmt_date(due_date(h.period_month))),
    ];
    if let Some(n) = &h.commission_invoice_number {
        meta.push(("Račun za naknadu".into(), n.clone()));
    }
    if let (Some(n), Some(op)) = (&h.offset_number, h.offset_payable) {
        meta.push(("Prijeboj s obračunom".into(), format!("{n} ({} €) — plaća se razlika {} €", eur(op), eur(t.payable - op))));
    }
    let note = format!(
        "Pravna osnova: Ugovor o izdavanju i uzajamnom prihvaćanju poklon bonova, čl. 7.–9. Prijenos iznosa iskorištenja nije isporuka i za njega se ne izdaje račun; naknada izdavatelja zaračunava se računom {} i prebija s ovim obračunom (čl. 195.–202. ZOO). Prigovor u roku 5 radnih dana od dostave; šutnja = prihvat.",
        h.commission_invoice_number.clone().unwrap_or_else(|| "—".into())
    );
    let payment = h.redeemer_iban.as_deref().map(str::trim).filter(|i| !i.is_empty() && t.payable > Decimal::ZERO).map(|iban| {
        use rust_decimal::prelude::ToPrimitive;
        let amount = t.payable - h.offset_payable.unwrap_or_default();
        PaymentSlip {
            hub3: crate::hub3::Hub3 {
                amount_cents: (round2(amount.max(Decimal::ZERO)) * Decimal::from(100)).trunc().to_i64().unwrap_or(0),
                payer: [h.issuer.clone(), h.issuer_addr.clone(), h.issuer_city.clone()],
                receiver: [h.redeemer.clone(), h.redeemer_addr.clone(), h.redeemer_city.clone()],
                iban: iban.to_string(),
                model: "00".into(),
                reference: number.clone(),
                purpose: String::new(),
                description: format!("Obracun poklon bonova {number}"),
            },
            amount: format!("={}", eur(amount.max(Decimal::ZERO))),
        }
    });
    let bytes = crate::pdf::render(&PdfDoc {
        title: format!("Obračun {number}"),
        issuer: vec![h.issuer.clone(), format!("{}, {}", h.issuer_addr, h.issuer_city), format!("OIB: {}", h.issuer_oib)],
        meta,
        party_label: "Izvođač".into(),
        party: vec![h.redeemer.clone(), format!("{}, {}", h.redeemer_addr, h.redeemer_city), format!("OIB: {}", h.redeemer_oib)],
        columns: vec![
            Col { header: "R.br.", weight: 2, right: false },
            Col { header: "Datum", weight: 4, right: false },
            Col { header: "Račun izvođača", weight: 7, right: false },
            Col { header: "Poslovnica", weight: 5, right: false },
            Col { header: "Bon", weight: 4, right: false },
            Col { header: "Kupac / kartica", weight: 6, right: false },
            Col { header: "Iznos", weight: 4, right: true },
        ],
        rows,
        totals: totals_rows,
        note,
        signatures: vec!["Za izdavatelja", "Za izvođača"],
        payment,
        ..Default::default()
    })?;
    Ok(crate::pdf::response(&format!("obracun-{}.pdf", number.replace('/', "-")), bytes))
}

pub async fn settlement_csv(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let h = load_settlement(&state.pool, s.brand_id, id).await?;
    let raw = settlement_lines(&state.pool, &h).await?;
    let number = h.display_number.clone().unwrap_or_else(|| "nacrt".into());
    let mut out = String::from("Obračun;Izdavatelj;Izvođač;Datum;Vrsta;Račun izvođača;Poslovnica;Bon;Kupac;Kartica;Iznos\n");
    for (_, at, kind, amount, inv, office, voucher, hname, hcard) in raw {
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{};{}\n",
            number,
            csv_field(&h.issuer),
            csv_field(&h.redeemer),
            at.with_timezone(&Zagreb).format("%d.%m.%Y"),
            tx_kind_hr(&kind),
            inv.unwrap_or_default(),
            csv_field(&office.unwrap_or_default()),
            voucher,
            csv_field(&hname.unwrap_or_default()),
            hcard.unwrap_or_default(),
            eur(-amount)
        ));
    }
    Ok(csv_response(&format!("obracun-{}.csv", number.replace('/', "-")), out))
}

fn holder_label(name: &Option<String>, card: &Option<String>) -> String {
    match (name, card) {
        (Some(n), Some(c)) => format!("{n} ({c})"),
        (Some(n), None) => n.clone(),
        (None, Some(c)) => c.clone(),
        (None, None) => String::new(),
    }
}

// ---------- cross-company traffic & debts (Bonovi → Promet) ----------

#[derive(Deserialize)]
pub struct TrafficQuery {
    #[serde(default)]
    pub month: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub issuer: Option<i64>,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub redeemer: Option<i64>,
    /// "1" = only cross-company redemptions (default), "0" = everything.
    #[serde(default)]
    pub all: String,
    #[serde(default)]
    pub q: String,
}

pub struct PairRow {
    pub issuer_id: i64,
    pub issuer: String,
    pub redeemer_id: i64,
    pub redeemer: String,
    pub open: String,      // unsettled redemptions (not yet in a locked obračun)
    pub open_n: i64,
    pub locked: String,    // locked, unpaid payable
    pub locked_n: i64,
    pub paid_ytd: String,
}

pub struct NetRow {
    pub a: String,
    pub b: String,
    pub a_owes: String, // A → B (A issued, B redeemed): A owes B
    pub b_owes: String,
    pub net: String,    // positive: A pays B
    pub direction: String,
}

pub struct TrafficRow {
    pub when: String,
    pub kind: &'static str,
    pub voucher_id: i64,
    pub voucher: String,
    pub holder: String,
    pub issuer: String,
    pub redeemer: String,
    pub office: String,
    pub invoice: Option<(i64, String)>,
    pub amount: String,
    pub settlement: Option<(i64, String, String)>, // id, number, status
    pub cross: bool,
}

#[derive(Template)]
#[template(path = "pages/voucher_traffic.html")]
struct TrafficPage {
    s: Session,
    active: &'static str,
    month: String,
    issuer: i64,
    redeemer: i64,
    all: bool,
    q: String,
    companies: Vec<(i64, String)>,
    pairs: Vec<PairRow>,
    nets: Vec<NetRow>,
    rows: Vec<TrafficRow>,
}

#[derive(sqlx::FromRow)]
struct TrafficRaw {
    at: DateTime<Utc>,
    kind: String,
    amount: Decimal,
    voucher_id: i64,
    voucher: String,
    issuer_id: i64,
    issuer: String,
    redeemer_id: i64,
    redeemer: String,
    office: Option<String>,
    invoice_id: Option<i64>,
    invoice: Option<String>,
    holder: Option<String>,
    card: Option<String>,
    settlement_id: Option<i64>,
    settlement: Option<String>,
    settlement_status: Option<String>,
}

async fn traffic_rows(pool: &PgPool, brand_id: i64, q: &TrafficQuery, cross_only: bool) -> AppResult<Vec<TrafficRaw>> {
    let raw = q.q.trim();
    Ok(sqlx::query_as(
        "SELECT t.created_at AS at, t.kind::text AS kind, t.amount, v.id AS voucher_id, v.display_number AS voucher,
                ci.id AS issuer_id, ci.name AS issuer, cr.id AS redeemer_id, cr.name AS redeemer, o.name AS office,
                i.id AS invoice_id, i.display_number AS invoice, hc.name AS holder, COALESCE(hc.loyalty_card_uid, v.card_uid) AS card,
                st.id AS settlement_id, st.display_number AS settlement, st.status AS settlement_status
         FROM voucher_transactions t
         JOIN vouchers v ON v.id = t.voucher_id
         JOIN companies ci ON ci.id = v.issuer_company_id
         JOIN companies cr ON cr.id = t.company_id
         LEFT JOIN offices o ON o.id = t.office_id
         LEFT JOIN invoices i ON i.id = t.invoice_id
         LEFT JOIN customers hc ON hc.id = v.holder_customer_id
         LEFT JOIN voucher_settlements st ON st.id = t.settlement_id
         WHERE v.brand_id = $1 AND t.kind IN ('redeem', 'redeem_reversal')
           AND ($2 = '' OR to_char(t.created_at AT TIME ZONE 'Europe/Zagreb', 'YYYY-MM') = $2)
           AND ($3 = 0 OR v.issuer_company_id = $3)
           AND ($4 = 0 OR t.company_id = $4)
           AND (NOT $5 OR t.company_id <> v.issuer_company_id)
           AND ($6 = '' OR v.code = $7 OR v.display_number ILIKE '%' || $6 || '%'
                OR hc.name ILIKE '%' || $6 || '%' OR upper(trim(hc.loyalty_card_uid)) = upper($6)
                OR v.card_uid = upper($6) OR i.display_number ILIKE '%' || $6 || '%')
         ORDER BY t.id DESC LIMIT 500",
    )
    .bind(brand_id)
    .bind(q.month.trim())
    .bind(q.issuer.unwrap_or(0))
    .bind(q.redeemer.unwrap_or(0))
    .bind(cross_only)
    .bind(raw)
    .bind(normalize_code(raw))
    .fetch_all(pool)
    .await?)
}

async fn pair_rows(pool: &PgPool, brand_id: i64) -> AppResult<(Vec<PairRow>, Vec<NetRow>)> {
    let year_start = today_zg().with_day(1).and_then(|d| d.with_month(1)).unwrap_or(today_zg());
    let open: Vec<(i64, String, i64, String, Option<Decimal>, i64)> = sqlx::query_as(
        "SELECT ci.id, ci.name, cr.id, cr.name, SUM(-t.amount), COUNT(*)
         FROM voucher_transactions t
         JOIN vouchers v ON v.id = t.voucher_id
         JOIN companies ci ON ci.id = v.issuer_company_id
         JOIN companies cr ON cr.id = t.company_id
         WHERE v.brand_id = $1 AND t.kind IN ('redeem', 'redeem_reversal')
           AND t.company_id <> v.issuer_company_id AND t.settlement_id IS NULL
         GROUP BY 1, 2, 3, 4",
    )
    .bind(brand_id)
    .fetch_all(pool)
    .await?;
    let settled: Vec<(i64, String, i64, String, Option<Decimal>, i64, Option<Decimal>)> = sqlx::query_as(
        "SELECT ci.id, ci.name, cr.id, cr.name,
                SUM(st.payable) FILTER (WHERE st.status = 'locked'), COUNT(*) FILTER (WHERE st.status = 'locked'),
                SUM(st.payable) FILTER (WHERE st.status = 'paid' AND st.paid_at >= $2)
         FROM voucher_settlements st
         JOIN companies ci ON ci.id = st.issuer_company_id
         JOIN companies cr ON cr.id = st.redeemer_company_id
         WHERE ci.brand_id = $1 GROUP BY 1, 2, 3, 4",
    )
    .bind(brand_id)
    .bind(year_start)
    .fetch_all(pool)
    .await?;
    use std::collections::BTreeMap;
    let mut map: BTreeMap<(i64, i64), (String, String, Decimal, i64, Decimal, i64, Decimal)> = BTreeMap::new();
    for (ii, iname, ri, rname, sum, n) in open {
        let e = map.entry((ii, ri)).or_insert((iname, rname, Decimal::ZERO, 0, Decimal::ZERO, 0, Decimal::ZERO));
        e.2 += sum.unwrap_or_default();
        e.3 += n;
    }
    for (ii, iname, ri, rname, locked, ln, paid) in settled {
        let e = map.entry((ii, ri)).or_insert((iname, rname, Decimal::ZERO, 0, Decimal::ZERO, 0, Decimal::ZERO));
        e.4 += locked.unwrap_or_default();
        e.5 += ln;
        e.6 += paid.unwrap_or_default();
    }
    let pairs: Vec<PairRow> = map
        .iter()
        .map(|((ii, ri), (iname, rname, open, on, locked, ln, paid))| PairRow {
            issuer_id: *ii,
            issuer: iname.clone(),
            redeemer_id: *ri,
            redeemer: rname.clone(),
            open: eur(*open),
            open_n: *on,
            locked: eur(*locked),
            locked_n: *ln,
            paid_ytd: eur(*paid),
        })
        .collect();
    // Net position per unordered pair: what A still owes B minus what B owes A.
    let mut nets = vec![];
    let mut seen: Vec<(i64, i64)> = vec![];
    for ((a, b), (aname, bname, open_ab, _, locked_ab, _, _)) in map.iter() {
        let key = if a < b { (*a, *b) } else { (*b, *a) };
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let a_owes = *open_ab + *locked_ab;
        let b_owes = map.get(&(*b, *a)).map(|e| e.2 + e.4).unwrap_or_default();
        let net = a_owes - b_owes;
        nets.push(NetRow {
            a: aname.clone(),
            b: bname.clone(),
            a_owes: eur(a_owes),
            b_owes: eur(b_owes),
            net: eur(net.abs()),
            direction: if net > Decimal::ZERO {
                format!("{aname} → {bname}")
            } else if net < Decimal::ZERO {
                format!("{bname} → {aname}")
            } else {
                "izravnano".into()
            },
        });
    }
    Ok((pairs, nets))
}

pub async fn traffic(State(state): State<AppState>, s: Session, Query(q): Query<TrafficQuery>) -> AppResult<Html<String>> {
    s.require(s.role.can_view_reports())?;
    let all = q.all == "0";
    let raw = traffic_rows(&state.pool, s.brand_id, &q, !all).await?;
    let (pairs, nets) = pair_rows(&state.pool, s.brand_id).await?;
    let companies: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM companies WHERE brand_id = $1 ORDER BY id")
        .bind(s.brand_id)
        .fetch_all(&state.pool)
        .await?;
    let rows = raw
        .into_iter()
        .map(|r| TrafficRow {
            when: fmt_dt(r.at),
            kind: tx_kind_hr(&r.kind),
            voucher_id: r.voucher_id,
            voucher: r.voucher,
            holder: holder_label(&r.holder, &r.card),
            issuer: r.issuer,
            redeemer: r.redeemer,
            office: r.office.unwrap_or_default(),
            invoice: r.invoice_id.zip(r.invoice),
            amount: eur(-r.amount),
            settlement: match (r.settlement_id, r.settlement_status) {
                (Some(id), Some(st)) => Some((id, r.settlement.unwrap_or_else(|| "nacrt".into()), settlement_status_hr(&st).to_string())),
                _ => None,
            },
            cross: r.issuer_id != r.redeemer_id,
        })
        .collect();
    super::html(TrafficPage {
        s,
        active: "vouchers",
        month: q.month.trim().to_string(),
        issuer: q.issuer.unwrap_or(0),
        redeemer: q.redeemer.unwrap_or(0),
        all,
        q: q.q.trim().to_string(),
        companies,
        pairs,
        nets,
        rows,
    })
}

pub async fn traffic_csv(State(state): State<AppState>, s: Session, Query(q): Query<TrafficQuery>) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let all = q.all == "0";
    let raw = traffic_rows(&state.pool, s.brand_id, &q, !all).await?;
    let mut out = String::from("Datum;Vrsta;Bon;Kupac;Kartica;Izdavatelj;Izvođač;Poslovnica;Račun;Iznos;Obračun;Status obračuna;Međufirmino\n");
    for r in raw {
        out.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{};{};{};{}\n",
            r.at.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M"),
            tx_kind_hr(&r.kind),
            r.voucher,
            csv_field(&r.holder.unwrap_or_default()),
            r.card.unwrap_or_default(),
            csv_field(&r.issuer),
            csv_field(&r.redeemer),
            csv_field(&r.office.unwrap_or_default()),
            r.invoice.unwrap_or_default(),
            eur(-r.amount),
            r.settlement.unwrap_or_default(),
            r.settlement_status.map(|st| settlement_status_hr(&st)).unwrap_or(""),
            if r.issuer_id != r.redeemer_id { "DA" } else { "" }
        ));
    }
    Ok(csv_response(&format!("bonovi_promet_{}.csv", if q.month.trim().is_empty() { "sve".to_string() } else { q.month.trim().to_string() }), out))
}

// ---------- dashboard alerts ----------

pub async fn alerts(pool: &PgPool, brand_id: i64) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    let today = today_zg();
    let prev_start = {
        let first = today.with_day(1).unwrap_or(today);
        (first - chrono::Duration::days(1)).with_day(1).unwrap_or(first)
    };
    if today.day() > 5 {
        if let Ok((n,)) = sqlx::query_as::<_, (i64,)>(
            "SELECT COUNT(*) FROM voucher_settlements st JOIN companies c ON c.id = st.issuer_company_id
             WHERE c.brand_id = $1 AND st.status = 'draft' AND st.period_month <= $2",
        )
        .bind(brand_id)
        .bind(prev_start)
        .fetch_one(pool)
        .await
        {
            if n > 0 {
                out.push(("warn", format!("{n} obračun(a) poklon bonova nije zaključen (rok: 5. u mjesecu) — Bonovi → Namire.")));
            }
        }
    }
    if let Ok((n,)) = sqlx::query_as::<_, (i64,)>(
        "SELECT COUNT(*) FROM voucher_settlements st JOIN companies c ON c.id = st.issuer_company_id
         WHERE c.brand_id = $1 AND st.status = 'locked' AND st.paid_amount IS NULL
           AND (st.period_month + interval '1 month' + interval '14 days')::date < $2",
    )
    .bind(brand_id)
    .bind(today)
    .fetch_one(pool)
    .await
    {
        if n > 0 {
            out.push(("err", format!("{n} obračun(a) poklon bonova nije plaćen(o) u roku (15. u mjesecu).")));
        }
    }
    if let Ok((n,)) = sqlx::query_as::<_, (i64,)>(
        "SELECT COUNT(*) FROM voucher_settlements st JOIN companies c ON c.id = st.issuer_company_id
         WHERE c.brand_id = $1 AND st.status = 'locked' AND st.paid_amount IS NOT NULL",
    )
    .bind(brand_id)
    .fetch_one(pool)
    .await
    {
        if n > 0 {
            out.push(("err", format!("{n} obračun(a) poklon bonova: uplata ne odgovara obračunu u cent — provjerite.")));
        }
    }
    out
}

// ---------- daily sweeper ----------

/// Expiry transitions and draft settlements, once an hour (statements are
/// idempotent, so the hourly cadence is only about latency after midnight).
pub async fn daily_sweeper(pool: PgPool) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if let Err(e) = sweep_once(&pool).await {
            tracing::error!(error = %e, "voucher sweeper failed");
        }
    }
}

pub async fn sweep_once(pool: &PgPool) -> AppResult<()> {
    let today = today_zg();
    sqlx::query("UPDATE vouchers SET status = 'expired' WHERE status = 'active' AND valid_until < $1")
        .bind(today)
        .execute(pool)
        .await?;
    // Past the reactivation window: the balance becomes the issuer's income.
    let lapsed: Vec<(i64, i64, Decimal)> = sqlx::query_as(
        "SELECT id, issuer_company_id, balance FROM vouchers
         WHERE status = 'expired' AND reactivation_until < $1 LIMIT 500",
    )
    .bind(today)
    .fetch_all(pool)
    .await?;
    for (id, issuer, balance) in lapsed {
        let mut tx = pool.begin().await?;
        let done = sqlx::query("UPDATE vouchers SET status = 'lapsed', balance = 0 WHERE id = $1 AND status = 'expired'")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if done.rows_affected() == 1 {
            sqlx::query(
                "INSERT INTO voucher_transactions (voucher_id, kind, amount, balance_after, company_id, note)
                 VALUES ($1, 'expire', $2, 0, $3, 'istek reaktivacijskog roka')",
            )
            .bind(id)
            .bind(-balance)
            .bind(issuer)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
    }
    // Draft settlements for the previous month, for every brand with vouchers.
    let first = today.with_day(1).unwrap_or(today);
    let prev = (first - chrono::Duration::days(1)).with_day(1).unwrap_or(first);
    let brands: Vec<(i64,)> = sqlx::query_as("SELECT DISTINCT brand_id FROM vouchers").fetch_all(pool).await?;
    for (b,) in brands {
        ensure_drafts(pool, b, prev).await?;
    }
    Ok(())
}

/// Owner button "Osvježi" — runs the daily sweep now (expiry + drafts).
pub async fn sweep_now(State(state): State<AppState>, s: Session) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    sweep_once(&state.pool).await?;
    Ok((super::toast("Istek i nacrti obračuna osvježeni."), Redirect::to("/bonovi")).into_response())
}

// ---------- admin: brand programme settings ----------

#[derive(Template)]
#[template(path = "partials/admin_vouchers.html")]
struct AdminCard {
    prefix: String,
    /// 0 = not set.
    online_issuer: i64,
    commission_pct: String,
    validity_months: i32,
    reactivation_months: i32,
    reactivated_months: i32,
    terms: String,
    companies: Vec<(i64, String)>,
    agreements: Vec<(i64, String, String, String, String, String)>, // id, issuer, redeemer, pct, from, to
    cards_total: i64,
    cards_registered: i64,
    cards_with_vouchers: i64,
}

pub async fn admin_card(state: &AppState, brand_id: i64) -> AppResult<String> {
    let cfg = brand_cfg(&state.pool, brand_id).await?;
    let companies: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM companies WHERE brand_id = $1 ORDER BY id")
        .bind(brand_id)
        .fetch_all(&state.pool)
        .await?;
    let agreements: Vec<(i64, String, String, Decimal, NaiveDate, Option<NaiveDate>)> = sqlx::query_as(
        "SELECT a.id, ci.name, cr.name, a.commission_pct, a.valid_from, a.valid_to
         FROM voucher_agreements a JOIN companies ci ON ci.id = a.issuer_company_id JOIN companies cr ON cr.id = a.redeemer_company_id
         WHERE ci.brand_id = $1 ORDER BY ci.id, cr.id, a.valid_from",
    )
    .bind(brand_id)
    .fetch_all(&state.pool)
    .await?;
    let (cards_total, cards_registered, cards_with_vouchers): (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*),
                COUNT(*) FILTER (WHERE EXISTS (SELECT 1 FROM customers c WHERE c.brand_id = lc.brand_id AND upper(trim(c.loyalty_card_uid)) = lc.uid)),
                COUNT(*) FILTER (WHERE EXISTS (SELECT 1 FROM vouchers v WHERE v.card_uid = lc.uid AND v.status = 'active'))
         FROM loyalty_cards lc WHERE lc.brand_id = $1",
    )
    .bind(brand_id)
    .fetch_one(&state.pool)
    .await?;
    let card = AdminCard {
        cards_total,
        cards_registered,
        cards_with_vouchers,
        prefix: cfg.prefix,
        online_issuer: cfg.online_issuer.unwrap_or(0),
        commission_pct: format!("{}", cfg.commission_pct.normalize()).replace('.', ","),
        validity_months: cfg.validity_months,
        reactivation_months: cfg.reactivation_months,
        reactivated_months: cfg.reactivated_months,
        terms: cfg.terms,
        companies,
        agreements: agreements
            .into_iter()
            .map(|(id, i, r, p, f, t)| (id, i, r, p.normalize().to_string(), fmt_date(f), t.map(fmt_date).unwrap_or_default()))
            .collect(),
    };
    card.render().map_err(|e| AppError::Bad(e.to_string()))
}

#[derive(Deserialize)]
pub struct SettingsForm {
    #[serde(default)]
    pub prefix: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub online_issuer_company_id: Option<i64>,
    #[serde(default)]
    pub commission_pct: String,
    #[serde(default)]
    pub validity_months: String,
    #[serde(default)]
    pub reactivation_months: String,
    #[serde(default)]
    pub reactivated_months: String,
    #[serde(default)]
    pub terms: String,
}

pub async fn save_settings(State(state): State<AppState>, s: Session, Form(f): Form<SettingsForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    let prefix = normalize_code(&f.prefix);
    if prefix.len() > 4 {
        return Err(AppError::Bad("Prefiks koda: najviše 4 znaka.".into()));
    }
    let pct = parse_amount(&f.commission_pct).filter(|p| *p >= Decimal::ZERO && *p <= Decimal::from(50))
        .ok_or(AppError::Bad("Provizija mora biti između 0 i 50 %.".into()))?;
    let months = |v: &str, lo: i32| -> AppResult<i32> {
        v.trim().parse::<i32>().ok().filter(|m| *m >= lo && *m <= 120).ok_or(AppError::Bad("Rokovi su u mjesecima (0–120).".into()))
    };
    let vm = months(&f.validity_months, 1)?;
    let rm = months(&f.reactivation_months, 0)?;
    let xm = months(&f.reactivated_months, 1)?;
    if let Some(cid) = f.online_issuer_company_id {
        let ok: Option<(i64,)> = sqlx::query_as("SELECT id FROM companies WHERE id = $1 AND brand_id = $2")
            .bind(cid)
            .bind(s.brand_id)
            .fetch_optional(&state.pool)
            .await?;
        if ok.is_none() {
            return Err(AppError::Bad("Online izdavatelj mora biti tvrtka ovog branda.".into()));
        }
    }
    sqlx::query(
        "UPDATE brands SET voucher_prefix = $2, voucher_online_issuer_company_id = $3, voucher_commission_pct = $4,
                voucher_validity_months = $5, voucher_reactivation_months = $6, voucher_reactivated_months = $7,
                voucher_terms = $8 WHERE id = $1",
    )
    .bind(s.brand_id)
    .bind(&prefix)
    .bind(f.online_issuer_company_id)
    .bind(pct)
    .bind(vm)
    .bind(rm)
    .bind(xm)
    .bind(f.terms.trim())
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to("/admin#vouchers").into_response())
}

#[derive(Deserialize)]
pub struct AgreementForm {
    pub issuer_company_id: i64,
    pub redeemer_company_id: i64,
    #[serde(default)]
    pub commission_pct: String,
    #[serde(default)]
    pub valid_from: String,
    #[serde(default)]
    pub valid_to: String,
    #[serde(default)]
    pub contract_ref: String,
    #[serde(default, deserialize_with = "super::empty_as_none")]
    pub delete_id: Option<i64>,
}

pub async fn save_agreement(State(state): State<AppState>, s: Session, Form(f): Form<AgreementForm>) -> AppResult<Response> {
    s.require(s.role.can_admin_company())?;
    if let Some(id) = f.delete_id {
        sqlx::query(
            "DELETE FROM voucher_agreements a USING companies c
             WHERE a.id = $1 AND c.id = a.issuer_company_id AND c.brand_id = $2",
        )
        .bind(id)
        .bind(s.brand_id)
        .execute(&state.pool)
        .await?;
        return Ok(Redirect::to("/admin#vouchers").into_response());
    }
    if f.issuer_company_id == f.redeemer_company_id {
        return Err(AppError::Bad("Izdavatelj i izvođač moraju biti različite tvrtke.".into()));
    }
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM companies WHERE brand_id = $1 AND id IN ($2, $3)")
        .bind(s.brand_id)
        .bind(f.issuer_company_id)
        .bind(f.redeemer_company_id)
        .fetch_one(&state.pool)
        .await?;
    if n != 2 {
        return Err(AppError::Bad("Obje tvrtke moraju pripadati ovom brandu.".into()));
    }
    let pct = parse_amount(&f.commission_pct).filter(|p| *p >= Decimal::ZERO && *p <= Decimal::from(50))
        .ok_or(AppError::Bad("Provizija mora biti između 0 i 50 %.".into()))?;
    let from: NaiveDate = f.valid_from.trim().parse().map_err(|_| AppError::Bad("Neispravan datum početka.".into()))?;
    let to: Option<NaiveDate> = match f.valid_to.trim() {
        "" => None,
        v => Some(v.parse().map_err(|_| AppError::Bad("Neispravan datum kraja.".into()))?),
    };
    sqlx::query(
        "INSERT INTO voucher_agreements (issuer_company_id, redeemer_company_id, commission_pct, contract_ref, valid_from, valid_to)
         VALUES ($1,$2,$3,$4,$5,$6)
         ON CONFLICT (issuer_company_id, redeemer_company_id, valid_from)
         DO UPDATE SET commission_pct = EXCLUDED.commission_pct, contract_ref = EXCLUDED.contract_ref, valid_to = EXCLUDED.valid_to",
    )
    .bind(f.issuer_company_id)
    .bind(f.redeemer_company_id)
    .bind(pct)
    .bind(f.contract_ref.trim())
    .bind(from)
    .bind(to)
    .execute(&state.pool)
    .await?;
    Ok(Redirect::to("/admin#vouchers").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_roundtrip() {
        let c = generate_code("SM");
        assert_eq!(c.len(), 2 + BODY_LEN + 1);
        assert!(code_checks(&c));
        let printed = format_code(&c);
        assert_eq!(printed.matches('-').count(), 3);
        assert_eq!(normalize_code(&printed), c);
        assert_eq!(normalize_code(&printed.to_lowercase()), c);
        assert!(mask_code(&c).contains("····"));
    }

    #[test]
    fn normalization_folds_lookalikes() {
        assert_eq!(normalize_code(" sm-o1il-a7k3-m "), "SM0111A7K3M");
    }

    #[test]
    fn checksum_catches_a_typo() {
        let c = generate_code("SM");
        let mut bytes = c.into_bytes();
        let i = bytes.len() - 3;
        bytes[i] = if bytes[i] == b'A' { b'B' } else { b'A' };
        assert!(!code_checks(std::str::from_utf8(&bytes).unwrap()));
    }

    #[test]
    fn settlement_math() {
        let lines: Vec<SettlementLineRow> = vec![
            (1, Utc::now(), "redeem".to_string(), Decimal::from(-240), None, None, String::new(), None, None),
            (2, Utc::now(), "redeem".to_string(), Decimal::from(-95), None, None, String::new(), None, None),
            (3, Utc::now(), "redeem_reversal".to_string(), Decimal::from(95), None, None, String::new(), None, None),
        ];
        let t = totals(&lines, Decimal::from(3), true);
        assert_eq!(t.redeemed, Decimal::from(335));
        assert_eq!(t.reversed, Decimal::from(95));
        assert_eq!(t.net, Decimal::from(240));
        assert_eq!(t.commission_net, Decimal::new(720, 2));
        assert_eq!(t.commission_vat, Decimal::new(180, 2));
        assert_eq!(t.payable, Decimal::new(23100, 2));
        let t2 = totals(&lines, Decimal::from(3), false);
        assert_eq!(t2.commission_vat, Decimal::ZERO);
        assert_eq!(t2.payable, Decimal::new(23280, 2));
    }

    #[test]
    fn default_prefix_from_brand_name() {
        assert_eq!(default_prefix("Studio Marcela"), "SM");
        assert_eq!(default_prefix("Nimbus Development, vl. Marko Pezo"), "NDV");
        assert_eq!(default_prefix("123"), "PB");
    }
}
