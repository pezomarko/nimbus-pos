//! Legacy wshp-web (`silky`) → `nimbus_pos`: one-shot migration and the
//! incremental sync used during the office-by-office cutover.
//!
//! Usage:
//!   migrate_legacy --legacy postgres://…/silky [--target postgres://…/nimbus_pos] [--hrk-rate 7.5345]
//!       Full migration into an EMPTY, freshly-migrated target (refuses if any
//!       invoice exists). One transaction: all or nothing.
//!
//!   migrate_legacy --incremental --legacy … [--target …] [--office PRE]… [--stock] [--dry-run]
//!       Against a LIVE Nimbus database. Never deletes, never overwrites a
//!       value Nimbus already has (fill-blanks policy):
//!         * links legacy rows to existing Nimbus rows (companies by OIB, offices
//!           by premises code, customers by card / e-mail / phone / name+entry
//!           date, products by barcode / name, invoices by company+year+number)
//!           and remembers the links in `legacy_map`, so every run is idempotent;
//!         * upserts customers (+ `user_uuid`, the key the website/Booking use)
//!           and loyalty discounts (a discount used at a legacy till becomes
//!           used here — never the other way round);
//!         * appends legacy invoices issued since the last run (cursor =
//!           legacy invoice id; `--office` narrows to those offices);
//!         * `--stock --office X`: copies that office's legacy stock into
//!           Nimbus (adjustment movements) — run once, at the office's go-live,
//!           before its first Nimbus sale;
//!         * `--dry-run`: does everything inside a transaction and rolls back.
//!
//! Mapping decisions (mirroring the legacy semantics discovered in the code):
//!  * customer rows split: staff roles with a password become `users`
//!    (plaintext legacy passwords are Argon2-hashed, so logins keep working);
//!    ALL rows become `customers` (staff may also appear as buyers).
//!  * registers are derived from the device suffix of fiscal invoice numbers
//!    ("652/PRE/4" -> device 4); dash-format documents ("21-2022-1") go to a
//!    per-office "Arhiva" register (device 99) to avoid number collisions.
//!  * pre-2023 invoices are HRK: amounts are converted to EUR at --hrk-rate
//!    so reports stay in one currency. ZKI/JIR are copied verbatim.
//!  * legacy per-office prices become office overrides only where they differ
//!    from the base product price (full mode only — the incremental sync never
//!    touches the curated catalog or prices).
//!  * NARUDZBA invoices become orders; PONUDA/OTPREMNICA are skipped (modules
//!    dropped in the rewrite).

use argon2::password_hash::{rand_core::OsRng, PasswordHasher, SaltString};
use argon2::Argon2;
use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Europe::Zagreb;
use rand::Rng;
use rust_decimal::prelude::*;
use rust_decimal::Decimal;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::{BTreeMap, HashMap, HashSet};

const HRK_CUTOFF: &str = "2023-01-01T00:00:00";

type Tx<'a> = Transaction<'a, Postgres>;
type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn round2(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn to_utc(naive: NaiveDateTime) -> DateTime<Utc> {
    match Zagreb.from_local_datetime(&naive) {
        chrono::LocalResult::Single(t) | chrono::LocalResult::Ambiguous(t, _) => t.with_timezone(&Utc),
        chrono::LocalResult::None => Utc.from_utc_datetime(&naive),
    }
}

fn hash_password(plain: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default().hash_password(plain.as_bytes(), &salt).unwrap().to_string()
}

fn random_secret() -> String {
    let bytes: [u8; 24] = rand::thread_rng().gen();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn ne(v: &Option<String>) -> Option<String> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn norm_oib(v: &Option<String>) -> Option<String> {
    v.as_deref()
        .map(str::trim)
        .filter(|o| o.len() == 11 && o.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_string)
}

fn full_name(name: &Option<String>, lastname: &Option<String>, lid: i64) -> String {
    match (name, lastname) {
        (Some(n), Some(l)) if !l.trim().is_empty() => format!("{} {}", n.trim(), l.trim()),
        (Some(n), _) if !n.trim().is_empty() => n.trim().to_string(),
        _ => format!("Kupac {lid}"),
    }
}

// ------------------------------------------------------------------ args

struct Args {
    legacy: String,
    target: String,
    hrk_rate: Decimal,
    incremental: bool,
    dry_run: bool,
    offices: Vec<String>,
    stock: bool,
}

fn parse_args() -> Args {
    let mut legacy = std::env::var("LEGACY_DATABASE_URL").ok();
    let mut target = std::env::var("DATABASE_URL").ok();
    let mut hrk_rate = Decimal::from_str("7.5345").unwrap();
    let (mut incremental, mut dry_run, mut stock) = (false, false, false);
    let mut offices = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--legacy" => legacy = it.next(),
            "--target" => target = it.next(),
            "--hrk-rate" => {
                hrk_rate = it.next().and_then(|v| Decimal::from_str(&v).ok()).expect("--hrk-rate value")
            }
            "--incremental" => incremental = true,
            "--dry-run" => dry_run = true,
            "--stock" => stock = true,
            "--office" => offices.push(it.next().expect("--office <premises code | legacy id>")),
            "-h" | "--help" => {
                eprintln!("{}", HELP);
                std::process::exit(0);
            }
            other => panic!("unknown argument: {other}"),
        }
    }
    if stock && offices.is_empty() {
        eprintln!("--stock needs --office <code> (stock is copied per office, at that office's go-live)");
        std::process::exit(2);
    }
    if stock && !incremental {
        eprintln!("--stock only makes sense with --incremental");
        std::process::exit(2);
    }
    Args {
        legacy: legacy.expect("--legacy <postgres-url> (or LEGACY_DATABASE_URL) is required"),
        target: target.expect("--target <postgres-url> or DATABASE_URL required"),
        hrk_rate,
        incremental,
        dry_run,
        offices,
        stock,
    }
}

const HELP: &str = "migrate_legacy --legacy URL [--target URL] [--hrk-rate R]
migrate_legacy --incremental --legacy URL [--target URL] [--office CODE]... [--stock] [--dry-run]";

// ------------------------------------------------------------------ maps & stats

/// Legacy id → Nimbus id links, held in memory during a run and persisted in
/// `legacy_map` so the next incremental run starts from them.
#[derive(Default)]
struct Maps {
    company: HashMap<i64, i64>,
    brand: HashMap<i64, i64>,              // legacy company -> nimbus brand
    office: HashMap<i64, i64>,
    office_company: HashMap<i64, i64>,     // legacy office -> legacy company
    company_offices: BTreeMap<i64, Vec<i64>>, // legacy company -> legacy offices (sorted)
    register: HashMap<(i64, i32), i64>,    // (legacy office, device) -> register
    archive: HashMap<i64, i64>,            // legacy office -> archive register (device 99)
    user: HashMap<i64, i64>,               // legacy customer id -> nimbus user
    customer: HashMap<i64, i64>,
    product: HashMap<(i64, i64), i64>,     // (legacy product, nimbus brand) -> nimbus product
    product_by_name: HashMap<(i64, String), i64>, // (nimbus brand, lower name)
    service_products: HashSet<i64>,        // nimbus product ids that are services
    invoice: HashMap<i64, i64>,
    discount: HashMap<i64, i64>,
    counters: HashMap<(i64, i32), i32>,    // (register, year) -> max number seen
    fallback_user: i64,
    default_brand: i64,
}

async fn link(tx: &mut Tx<'_>, kind: &str, legacy_id: i64, scope: i64, nimbus_id: i64) -> Res<()> {
    sqlx::query(
        "INSERT INTO legacy_map (kind, legacy_id, scope, nimbus_id) VALUES ($1,$2,$3,$4)
         ON CONFLICT (kind, legacy_id, scope) DO UPDATE SET nimbus_id = EXCLUDED.nimbus_id",
    )
    .bind(kind)
    .bind(legacy_id)
    .bind(scope)
    .bind(nimbus_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn load_links(tx: &mut Tx<'_>, kind: &str) -> Res<HashMap<(i64, i64), i64>> {
    let rows: Vec<(i64, i64, i64)> =
        sqlx::query_as("SELECT legacy_id, scope, nimbus_id FROM legacy_map WHERE kind = $1")
            .bind(kind)
            .fetch_all(&mut **tx)
            .await?;
    Ok(rows.into_iter().map(|(l, s, n)| ((l, s), n)).collect())
}

#[derive(Default)]
struct Stats {
    companies: u32,
    offices: u32,
    users_linked: u32,
    users_created: u32,
    customers_linked: u32,
    customers_updated: u32,
    customers_created: u32,
    products_linked: u32,
    discounts_linked: u32,
    discounts_created: u32,
    discounts_used: u32,
    invoices_scanned: u32,
    invoices_linked: u32,
    invoices_created: u32,
    invoices_collision: u32,
    invoices_skipped: u32,
    items_created: u32,
    stock_rows: u32,
    stock_changed: u32,
    stock_unmatched: u32,
    unmatched_products: HashSet<String>,
    created_customers: Vec<String>,
    created_discounts: Vec<String>,
    warnings: Vec<String>,
    invoice_cursor: i64,
}

impl Stats {
    fn warn(&mut self, msg: String) {
        if self.warnings.len() < 200 {
            self.warnings.push(msg);
        }
    }
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "companies": self.companies, "offices": self.offices,
            "users_linked": self.users_linked, "users_created": self.users_created,
            "customers_linked": self.customers_linked, "customers_updated": self.customers_updated,
            "customers_created": self.customers_created,
            "products_linked": self.products_linked, "products_unmatched": self.unmatched_products.len(),
            "discounts_linked": self.discounts_linked, "discounts_created": self.discounts_created,
            "discounts_used": self.discounts_used,
            "invoices_scanned": self.invoices_scanned, "invoices_linked": self.invoices_linked,
            "invoices_created": self.invoices_created, "invoices_collision": self.invoices_collision,
            "invoices_skipped": self.invoices_skipped, "items_created": self.items_created,
            "stock_rows": self.stock_rows, "stock_changed": self.stock_changed,
            "stock_unmatched": self.stock_unmatched,
            "warnings": self.warnings.len(),
        })
    }
    fn print(&self) {
        println!("\n== sync summary ==");
        for (k, v) in [
            ("companies linked", self.companies),
            ("offices linked", self.offices),
            ("users linked / created", 0),
            ("customers linked / updated / created", 0),
            ("products linked", self.products_linked),
            ("discounts linked / created / marked used", 0),
            ("invoices scanned", self.invoices_scanned),
            ("invoices linked / created", 0),
            ("invoices collision / skipped", 0),
            ("invoice items created", self.items_created),
            ("stock rows / changed / unmatched", 0),
        ] {
            let text = match k {
                "users linked / created" => format!("{} / {}", self.users_linked, self.users_created),
                "customers linked / updated / created" => {
                    format!("{} / {} / {}", self.customers_linked, self.customers_updated, self.customers_created)
                }
                "discounts linked / created / marked used" => {
                    format!("{} / {} / {}", self.discounts_linked, self.discounts_created, self.discounts_used)
                }
                "invoices linked / created" => format!("{} / {}", self.invoices_linked, self.invoices_created),
                "invoices collision / skipped" => format!("{} / {}", self.invoices_collision, self.invoices_skipped),
                "stock rows / changed / unmatched" => {
                    format!("{} / {} / {}", self.stock_rows, self.stock_changed, self.stock_unmatched)
                }
                _ => v.to_string(),
            };
            println!("  {k:<42} {text}");
        }
        if !self.unmatched_products.is_empty() {
            let mut names: Vec<&String> = self.unmatched_products.iter().collect();
            names.sort();
            println!("\n  legacy products with no Nimbus match ({}) — add them to the catalog first:", names.len());
            for n in names.iter().take(60) {
                println!("    - {n}");
            }
            if names.len() > 60 {
                println!("    … and {} more", names.len() - 60);
            }
        }
        for (label, list) in [("customers created", &self.created_customers), ("discounts created", &self.created_discounts)] {
            if !list.is_empty() {
                println!("\n  {label} ({}):", list.len());
                for l in list.iter().take(40) {
                    println!("    + {l}");
                }
                if list.len() > 40 {
                    println!("    … and {} more", list.len() - 40);
                }
            }
        }
        if !self.warnings.is_empty() {
            println!("\n  warnings ({}):", self.warnings.len());
            for w in &self.warnings {
                println!("    ! {w}");
            }
        }
    }
}

// ------------------------------------------------------------------ main

#[tokio::main]
async fn main() -> Res<()> {
    dotenvy::dotenv().ok();
    let args = parse_args();

    let legacy = PgPoolOptions::new().max_connections(4).connect(&args.legacy).await?;
    let target = PgPoolOptions::new().max_connections(4).connect(&args.target).await?;
    sqlx::migrate!("./migrations").run(&target).await?;

    if args.incremental {
        incremental(&args, &legacy, &target).await
    } else {
        full(&args, &legacy, &target).await
    }
}

// ------------------------------------------------------------------ shared: registers

async fn register_for(tx: &mut Tx<'_>, maps: &mut Maps, loff: i64, dev: i32) -> Res<i64> {
    if let Some(&r) = maps.register.get(&(loff, dev)) {
        return Ok(r);
    }
    let noff = maps.office[&loff];
    let (rid,): (i64,) = sqlx::query_as(
        "INSERT INTO registers (office_id, name, device_code) VALUES ($1,$2,$3)
         ON CONFLICT (office_id, device_code) DO UPDATE SET device_code = EXCLUDED.device_code RETURNING id",
    )
    .bind(noff)
    .bind(format!("Blagajna {dev}"))
    .bind(dev)
    .fetch_one(&mut **tx)
    .await?;
    maps.register.insert((loff, dev), rid);
    Ok(rid)
}

async fn archive_register_for(tx: &mut Tx<'_>, maps: &mut Maps, loff: i64) -> Res<i64> {
    if let Some(&r) = maps.archive.get(&loff) {
        return Ok(r);
    }
    let noff = maps.office[&loff];
    let (rid,): (i64,) = sqlx::query_as(
        "INSERT INTO registers (office_id, name, device_code, active) VALUES ($1,'Arhiva (dokumenti)',99,false)
         ON CONFLICT (office_id, device_code) DO UPDATE SET device_code = EXCLUDED.device_code RETURNING id",
    )
    .bind(noff)
    .fetch_one(&mut **tx)
    .await?;
    maps.archive.insert(loff, rid);
    Ok(rid)
}

// ------------------------------------------------------------------ shared: invoices

#[derive(sqlx::FromRow)]
struct LegacyInvoice {
    id: i64,
    invoicenumber: Option<String>,
    createdat: Option<NaiveDateTime>,
    paymenttype: Option<String>,
    invoicetotal: Option<Decimal>,
    zki: Option<String>,
    jir: Option<String>,
    company_id: Option<i64>,
    office_id: Option<i64>,
    madeby_id: Option<i64>,
    customer_id: Option<i64>,
    loyaltycustomer_id: Option<i64>,
}

const INV_SQL: &str = "SELECT id, invoicenumber, createdat, paymenttype, invoicetotal, zki, jir,
                              company_id, office_id, madeby_id, customer_id, loyaltycustomer_id
                       FROM invoice WHERE invoicetype = 0";

/// "652/PRE/4" -> (652, 4)
fn parse_slash(s: &str) -> Option<(i32, i32)> {
    let mut parts = s.split('/');
    let num = parts.next()?.trim().parse().ok()?;
    let _premises = parts.next()?;
    let dev = parts.next()?.trim().parse().ok()?;
    Some((num, dev))
}

fn map_payment(s: Option<&str>) -> &'static str {
    match s.unwrap_or("") {
        "Gotovina" => "cash",
        "Kartice" => "card",
        "Transakcijski račun" => "transfer",
        "Ček" => "cheque",
        _ => "other", // Kompenzacija, Pouzećem, Otkupnina, …
    }
}

/// Where a legacy invoice lives: its office, or (company-level documents) the
/// company's first office.
fn legacy_office_of(maps: &Maps, inv: &LegacyInvoice) -> Option<i64> {
    inv.office_id
        .filter(|o| maps.office.contains_key(o))
        .or_else(|| inv.company_id.and_then(|c| maps.company_offices.get(&c)).and_then(|v| v.first().copied()))
}

enum Outcome {
    Created(u32), // items written
    Linked,
    Collision,
    Skipped,
}

/// Insert one legacy invoice (+ items) unless it is already known: by the
/// `legacy_map`, or — for rows the full migration created before the map
/// existed — by (company, year, display number), which is then linked.
async fn import_invoice(
    tx: &mut Tx<'_>,
    legacy: &PgPool,
    maps: &mut Maps,
    existing: &HashMap<(i64, i32, String), i64>,
    inv: &LegacyInvoice,
    hrk_rate: Decimal,
    hrk_cutoff: NaiveDateTime,
) -> Res<Outcome> {
    if maps.invoice.contains_key(&inv.id) {
        return Ok(Outcome::Skipped);
    }
    let Some(loff) = legacy_office_of(maps, inv) else { return Ok(Outcome::Skipped) };
    let noff = maps.office[&loff];
    let lcomp = maps.office_company[&loff];
    let ncomp = maps.company[&lcomp];

    let created = inv.createdat.unwrap_or_else(|| Utc::now().naive_utc());
    let issued_at = to_utc(created);
    let year = created.format("%Y").to_string().parse::<i32>().unwrap_or(2020);
    let is_hrk = created < hrk_cutoff;
    let rate = if is_hrk { hrk_rate } else { Decimal::ONE };
    let raw = inv.invoicenumber.clone().unwrap_or_default();

    if let Some(&nid) = existing.get(&(ncomp, year, raw.clone())) {
        maps.invoice.insert(inv.id, nid);
        link(tx, "invoice", inv.id, 0, nid).await?;
        return Ok(Outcome::Linked);
    }

    let (number, register_id) = if let Some((num, dev)) = parse_slash(&raw) {
        (num, register_for(tx, maps, loff, dev).await?)
    } else {
        // Dash-format company documents: the sequence number was per
        // company-year and collides across offices; key by legacy id
        // (display_number keeps the human-visible number).
        (inv.id as i32, archive_register_for(tx, maps, loff).await?)
    };

    let total = round2(inv.invoicetotal.unwrap_or_default() / rate);
    let payment = map_payment(inv.paymenttype.as_deref());
    let user_id = inv.madeby_id.and_then(|m| maps.user.get(&m)).copied().unwrap_or(maps.fallback_user);
    let customer_id = inv
        .loyaltycustomer_id
        .or(inv.customer_id)
        .and_then(|c| maps.customer.get(&c))
        .copied();

    let inserted: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO invoices (company_id, office_id, register_id, user_id, customer_id,
                               number, year, display_number, payment_method, total, discount_total,
                               issued_at, zki, jir, fiscalized_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9::payment_method,$10,0,$11,$12,$13,
                 CASE WHEN $13::text IS NOT NULL THEN $11 END)
         ON CONFLICT (register_id, year, number) DO NOTHING RETURNING id",
    )
    .bind(ncomp)
    .bind(noff)
    .bind(register_id)
    .bind(user_id)
    .bind(customer_id)
    .bind(number)
    .bind(year)
    .bind(&raw)
    .bind(payment)
    .bind(total)
    .bind(issued_at)
    .bind(inv.zki.as_deref().filter(|z| !z.is_empty()))
    .bind(inv.jir.as_deref().filter(|j| !j.is_empty()))
    .fetch_optional(&mut **tx)
    .await?;
    let Some((nid,)) = inserted else { return Ok(Outcome::Collision) };
    maps.invoice.insert(inv.id, nid);
    link(tx, "invoice", inv.id, 0, nid).await?;
    let c = maps.counters.entry((register_id, year)).or_insert(0);
    *c = (*c).max(number);

    // Items — product link by name within the brand (invoices are snapshots anyway).
    let items: Vec<(Option<String>, Option<Decimal>, Option<Decimal>, Option<Decimal>)> = sqlx::query_as(
        "SELECT product, quantity, listprice, discount FROM invoiceitem WHERE invoice_id = $1 ORDER BY id",
    )
    .bind(inv.id)
    .fetch_all(legacy)
    .await?;
    let nbrand = maps.brand[&lcomp];
    let mut items_sum = Decimal::ZERO;
    let mut n_items = 0u32;
    for (name, qty, listprice, discount) in items {
        let name = name.unwrap_or_else(|| "Stavka".into());
        let qty = qty.unwrap_or(Decimal::ONE);
        let unit = round2(listprice.unwrap_or_default() / rate);
        let disc = discount.unwrap_or_default(); // fraction 0..1
        let line_total = round2(unit * (Decimal::ONE - disc) * qty);
        let product_id = maps.product_by_name.get(&(nbrand, name.to_lowercase())).copied();
        sqlx::query(
            "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total)
             VALUES ($1,$2,$3,$4,$5,$6,25.00,$7)",
        )
        .bind(nid)
        .bind(product_id)
        .bind(&name)
        .bind(qty)
        .bind(unit)
        .bind(round2(disc * Decimal::from(100)))
        .bind(line_total)
        .execute(&mut **tx)
        .await?;
        items_sum += line_total;
        n_items += 1;
    }
    // discount_total = items sum − charged total (invoice-level discount).
    sqlx::query("UPDATE invoices SET discount_total = GREATEST(0, $2 - total) WHERE id = $1")
        .bind(nid)
        .bind(items_sum)
        .execute(&mut **tx)
        .await?;
    Ok(Outcome::Created(n_items))
}

async fn seed_counters(tx: &mut Tx<'_>, maps: &Maps) -> Res<()> {
    for ((reg, year), maxn) in &maps.counters {
        sqlx::query(
            "INSERT INTO invoice_counters (register_id, year, last_number) VALUES ($1,$2,$3)
             ON CONFLICT (register_id, year) DO UPDATE SET last_number = GREATEST(invoice_counters.last_number, $3)",
        )
        .bind(reg)
        .bind(year)
        .bind(maxn)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn record_run(tx: &mut Tx<'_>, mode: &str, args: &Args, stats: &Stats) -> Res<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    sqlx::query(
        "INSERT INTO legacy_sync_runs (mode, args, dry_run, ok, stats, invoice_cursor, finished_at)
         VALUES ($1, $2, $3, true, $4, $5, now())",
    )
    .bind(mode)
    .bind(argv.join(" "))
    .bind(args.dry_run)
    .bind(stats.json())
    .bind(stats.invoice_cursor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

// ------------------------------------------------------------------ full migration

async fn full(args: &Args, legacy: &PgPool, target: &PgPool) -> Res<()> {
    let (existing,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM invoices").fetch_one(target).await?;
    if existing > 0 {
        eprintln!("REFUSING: target already has {existing} invoices. Use a fresh database, or --incremental.");
        std::process::exit(1);
    }

    let mut tx = target.begin().await?;
    let mut maps = Maps::default();
    let mut stats = Stats::default();

    // Drop the bootstrap starter set — real companies are coming.
    sqlx::query("DELETE FROM registers WHERE office_id IN (SELECT id FROM offices WHERE company_id IN (SELECT id FROM companies WHERE oib = '00000000000'))").execute(&mut *tx).await?;
    sqlx::query("UPDATE users SET office_id = NULL WHERE office_id IN (SELECT id FROM offices WHERE company_id IN (SELECT id FROM companies WHERE oib = '00000000000'))").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM offices WHERE company_id IN (SELECT id FROM companies WHERE oib = '00000000000')").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM companies WHERE oib = '00000000000'").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM brands WHERE id NOT IN (SELECT brand_id FROM companies)").execute(&mut *tx).await?;

    // ---- 1. Companies ----------------------------------------------------
    let rows: Vec<(i64, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<bool>)> =
        sqlx::query_as("SELECT id, name, oib, address, postoffice, iban, vat FROM company ORDER BY id")
            .fetch_all(legacy)
            .await?;
    for (lid, name, oib, address, city, iban, vat) in rows {
        let name = name.unwrap_or_else(|| format!("Tvrtka {lid}"));
        // One brand per company; merge related brands afterwards in the admin UI.
        let (bid,): (i64,) = sqlx::query_as("INSERT INTO brands (name) VALUES ($1) RETURNING id")
            .bind(&name)
            .fetch_one(&mut *tx)
            .await?;
        maps.brand.insert(lid, bid);
        let (nid,): (i64,) = sqlx::query_as(
            "INSERT INTO companies (brand_id, name, oib, address, city, iban, vat_liable, fiscal_env)
             VALUES ($7,$1,$2,$3,$4,$5,$6,'disabled') RETURNING id",
        )
        .bind(&name)
        .bind(oib.map(|o| o.trim().to_string()).unwrap_or_else(|| format!("{lid:011}")))
        .bind(address.unwrap_or_default())
        .bind(city.unwrap_or_default())
        .bind(iban)
        .bind(vat.unwrap_or(false))
        .bind(bid)
        .fetch_one(&mut *tx)
        .await?;
        maps.company.insert(lid, nid);
        link(&mut tx, "company", lid, 0, nid).await?;
    }
    println!("companies: {}", maps.company.len());
    maps.default_brand = maps.brand[maps.company.keys().min().unwrap()];

    // ---- 2. Offices -------------------------------------------------------
    let rows: Vec<(i64, Option<String>, Option<String>, i64, Option<String>, Option<String>, Option<bool>, Option<Decimal>)> =
        sqlx::query_as(
            "SELECT id, name, invoicesignature, company_id, address, postoffice, disabled, deposit
             FROM office ORDER BY id",
        )
        .fetch_all(legacy)
        .await?;
    let mut office_deposit: HashMap<i64, Decimal> = HashMap::new();
    for (lid, name, sig, comp, address, city, disabled, deposit) in rows {
        let Some(&ncomp) = maps.company.get(&comp) else { continue };
        let (nid,): (i64,) = sqlx::query_as(
            "INSERT INTO offices (company_id, name, premises_code, address, city, active)
             VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
        )
        .bind(ncomp)
        .bind(name.clone().unwrap_or_else(|| format!("Poslovnica {lid}")))
        .bind(sig.unwrap_or_else(|| format!("P{lid}")))
        .bind(address.unwrap_or_default())
        .bind(city.unwrap_or_default())
        .bind(!disabled.unwrap_or(false))
        .fetch_one(&mut *tx)
        .await?;
        maps.office.insert(lid, nid);
        maps.office_company.insert(lid, comp);
        maps.company_offices.entry(comp).or_default().push(lid);
        link(&mut tx, "office", lid, 0, nid).await?;
        if let Some(d) = deposit {
            if d > Decimal::ZERO {
                office_deposit.insert(lid, d);
            }
        }
    }
    for v in maps.company_offices.values_mut() {
        v.sort();
    }
    println!("offices: {}", maps.office.len());

    // ---- 3. Registers from invoice-number device suffixes -----------------
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT DISTINCT office_id, substring(invoicenumber FROM '/([0-9]+)$') AS dev
         FROM invoice
         WHERE invoicetype = 0 AND office_id IS NOT NULL
           AND invoicenumber ~ '/[0-9]+$'",
    )
    .fetch_all(legacy)
    .await?;
    for (loff, dev) in rows {
        let (true, Ok(dev)) = (maps.office.contains_key(&loff), dev.parse::<i32>()) else { continue };
        register_for(&mut tx, &mut maps, loff, dev).await?;
    }
    // Every office also gets an "Arhiva" register (device 99) for dash-format
    // company-level documents, and offices without any register get device 1.
    let loffs: Vec<i64> = maps.office.keys().copied().collect();
    for loff in loffs {
        archive_register_for(&mut tx, &mut maps, loff).await?;
        if !maps.register.keys().any(|(o, _)| *o == loff) {
            register_for(&mut tx, &mut maps, loff, 1).await?;
        }
    }
    println!("registers: {} (+ {} archive)", maps.register.len(), maps.archive.len());

    // ---- 4. Customers & users ---------------------------------------------
    let home_office = load_home_offices(legacy).await?;
    let office_links = load_office_links(legacy).await?;
    let activity = load_operator_activity(legacy).await?;
    let rows = load_legacy_customers(legacy).await?;
    let mut usernames: HashSet<String> = sqlx::query_as::<_, (String,)>("SELECT username FROM users")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(u,)| u)
        .collect();
    let mut card_seen: HashSet<String> = HashSet::new();
    let (mut n_users, mut n_active_users) = (0u32, 0u32);

    for c in &rows {
        let name = full_name(&c.name, &c.lastname, c.id);
        let oib_norm = norm_oib(&c.oib);
        let nbrand = customer_brand(&maps, &home_office, c.id);
        let card_norm = ne(&c.loyaltycarduid).map(|v| v.to_uppercase()).filter(|v| card_seen.insert(v.clone()));
        let (ncust,): (i64,) = sqlx::query_as(
            "INSERT INTO customers (brand_id, name, oib, address, email, phone, is_company,
                                    loyalty_card_uid, loyalty_member, birthday, active, created_at, user_uuid)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,true,$11,$12) RETURNING id",
        )
        .bind(nbrand)
        .bind(&name)
        .bind(&oib_norm)
        .bind(c.address.as_deref().unwrap_or(""))
        .bind(ne(&c.email))
        .bind(ne(&c.phone))
        .bind(!c.privatecustomer.unwrap_or(true) && oib_norm.is_some())
        .bind(&card_norm)
        .bind(c.loyaltyprogram.unwrap_or(false) || card_norm.is_some())
        .bind(c.birthday)
        .bind(c.entrydate.and_then(|d| d.and_hms_opt(12, 0, 0)).map(to_utc).unwrap_or_else(Utc::now))
        .bind(ne(&c.user_uuid))
        .fetch_one(&mut *tx)
        .await?;
        maps.customer.insert(c.id, ncust);
        link(&mut tx, "customer", c.id, 0, ncust).await?;
        if let Some(card) = &card_norm {
            register_card(&mut tx, card, nbrand).await?;
        }

        if let Some(uid) = create_user_if_staff(&mut tx, &maps, c, &name, &oib_norm, &office_links, &activity, &mut usernames).await? {
            maps.user.insert(c.id, uid.0);
            link(&mut tx, "user", c.id, 0, uid.0).await?;
            n_users += 1;
            if uid.1 {
                n_active_users += 1;
            }
        }
    }
    println!("customers: {} | users: {n_users} ({n_active_users} with working passwords; operators with a receipt in the last {RECENT_DAYS} days are active too)", maps.customer.len());
    maps.fallback_user = *maps.user.values().min().expect("at least one user must exist");

    // ---- 5. Products -------------------------------------------------------
    let products: Vec<(i64, Option<String>, Option<Decimal>, Option<String>, Option<bool>, Option<bool>)> =
        sqlx::query_as("SELECT id, name, price, barcode, service, disabled FROM product ORDER BY id")
            .fetch_all(legacy)
            .await?;
    let product_companies = load_product_companies(legacy).await?;
    let default_company_legacy: i64 = *maps.company.keys().min().unwrap();
    let mut barcode_seen: HashSet<(i64, String)> = HashSet::new();
    let mut base_price: HashMap<i64, Decimal> = HashMap::new();
    for (lid, name, price, barcode, service, disabled) in &products {
        let name = name.clone().unwrap_or_else(|| format!("Proizvod {lid}"));
        let companies = product_companies.get(lid).cloned().unwrap_or_else(|| vec![default_company_legacy]);
        base_price.insert(*lid, price.unwrap_or_default());
        for lcomp in companies {
            let nbrand = maps.brand[&lcomp]; // catalog is brand-scoped
            if maps.product.contains_key(&(*lid, nbrand)) {
                continue;
            }
            let bc = ne(barcode).filter(|b| barcode_seen.insert((nbrand, b.clone())));
            let (npid,): (i64,) = sqlx::query_as(
                "INSERT INTO products (brand_id, name, barcode, price, vat_rate, is_service, active)
                 VALUES ($1,$2,$3,$4,25.00,$5,$6) RETURNING id",
            )
            .bind(nbrand)
            .bind(&name)
            .bind(bc)
            .bind(round2(price.unwrap_or_default()))
            .bind(service.unwrap_or(false))
            .bind(!disabled.unwrap_or(false))
            .fetch_one(&mut *tx)
            .await?;
            maps.product.insert((*lid, nbrand), npid);
            maps.product_by_name.entry((nbrand, name.to_lowercase())).or_insert(npid);
            if service.unwrap_or(false) {
                maps.service_products.insert(npid);
            }
            link(&mut tx, "product", *lid, nbrand, npid).await?;
        }
    }
    println!("products: {} (legacy {} across companies)", maps.product.len(), products.len());

    // ---- 6. Office assortment / stock + pricelists ---------------------------
    // Legacy held the authoritative price per (office, product). In nimbus,
    // prices live in pricelists: each office's differing-from-base prices
    // become a pricelist, and offices with identical price sets share one.
    let rows: Vec<(i64, i64, Option<Decimal>, Option<i32>, Option<i32>, Option<bool>)> = sqlx::query_as(
        "SELECT offices_id, products_id, price, inventoryquantity, inventorydesiredquantity, disabled
         FROM office_product ORDER BY offices_id, products_id",
    )
    .fetch_all(legacy)
    .await?;
    let mut n_op = 0u32;
    let mut office_prices: HashMap<i64, Vec<(i64, Decimal)>> = HashMap::new();
    for (loff, lprod, price, stock, desired, disabled) in rows {
        let Some(&noff) = maps.office.get(&loff) else { continue };
        let Some(&lcomp) = maps.office_company.get(&loff) else { continue };
        let Some(&nprod) = maps.product.get(&(lprod, maps.brand[&lcomp])) else { continue };
        sqlx::query(
            "INSERT INTO office_products (office_id, product_id, stock, desired_stock, active)
             VALUES ($1,$2,$3,$4,$5) ON CONFLICT (office_id, product_id) DO NOTHING",
        )
        .bind(noff)
        .bind(nprod)
        .bind(Decimal::from(stock.unwrap_or(0).max(0)))
        .bind(Decimal::from(desired.unwrap_or(0).max(0)))
        .bind(!disabled.unwrap_or(false))
        .execute(&mut *tx)
        .await?;
        n_op += 1;
        if let Some(p) = price {
            if Some(&p) != base_price.get(&lprod) {
                office_prices.entry(loff).or_default().push((nprod, round2(p)));
            }
        }
    }
    // Dedupe: offices with the same (product -> price) set share one list.
    let mut list_by_sig: HashMap<(i64, String), i64> = HashMap::new();
    let mut n_lists = 0u32;
    let mut office_ids: Vec<i64> = office_prices.keys().copied().collect();
    office_ids.sort();
    for loff in office_ids {
        let mut set = office_prices.remove(&loff).unwrap();
        set.sort();
        let sig = set.iter().map(|(p, pr)| format!("{p}:{pr}")).collect::<Vec<_>>().join(",");
        let nbrand = maps.brand[&maps.office_company[&loff]];
        let noff = maps.office[&loff];
        let list_id = match list_by_sig.get(&(nbrand, sig.clone())) {
            Some(&id) => id,
            None => {
                let office_name: (String,) = sqlx::query_as("SELECT name FROM offices WHERE id = $1")
                    .bind(noff)
                    .fetch_one(&mut *tx)
                    .await?;
                let (id,): (i64,) =
                    sqlx::query_as("INSERT INTO price_lists (brand_id, name) VALUES ($1,$2) RETURNING id")
                        .bind(nbrand)
                        .bind(format!("Cjenik {}", office_name.0))
                        .fetch_one(&mut *tx)
                        .await?;
                for (nprod, price) in &set {
                    sqlx::query(
                        "INSERT INTO price_list_items (price_list_id, product_id, price) VALUES ($1,$2,$3)
                         ON CONFLICT (price_list_id, product_id) DO UPDATE SET price = EXCLUDED.price",
                    )
                    .bind(id)
                    .bind(nprod)
                    .bind(price)
                    .execute(&mut *tx)
                    .await?;
                }
                list_by_sig.insert((nbrand, sig), id);
                n_lists += 1;
                id
            }
        };
        sqlx::query("UPDATE offices SET price_list_id = $2 WHERE id = $1")
            .bind(noff)
            .bind(list_id)
            .execute(&mut *tx)
            .await?;
    }
    // Pricelists gate the POS offer: every brand product joins every list,
    // following base price, so the sparse override lists above don't narrow
    // the imported offer.
    sqlx::query(
        "INSERT INTO price_list_items (price_list_id, product_id, price)
         SELECT pl.id, p.id, NULL
         FROM price_lists pl JOIN products p ON p.brand_id = pl.brand_id
         ON CONFLICT (price_list_id, product_id) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    println!("office stock rows: {n_op} | pricelists: {n_lists}");

    // ---- 7. Invoices (RACUN) + items ---------------------------------------------
    let hrk_cutoff = NaiveDateTime::parse_from_str(HRK_CUTOFF, "%Y-%m-%dT%H:%M:%S").unwrap();
    let rows: Vec<LegacyInvoice> = sqlx::query_as(&format!("{INV_SQL} ORDER BY createdat, id"))
        .fetch_all(legacy)
        .await?;
    println!("migrating {} invoices…", rows.len());
    let existing = HashMap::new();
    let (mut n_hrk, mut max_id) = (0u32, 0i64);
    for inv in &rows {
        max_id = max_id.max(inv.id);
        if inv.createdat.map(|t| t < hrk_cutoff).unwrap_or(false) {
            n_hrk += 1;
        }
        match import_invoice(&mut tx, legacy, &mut maps, &existing, inv, args.hrk_rate, hrk_cutoff).await? {
            Outcome::Created(n) => {
                stats.invoices_created += 1;
                stats.items_created += n;
            }
            Outcome::Linked => stats.invoices_linked += 1,
            Outcome::Collision => stats.invoices_collision += 1,
            Outcome::Skipped => stats.invoices_skipped += 1,
        }
    }
    stats.invoice_cursor = max_id;
    println!(
        "invoices: {} (skipped {}, collisions {}, HRK-converted {n_hrk})",
        stats.invoices_created,
        stats.invoices_skipped,
        stats.invoices_collision
    );

    // ---- 8. Counters ------------------------------------------------------------
    seed_counters(&mut tx, &maps).await?;
    println!("counters seeded: {}", maps.counters.len());

    // ---- 9. Loyalty discounts ----------------------------------------------------
    let rows = load_legacy_discounts(legacy).await?;
    let mut n_disc = 0u32;
    for d in &rows {
        let Some(ncust) = d.customer_id.and_then(|c| maps.customer.get(&c)).copied() else { continue };
        let Some(pct) = d.discount_percentage.filter(|p| *p > Decimal::ZERO) else { continue };
        let (id,): (i64,) = sqlx::query_as(
            "INSERT INTO customer_discounts (customer_id, description, percent, status, earned_at, expires_at, used_at, used_invoice_id)
             VALUES ($1,$2,$3,$4::discount_status,$5,$6,$7,$8) RETURNING id",
        )
        .bind(ncust)
        .bind(d.description_text())
        .bind(pct)
        .bind(d.status())
        .bind(d.earned_utc())
        .bind(d.expirydate.map(to_utc))
        .bind(d.useddate.map(to_utc))
        .bind(d.usedinvoice_id.and_then(|i| maps.invoice.get(&i)).copied())
        .fetch_one(&mut *tx)
        .await?;
        link(&mut tx, "discount", d.id, 0, id).await?;
        n_disc += 1;
    }
    println!("loyalty discounts: {n_disc}");

    // ---- 10. Orders (NARUDZBA) ------------------------------------------------------
    let rows: Vec<(i64, Option<String>, Option<NaiveDateTime>, Option<i64>, Option<i64>, Option<i32>)> =
        sqlx::query_as(
            "SELECT id, invoicenumber, createdat, office_id, madeby_id, deliverystatus
             FROM invoice WHERE invoicetype = 3 ORDER BY id",
        )
        .fetch_all(legacy)
        .await?;
    let mut n_orders = 0u32;
    for (lid, number, created, loff, madeby, status) in rows {
        let loff = loff.unwrap_or_else(|| *maps.office.keys().min().unwrap());
        let Some(&noff) = maps.office.get(&loff) else { continue };
        let lcomp = maps.office_company[&loff];
        let status = match status {
            Some(1) => "approved",
            Some(2) => "delivered",
            _ => "ordered",
        };
        let (noid,): (i64,) = sqlx::query_as(
            "INSERT INTO orders (company_id, office_id, created_by, status, note, created_at, updated_at)
             VALUES ($1,$2,$3,$4::order_status,$5,$6,$6) RETURNING id",
        )
        .bind(maps.company[&lcomp])
        .bind(noff)
        .bind(madeby.and_then(|m| maps.user.get(&m)).copied().unwrap_or(maps.fallback_user))
        .bind(status)
        .bind(format!("Migrirano: {}", number.unwrap_or_default()))
        .bind(created.map(to_utc).unwrap_or_else(Utc::now))
        .fetch_one(&mut *tx)
        .await?;
        let items: Vec<(Option<String>, Option<Decimal>)> =
            sqlx::query_as("SELECT product, quantity FROM invoiceitem WHERE invoice_id = $1")
                .bind(lid)
                .fetch_all(legacy)
                .await?;
        for (name, qty) in items {
            let Some(name) = name else { continue };
            let Some(&pid) = maps.product_by_name.get(&(maps.brand[&lcomp], name.to_lowercase())) else { continue };
            sqlx::query(
                "INSERT INTO order_items (order_id, product_id, quantity, received_qty)
                 VALUES ($1,$2,$3, CASE WHEN $4 THEN $3 END)
                 ON CONFLICT (order_id, product_id) DO UPDATE SET quantity = order_items.quantity + EXCLUDED.quantity",
            )
            .bind(noid)
            .bind(pid)
            .bind(qty.unwrap_or(Decimal::ONE))
            .bind(status == "delivered")
            .execute(&mut *tx)
            .await?;
        }
        n_orders += 1;
    }
    println!("orders: {n_orders}");

    // ---- 11. Register floats (legacy office deposits) ----------------------------------
    for (loff, deposit) in &office_deposit {
        let reg = maps
            .register
            .get(&(*loff, 4))
            .or_else(|| maps.register.get(&(*loff, 1)))
            .copied()
            .unwrap_or(maps.archive[loff]);
        sqlx::query(
            "INSERT INTO register_movements (register_id, user_id, kind, amount, note)
             VALUES ($1,$2,'opening_float',$3,'Polog (migracija iz starog sustava)')",
        )
        .bind(reg)
        .bind(maps.fallback_user)
        .bind(round2(*deposit))
        .execute(&mut *tx)
        .await?;
    }
    println!("register floats: {}", office_deposit.len());

    record_run(&mut tx, "full", args, &stats).await?;
    if args.dry_run {
        tx.rollback().await?;
        println!("\n(dry run — rolled back)");
        return Ok(());
    }
    tx.commit().await?;
    println!("\n✔ migration committed. Skipped by design: PONUDA/OTPREMNICA documents, webshop, contracts.");
    verify(target).await?;
    Ok(())
}

// ------------------------------------------------------------------ shared: legacy loaders

#[derive(sqlx::FromRow)]
struct LegacyCustomer {
    id: i64,
    name: Option<String>,
    lastname: Option<String>,
    address: Option<String>,
    oib: Option<String>,
    phone: Option<String>,
    email: Option<String>,
    password: Option<String>,
    role: Option<i32>,
    privatecustomer: Option<bool>,
    entrydate: Option<NaiveDate>,
    birthday: Option<NaiveDate>,
    loyaltycarduid: Option<String>,
    loyaltyprogram: Option<bool>,
    user_uuid: Option<String>,
}

async fn load_legacy_customers(legacy: &PgPool) -> Res<Vec<LegacyCustomer>> {
    Ok(sqlx::query_as(
        "SELECT id, name, lastname, address, oib, phone, email, password, role,
                privatecustomer, entrydate, birthday, loyaltycarduid, loyaltyprogram, user_uuid
         FROM customer ORDER BY id",
    )
    .fetch_all(legacy)
    .await?)
}

/// office_customer gives each person's home office.
async fn load_home_offices(legacy: &PgPool) -> Res<HashMap<i64, i64>> {
    let links: Vec<(i64, i64)> =
        sqlx::query_as("SELECT customers_id, offices_id FROM office_customer ORDER BY offices_id")
            .fetch_all(legacy)
            .await?;
    let mut home: HashMap<i64, i64> = HashMap::new();
    for (cust, off) in links {
        home.entry(cust).or_insert(off);
    }
    Ok(home)
}

/// Operators referenced by invoices must exist as users even without a
/// password. Per operator: when they last issued a receipt and the office
/// they issue most from (recent receipts first) — cashiers never log in, so
/// this is what decides whether they are offered in the POS operator switch
/// and under which salon they are listed.
struct OperatorActivity {
    last: NaiveDateTime,
    office: Option<i64>,
}

/// Operators who issued a receipt in the last `RECENT_DAYS` days are current staff.
const RECENT_DAYS: i64 = 180;

async fn load_operator_activity(legacy: &PgPool) -> Res<HashMap<i64, OperatorActivity>> {
    let rows: Vec<(i64, Option<i64>, i64, NaiveDateTime)> = sqlx::query_as(
        "SELECT madeby_id, office_id, count(*)::bigint, max(createdat)
         FROM invoice WHERE madeby_id IS NOT NULL AND createdat IS NOT NULL
         GROUP BY 1, 2 ORDER BY 1, 4 DESC, 3 DESC",
    )
    .fetch_all(legacy)
    .await?;
    let cutoff = Utc::now().naive_utc() - chrono::Duration::days(RECENT_DAYS);
    let mut out: HashMap<i64, OperatorActivity> = HashMap::new();
    // Rows arrive newest-first per operator: the first recent office with
    // the most receipts wins, else the office of the newest receipt.
    let mut best: HashMap<i64, (i64, Option<i64>)> = HashMap::new();
    for (op, office, n, last) in rows {
        let e = out.entry(op).or_insert(OperatorActivity { last, office });
        if last > e.last {
            e.last = last;
        }
        if last >= cutoff {
            let b = best.entry(op).or_insert((n, office));
            if n > b.0 {
                *b = (n, office);
            }
        }
    }
    for (op, (_, office)) in best {
        if let Some(e) = out.get_mut(&op) {
            e.office = office;
        }
    }
    Ok(out)
}

/// Every office a person is linked to (office_customer), sorted.
async fn load_office_links(legacy: &PgPool) -> Res<HashMap<i64, Vec<i64>>> {
    let links: Vec<(i64, i64)> =
        sqlx::query_as("SELECT customers_id, offices_id FROM office_customer ORDER BY offices_id")
            .fetch_all(legacy)
            .await?;
    let mut out: HashMap<i64, Vec<i64>> = HashMap::new();
    for (cust, off) in links {
        out.entry(cust).or_default().push(off);
    }
    Ok(out)
}

/// Which legacy companies carry each product (via office_product)?
async fn load_product_companies(legacy: &PgPool) -> Res<HashMap<i64, Vec<i64>>> {
    let carried: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT DISTINCT op.products_id, o.company_id
         FROM office_product op JOIN office o ON o.id = op.offices_id ORDER BY 1, 2",
    )
    .fetch_all(legacy)
    .await?;
    let mut out: HashMap<i64, Vec<i64>> = HashMap::new();
    for (p, c) in carried {
        out.entry(p).or_default().push(c);
    }
    Ok(out)
}

#[derive(sqlx::FromRow)]
struct LegacyDiscount {
    id: i64,
    description: Option<String>,
    activitytype: Option<String>,
    discount_percentage: Option<Decimal>,
    discounttype: Option<i32>,
    earneddate: Option<NaiveDateTime>,
    expirydate: Option<NaiveDateTime>,
    useddate: Option<NaiveDateTime>,
    customer_id: Option<i64>,
    usedinvoice_id: Option<i64>,
}

impl LegacyDiscount {
    fn status(&self) -> &'static str {
        match self.discounttype {
            Some(1) => "used",
            Some(2) => "permanent",
            _ => "available",
        }
    }
    fn description_text(&self) -> String {
        match (&self.description, &self.activitytype) {
            (Some(d), _) if !d.trim().is_empty() => d.trim().to_string(),
            (_, Some(a)) => a.trim().to_string(),
            _ => "Popust".into(),
        }
    }
    fn earned_utc(&self) -> DateTime<Utc> {
        self.earneddate.map(to_utc).unwrap_or_else(Utc::now)
    }
}

async fn load_legacy_discounts(legacy: &PgPool) -> Res<Vec<LegacyDiscount>> {
    Ok(sqlx::query_as(
        "SELECT id, description, activitytype, discount_percentage, discounttype,
                earneddate, expirydate, useddate, customer_id, usedinvoice_id
         FROM customerdiscount ORDER BY id",
    )
    .fetch_all(legacy)
    .await?)
}

fn customer_brand(maps: &Maps, home_office: &HashMap<i64, i64>, lcust: i64) -> i64 {
    home_office
        .get(&lcust)
        .and_then(|o| maps.office_company.get(o))
        .and_then(|c| maps.brand.get(c))
        .copied()
        .unwrap_or(maps.default_brand)
}

async fn register_card(tx: &mut Tx<'_>, card: &str, brand: i64) -> Res<()> {
    sqlx::query("INSERT INTO loyalty_cards (uid, brand_id, source) VALUES ($1, $2, 'customer') ON CONFLICT DO NOTHING")
        .bind(card)
        .bind(brand)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Staff (ordinal: 0 IT_ADMIN, 1 ADMINISTRATOR, 2 REGULAR_USER, 4 ACCOUNTANT,
/// 5 COMPANY_OWNER) with a password — or anyone who operated the POS — become
/// users. Returns (user id, has working password).
///
/// `active` (= offered in the POS operator switch, may log in if they have a
/// password): everyone with a password, plus every operator with a receipt in
/// the last [`RECENT_DAYS`] days — wshp cashiers never had passwords, they
/// were switched to by a tap, exactly as in Nimbus. Older operators are kept
/// inactive for history. Home office: the salon they issue most from lately;
/// people linked to one office get that one; the rest are brand floaters
/// (`office_id` NULL — listed first in every salon, may switch offices).
#[allow(clippy::too_many_arguments)]
async fn create_user_if_staff(
    tx: &mut Tx<'_>,
    maps: &Maps,
    c: &LegacyCustomer,
    name: &str,
    oib_norm: &Option<String>,
    office_links: &HashMap<i64, Vec<i64>>,
    activity: &HashMap<i64, OperatorActivity>,
    usernames: &mut HashSet<String>,
) -> Res<Option<(i64, bool)>> {
    let staff_role = match c.role {
        Some(0) | Some(1) => Some("admin"),
        Some(2) => Some("cashier"),
        Some(4) => Some("accountant"),
        Some(5) => Some("owner"),
        _ => None,
    };
    let has_password = c.password.as_deref().map(|p| !p.trim().is_empty()).unwrap_or(false);
    let act = activity.get(&c.id);
    let is_operator = act.is_some();
    if !((staff_role.is_some() && has_password) || is_operator) {
        return Ok(None);
    }
    let cutoff = Utc::now().naive_utc() - chrono::Duration::days(RECENT_DAYS);
    let recent = act.map(|a| a.last >= cutoff).unwrap_or(false);
    let links = office_links.get(&c.id).map(Vec::as_slice).unwrap_or(&[]);
    let home = act
        .and_then(|a| a.office)
        .filter(|_| recent)
        .or_else(|| if links.len() == 1 { Some(links[0]) } else { None })
        .and_then(|o| maps.office.get(&o).copied());
    let role_str = staff_role.unwrap_or("cashier");
    let mut username = ne(&c.email).map(|e| e.to_lowercase()).unwrap_or_else(|| format!("user{}", c.id));
    while !usernames.insert(username.clone()) {
        username = format!("{username}.{}", c.id);
    }
    let hash = if has_password {
        hash_password(c.password.as_deref().unwrap().trim())
    } else {
        hash_password(&random_secret())
    };
    // Same rule as customer_brand(): the first linked office decides the brand.
    let nbrand = links
        .first()
        .and_then(|o| maps.office_company.get(o))
        .and_then(|c| maps.brand.get(c))
        .copied()
        .unwrap_or(maps.default_brand);
    let (nuser,): (i64,) = sqlx::query_as(
        "INSERT INTO users (brand_id, username, password_hash, display_name, oib, role, office_id, active)
         VALUES ($1,$2,$3,$4,$5,$6::user_role,$7,$8) RETURNING id",
    )
    .bind(if role_str == "admin" { None } else { Some(nbrand) })
    .bind(&username)
    .bind(hash)
    .bind(name)
    .bind(oib_norm)
    .bind(role_str)
    .bind(home)
    .bind(has_password || recent)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Some((nuser, has_password)))
}

// ------------------------------------------------------------------ incremental sync

async fn incremental(args: &Args, legacy: &PgPool, target: &PgPool) -> Res<()> {
    let mut tx = target.begin().await?;
    let mut maps = Maps::default();
    let mut stats = Stats::default();

    // ---- companies (by legacy_map, then OIB; never created here) ----
    let companies: Vec<(i64, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT id, name, oib FROM company ORDER BY id").fetch_all(legacy).await?;
    let linked = load_links(&mut tx, "company").await?;
    for (lid, name, oib) in &companies {
        let found: Option<(i64, i64)> = match linked.get(&(*lid, 0)) {
            Some(&nid) => sqlx::query_as("SELECT id, brand_id FROM companies WHERE id = $1")
                .bind(nid)
                .fetch_optional(&mut *tx)
                .await?,
            None => match ne(oib) {
                Some(o) => sqlx::query_as("SELECT id, brand_id FROM companies WHERE oib = $1")
                    .bind(o)
                    .fetch_optional(&mut *tx)
                    .await?,
                None => None,
            },
        };
        match found {
            Some((nid, brand)) => {
                maps.company.insert(*lid, nid);
                maps.brand.insert(*lid, brand);
                link(&mut tx, "company", *lid, 0, nid).await?;
                stats.companies += 1;
            }
            None => stats.warn(format!(
                "legacy company {lid} '{}' (OIB {}) has no Nimbus company — its offices are skipped",
                name.as_deref().unwrap_or(""),
                oib.as_deref().unwrap_or("-")
            )),
        }
    }
    let Some(&first_company) = maps.company.keys().min() else {
        return Err("no legacy company matches a Nimbus company (by OIB) — nothing to sync".into());
    };
    maps.default_brand = maps.brand[&first_company];

    // ---- offices (by legacy_map, then company + premises code) ----
    let offices: Vec<(i64, Option<String>, Option<String>, i64)> =
        sqlx::query_as("SELECT id, name, invoicesignature, company_id FROM office ORDER BY id")
            .fetch_all(legacy)
            .await?;
    let linked = load_links(&mut tx, "office").await?;
    let mut office_filter: HashSet<i64> = HashSet::new();
    for (lid, name, sig, comp) in &offices {
        let Some(&ncomp) = maps.company.get(comp) else { continue };
        let found: Option<(i64,)> = match linked.get(&(*lid, 0)) {
            Some(&nid) => sqlx::query_as("SELECT id FROM offices WHERE id = $1").bind(nid).fetch_optional(&mut *tx).await?,
            None => {
                sqlx::query_as("SELECT id FROM offices WHERE company_id = $1 AND lower(premises_code) = lower($2)")
                    .bind(ncomp)
                    .bind(sig.as_deref().unwrap_or(""))
                    .fetch_optional(&mut *tx)
                    .await?
            }
        };
        match found {
            Some((nid,)) => {
                maps.office.insert(*lid, nid);
                maps.office_company.insert(*lid, *comp);
                maps.company_offices.entry(*comp).or_default().push(*lid);
                link(&mut tx, "office", *lid, 0, nid).await?;
                stats.offices += 1;
                let wanted = args.offices.iter().any(|w| {
                    w.eq_ignore_ascii_case(sig.as_deref().unwrap_or("")) || w.parse::<i64>().ok() == Some(*lid)
                });
                if wanted {
                    office_filter.insert(*lid);
                }
            }
            None => stats.warn(format!(
                "legacy office {lid} '{}' ({}) has no Nimbus office in company {ncomp} — skipped",
                name.as_deref().unwrap_or(""),
                sig.as_deref().unwrap_or("-")
            )),
        }
    }
    for v in maps.company_offices.values_mut() {
        v.sort();
    }
    if !args.offices.is_empty() && office_filter.is_empty() {
        return Err(format!("--office {:?} matches no legacy office (use the premises code or legacy id)", args.offices).into());
    }
    // Existing registers of mapped offices.
    let regs: Vec<(i64, i64, i32)> = sqlx::query_as("SELECT id, office_id, device_code FROM registers")
        .fetch_all(&mut *tx)
        .await?;
    let office_by_nimbus: HashMap<i64, i64> = maps.office.iter().map(|(l, n)| (*n, *l)).collect();
    for (rid, noff, dev) in regs {
        if let Some(&loff) = office_by_nimbus.get(&noff) {
            if dev == 99 {
                maps.archive.insert(loff, rid);
            } else {
                maps.register.insert((loff, dev), rid);
            }
        }
    }

    // ---- users (link by legacy_map / username / display name; create new staff) ----
    let home_office = load_home_offices(legacy).await?;
    let office_links = load_office_links(legacy).await?;
    let activity = load_operator_activity(legacy).await?;
    let customers = load_legacy_customers(legacy).await?;
    let linked = load_links(&mut tx, "user").await?;
    let nusers: Vec<(i64, String, String)> = sqlx::query_as("SELECT id, username, display_name FROM users")
        .fetch_all(&mut *tx)
        .await?;
    let mut usernames: HashSet<String> = nusers.iter().map(|u| u.1.clone()).collect();
    let user_by_name: HashMap<String, i64> = nusers.iter().map(|u| (u.1.clone(), u.0)).collect();
    let mut users_by_display: HashMap<String, Vec<i64>> = HashMap::new();
    for u in &nusers {
        users_by_display.entry(u.2.trim().to_lowercase()).or_default().push(u.0);
    }
    maps.fallback_user = nusers.iter().map(|u| u.0).min().ok_or("target has no users")?;
    for c in &customers {
        let name = full_name(&c.name, &c.lastname, c.id);
        let found = linked.get(&(c.id, 0)).copied().or_else(|| {
            let email = ne(&c.email).map(|e| e.to_lowercase());
            [email.clone(), Some(format!("user{}", c.id)), email.map(|e| format!("{e}.{}", c.id))]
                .into_iter()
                .flatten()
                .find_map(|u| user_by_name.get(&u).copied())
                .or_else(|| match users_by_display.get(&name.trim().to_lowercase()) {
                    Some(v) if v.len() == 1 => Some(v[0]),
                    _ => None,
                })
        });
        if let Some(uid) = found {
            maps.user.insert(c.id, uid);
            link(&mut tx, "user", c.id, 0, uid).await?;
            stats.users_linked += 1;
        } else if let Some((uid, _)) =
            create_user_if_staff(&mut tx, &maps, c, &name, &norm_oib(&c.oib), &office_links, &activity, &mut usernames).await?
        {
            maps.user.insert(c.id, uid);
            link(&mut tx, "user", c.id, 0, uid).await?;
            stats.users_created += 1;
        }
    }

    // ---- customers ----
    sync_customers(&mut tx, &mut maps, &mut stats, &customers, &home_office).await?;

    // ---- products (link only — the catalog is curated by hand in Nimbus) ----
    link_products(&mut tx, legacy, &mut maps, &mut stats).await?;

    // ---- discounts ----
    sync_discounts(&mut tx, legacy, &mut maps, &mut stats).await?;

    // ---- invoices since the cursor ----
    let hrk_cutoff = NaiveDateTime::parse_from_str(HRK_CUTOFF, "%Y-%m-%dT%H:%M:%S").unwrap();
    let (cursor,): (i64,) =
        sqlx::query_as("SELECT COALESCE(MAX(invoice_cursor), 0) FROM legacy_sync_runs WHERE ok AND NOT dry_run")
            .fetch_one(&mut *tx)
            .await?;
    let linked = load_links(&mut tx, "invoice").await?;
    maps.invoice = linked.into_iter().map(|((l, _), n)| (l, n)).collect();
    // Linking by (company, year, number) is only for the FIRST run against a
    // database the full migration filled before `legacy_map` existed. After
    // that every legacy invoice is in the map, so an unmapped Nimbus invoice
    // is Nimbus-native and a same-numbered legacy one is a collision, not a
    // match. Nimbus-native rows (till checkout token, storno) never qualify.
    let (bootstrap,): (bool,) =
        sqlx::query_as("SELECT NOT EXISTS (SELECT 1 FROM legacy_sync_runs WHERE ok AND NOT dry_run)")
            .fetch_one(&mut *tx)
            .await?;
    let existing: HashMap<(i64, i32, String), i64> = if bootstrap {
        let rows: Vec<(i64, i64, i32, String)> = sqlx::query_as(
            "SELECT id, company_id, year, display_number FROM invoices
             WHERE checkout_token IS NULL AND reversal_of IS NULL
               AND id NOT IN (SELECT nimbus_id FROM legacy_map WHERE kind = 'invoice')",
        )
        .fetch_all(&mut *tx)
        .await?;
        println!("bootstrap run: {} migrated invoices available for linking by number", rows.len());
        rows.into_iter().map(|(id, c, y, n)| ((c, y, n), id)).collect()
    } else {
        HashMap::new()
    };
    let rows: Vec<LegacyInvoice> = sqlx::query_as(&format!("{INV_SQL} AND id > $1 ORDER BY createdat, id"))
        .bind(cursor)
        .fetch_all(legacy)
        .await?;
    println!("invoices: cursor {cursor}, {} legacy rows to consider", rows.len());
    let mut max_id = cursor;
    let mut first_collision: Option<i64> = None;
    for inv in &rows {
        stats.invoices_scanned += 1;
        max_id = max_id.max(inv.id);
        if !office_filter.is_empty() {
            match legacy_office_of(&maps, inv) {
                Some(o) if office_filter.contains(&o) => {}
                _ => {
                    stats.invoices_skipped += 1;
                    continue;
                }
            }
        }
        match import_invoice(&mut tx, legacy, &mut maps, &existing, inv, args.hrk_rate, hrk_cutoff).await? {
            Outcome::Created(n) => {
                stats.invoices_created += 1;
                stats.items_created += n;
            }
            Outcome::Linked => stats.invoices_linked += 1,
            Outcome::Collision => {
                stats.invoices_collision += 1;
                first_collision = Some(first_collision.map_or(inv.id, |f| f.min(inv.id)));
                stats.warn(format!(
                    "legacy invoice {} '{}' collides with a Nimbus invoice on the same register/number — Nimbus and wshp must not share a device code",
                    inv.id,
                    inv.invoicenumber.as_deref().unwrap_or("")
                ));
            }
            Outcome::Skipped => stats.invoices_skipped += 1,
        }
    }
    // The cursor only moves when nothing was filtered out, and never past a
    // collided invoice (so it is retried once the number is free); idempotency
    // never depends on it — re-scanned rows are found in the map and skipped.
    stats.invoice_cursor = if !office_filter.is_empty() {
        cursor
    } else {
        match first_collision {
            Some(c) => (c - 1).max(cursor),
            None => max_id,
        }
    };
    seed_counters(&mut tx, &maps).await?;

    // ---- stock snapshot (go-live of an office) ----
    if args.stock {
        let offs: Vec<i64> = office_filter.iter().copied().collect();
        for loff in offs {
            snapshot_stock(&mut tx, legacy, &mut maps, &mut stats, loff).await?;
        }
    }

    record_run(&mut tx, "incremental", args, &stats).await?;
    stats.print();
    if args.dry_run {
        tx.rollback().await?;
        println!("\n(dry run — rolled back, nothing written)");
    } else {
        tx.commit().await?;
        println!("\n✔ sync committed (invoice cursor now {})", stats.invoice_cursor);
    }
    Ok(())
}

#[derive(sqlx::FromRow, Clone)]
struct NimbusCustomer {
    id: i64,
    brand_id: i64,
    name: String,
    oib: Option<String>,
    address: String,
    email: Option<String>,
    phone: Option<String>,
    loyalty_card_uid: Option<String>,
    loyalty_member: bool,
    birthday: Option<NaiveDate>,
    created_at: DateTime<Utc>,
    user_uuid: Option<String>,
}

/// Link every legacy customer to a Nimbus customer (card → e-mail → phone →
/// name+entry date → unique name), then fill blanks; unknown ones are created.
async fn sync_customers(
    tx: &mut Tx<'_>,
    maps: &mut Maps,
    stats: &mut Stats,
    customers: &[LegacyCustomer],
    home_office: &HashMap<i64, i64>,
) -> Res<()> {
    let rows: Vec<NimbusCustomer> = sqlx::query_as(
        "SELECT id, brand_id, name, oib, address, email, phone, loyalty_card_uid, loyalty_member,
                birthday, created_at, user_uuid
         FROM customers ORDER BY id",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut by_id: HashMap<i64, NimbusCustomer> = rows.iter().map(|c| (c.id, c.clone())).collect();
    let mut by_card: HashMap<String, i64> = HashMap::new();
    let mut by_uuid: HashMap<String, i64> = HashMap::new();
    let mut by_email: HashMap<String, Vec<i64>> = HashMap::new();
    let mut by_phone: HashMap<String, Vec<i64>> = HashMap::new();
    let mut by_name: HashMap<(i64, String), Vec<i64>> = HashMap::new();
    for c in &rows {
        if let Some(card) = ne(&c.loyalty_card_uid) {
            by_card.insert(card.to_uppercase(), c.id);
        }
        if let Some(u) = ne(&c.user_uuid) {
            by_uuid.insert(u, c.id);
        }
        if let Some(e) = ne(&c.email) {
            by_email.entry(e.to_lowercase()).or_default().push(c.id);
        }
        if let Some(p) = ne(&c.phone) {
            by_phone.entry(p).or_default().push(c.id);
        }
        by_name.entry((c.brand_id, c.name.trim().to_lowercase())).or_default().push(c.id);
    }
    let linked = load_links(tx, "customer").await?;
    let mut taken: HashSet<i64> = linked.values().copied().collect();
    let only_free = |ids: Option<&Vec<i64>>, taken: &HashSet<i64>| -> Option<i64> {
        let free: Vec<i64> = ids?.iter().copied().filter(|i| !taken.contains(i)).collect();
        (free.len() == 1).then(|| free[0])
    };

    for c in customers {
        let name = full_name(&c.name, &c.lastname, c.id);
        let nbrand = customer_brand(maps, home_office, c.id);
        let card = ne(&c.loyaltycarduid).map(|v| v.to_uppercase());
        let email = ne(&c.email);
        let phone = ne(&c.phone);
        let uuid = ne(&c.user_uuid);
        let oib = norm_oib(&c.oib);
        let address = ne(&c.address).unwrap_or_default();
        let entry_date = c.entrydate;
        let loyal = c.loyaltyprogram.unwrap_or(false) || card.is_some();

        let found = linked
            .get(&(c.id, 0))
            .copied()
            .filter(|id| by_id.contains_key(id))
            .or_else(|| card.as_ref().and_then(|k| by_card.get(k)).copied().filter(|i| !taken.contains(i)))
            .or_else(|| only_free(email.as_ref().and_then(|e| by_email.get(&e.to_lowercase())), &taken))
            .or_else(|| only_free(phone.as_ref().and_then(|p| by_phone.get(p)), &taken))
            .or_else(|| {
                // Nameless legacy rows ("Kupac <id>") pair with Nimbus rows whose name is blank.
                let key = if ne(&c.name).is_none() && ne(&c.lastname).is_none() { String::new() } else { name.trim().to_lowercase() };
                let ids = by_name.get(&(nbrand, key))?;
                let free: Vec<i64> = ids.iter().copied().filter(|i| !taken.contains(i)).collect();
                if free.len() == 1 {
                    return Some(free[0]);
                }
                // Several namesakes: prefer the ones created on the legacy entry
                // date, then pair positionally (both sides were written in legacy
                // id order, and legacy rows are processed in that order here).
                let hits: Vec<i64> = match entry_date {
                    Some(entry) => free
                        .iter()
                        .copied()
                        .filter(|i| by_id[i].created_at.with_timezone(&Zagreb).date_naive() == entry)
                        .collect(),
                    None => vec![],
                };
                let pool = if hits.is_empty() { free } else { hits };
                pool.into_iter().min()
            });

        match found {
            Some(nid) => {
                taken.insert(nid);
                if !linked.contains_key(&(c.id, 0)) {
                    link(tx, "customer", c.id, 0, nid).await?;
                }
                maps.customer.insert(c.id, nid);
                stats.customers_linked += 1;

                // Fill blanks, never overwrite. Card / uuid only if not on someone else.
                let cur = by_id[&nid].clone();
                let mut new_card = cur.loyalty_card_uid.clone();
                if cur.loyalty_card_uid.is_none() {
                    if let Some(k) = &card {
                        match by_card.get(k) {
                            Some(&other) if other != nid => stats.warn(format!(
                                "customer {} (legacy {}) has card {k} in wshp but Nimbus customer {other} holds it — card not copied",
                                nid, c.id
                            )),
                            _ => new_card = Some(k.clone()),
                        }
                    }
                } else if let (Some(k), Some(have)) = (&card, &cur.loyalty_card_uid) {
                    if !k.eq_ignore_ascii_case(have) {
                        stats.warn(format!("customer {nid} (legacy {}): card differs (wshp {k}, Nimbus {have}) — kept Nimbus", c.id));
                    }
                }
                let mut new_uuid = cur.user_uuid.clone();
                if cur.user_uuid.is_none() {
                    if let Some(u) = &uuid {
                        match by_uuid.get(u) {
                            Some(&other) if other != nid => stats.warn(format!(
                                "customer {nid} (legacy {}): user_uuid {u} already on Nimbus customer {other} — not copied",
                                c.id
                            )),
                            _ => new_uuid = Some(u.clone()),
                        }
                    }
                } else if let (Some(u), Some(have)) = (&uuid, &cur.user_uuid) {
                    if u != have {
                        stats.warn(format!("customer {nid} (legacy {}): user_uuid differs (wshp {u}, Nimbus {have}) — kept Nimbus", c.id));
                    }
                }
                let new_email = cur.email.clone().or(email.clone());
                let new_phone = cur.phone.clone().or(phone.clone());
                let new_oib = cur.oib.clone().or(oib.clone());
                let new_birthday = cur.birthday.or(c.birthday);
                let new_address = if cur.address.trim().is_empty() { address.clone() } else { cur.address.clone() };
                let new_member = cur.loyalty_member || loyal;
                let new_name = if cur.name.trim().is_empty() { name.clone() } else { cur.name.clone() };
                let changed = new_name != cur.name
                    || new_card != cur.loyalty_card_uid
                    || new_uuid != cur.user_uuid
                    || new_email != cur.email
                    || new_phone != cur.phone
                    || new_oib != cur.oib
                    || new_birthday != cur.birthday
                    || new_address != cur.address
                    || new_member != cur.loyalty_member;
                if changed {
                    sqlx::query(
                        "UPDATE customers SET loyalty_card_uid=$2, user_uuid=$3, email=$4, phone=$5, oib=$6,
                                birthday=$7, address=$8, loyalty_member=$9, name=$10 WHERE id=$1",
                    )
                    .bind(nid)
                    .bind(&new_card)
                    .bind(&new_uuid)
                    .bind(&new_email)
                    .bind(&new_phone)
                    .bind(&new_oib)
                    .bind(new_birthday)
                    .bind(&new_address)
                    .bind(new_member)
                    .bind(&new_name)
                    .execute(&mut **tx)
                    .await?;
                    if let Some(k) = &new_card {
                        if cur.loyalty_card_uid.is_none() {
                            by_card.insert(k.clone(), nid);
                            register_card(tx, k, cur.brand_id).await?;
                        }
                    }
                    if let Some(u) = &new_uuid {
                        by_uuid.insert(u.clone(), nid);
                    }
                    let mut updated = cur.clone();
                    updated.loyalty_card_uid = new_card;
                    updated.user_uuid = new_uuid;
                    updated.email = new_email;
                    updated.phone = new_phone;
                    updated.oib = new_oib;
                    updated.birthday = new_birthday;
                    updated.address = new_address;
                    updated.loyalty_member = new_member;
                    updated.name = new_name;
                    by_id.insert(nid, updated);
                    stats.customers_updated += 1;
                }
            }
            None => {
                let card_ok = card.clone().filter(|k| !by_card.contains_key(k));
                if card.is_some() && card_ok.is_none() {
                    stats.warn(format!(
                        "new legacy customer {} '{}' has card {} that Nimbus customer {} already holds — created without card",
                        c.id, name, card.as_deref().unwrap_or(""), by_card[card.as_ref().unwrap()]
                    ));
                }
                let uuid_ok = uuid.clone().filter(|u| !by_uuid.contains_key(u));
                let (nid,): (i64,) = sqlx::query_as(
                    "INSERT INTO customers (brand_id, name, oib, address, email, phone, is_company,
                                            loyalty_card_uid, loyalty_member, birthday, active, created_at, user_uuid)
                     VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,true,$11,$12) RETURNING id",
                )
                .bind(nbrand)
                .bind(&name)
                .bind(&oib)
                .bind(&address)
                .bind(&email)
                .bind(&phone)
                .bind(!c.privatecustomer.unwrap_or(true) && oib.is_some())
                .bind(&card_ok)
                .bind(loyal)
                .bind(c.birthday)
                .bind(entry_date.and_then(|d| d.and_hms_opt(12, 0, 0)).map(to_utc).unwrap_or_else(Utc::now))
                .bind(&uuid_ok)
                .fetch_one(&mut **tx)
                .await?;
                link(tx, "customer", c.id, 0, nid).await?;
                maps.customer.insert(c.id, nid);
                taken.insert(nid);
                if let Some(k) = &card_ok {
                    by_card.insert(k.clone(), nid);
                    register_card(tx, k, nbrand).await?;
                }
                if let Some(u) = &uuid_ok {
                    by_uuid.insert(u.clone(), nid);
                }
                by_id.insert(
                    nid,
                    NimbusCustomer {
                        id: nid,
                        brand_id: nbrand,
                        name: name.clone(),
                        oib: oib.clone(),
                        address: address.clone(),
                        email: email.clone(),
                        phone: phone.clone(),
                        loyalty_card_uid: card_ok.clone(),
                        loyalty_member: loyal,
                        birthday: c.birthday,
                        created_at: Utc::now(),
                        user_uuid: uuid_ok,
                    },
                );
                stats.customers_created += 1;
                stats.created_customers.push(format!(
                    "legacy {} → {nid}: {name}{}{}",
                    c.id,
                    card_ok.as_ref().map(|k| format!(" · card {k}")).unwrap_or_default(),
                    entry_date.map(|d| format!(" · entry {d}")).unwrap_or_default()
                ));
            }
        }
    }
    Ok(())
}

/// Legacy product → Nimbus product per brand: legacy_map, then barcode, then
/// name (live products first). Unmatched names are reported, never created.
async fn link_products(tx: &mut Tx<'_>, legacy: &PgPool, maps: &mut Maps, stats: &mut Stats) -> Res<()> {
    let nprods: Vec<(i64, i64, String, Option<String>, bool, bool)> = sqlx::query_as(
        "SELECT id, brand_id, lower(name), barcode, is_service, deleted_at IS NULL FROM products ORDER BY id",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut by_barcode: HashMap<(i64, String), i64> = HashMap::new();
    let mut by_name: HashMap<(i64, String), i64> = HashMap::new();
    let mut by_id: HashSet<i64> = HashSet::new();
    // live rows win; among equals the lowest id
    for live_pass in [true, false] {
        for (id, brand, name, barcode, is_service, live) in &nprods {
            if *live != live_pass {
                continue;
            }
            by_id.insert(*id);
            if *is_service {
                maps.service_products.insert(*id);
            }
            if let Some(b) = barcode.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
                by_barcode.entry((*brand, b.to_string())).or_insert(*id);
            }
            by_name.entry((*brand, name.trim().to_string())).or_insert(*id);
        }
    }
    maps.product_by_name = by_name.clone();

    let products: Vec<(i64, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT id, name, barcode, barcode2 FROM product ORDER BY id").fetch_all(legacy).await?;
    // Legacy reused placeholder barcodes across products — only a barcode that
    // identifies exactly one legacy product may be used for matching.
    let mut barcode_freq: HashMap<String, u32> = HashMap::new();
    for (_, _, b1, b2) in &products {
        for b in [b1, b2].into_iter().filter_map(|b| b.as_deref().map(str::trim)).filter(|b| !b.is_empty()) {
            *barcode_freq.entry(b.to_string()).or_default() += 1;
        }
    }
    let product_companies = load_product_companies(legacy).await?;
    let linked = load_links(tx, "product").await?;
    for (lid, name, barcode, barcode2) in &products {
        let name = name.clone().unwrap_or_default();
        // Brands whose offices carry the product; a product with no office rows
        // yet (new in wshp, stock not booked) belongs to the default brand.
        let mut brands: HashSet<i64> = product_companies
            .get(lid)
            .map(|cs| cs.iter().filter_map(|c| maps.brand.get(c)).copied().collect())
            .unwrap_or_default();
        if brands.is_empty() {
            brands.insert(maps.default_brand);
        }
        let mut matched_any = false;
        for nbrand in brands {
            let found = linked
                .get(&(*lid, nbrand))
                .copied()
                .filter(|id| by_id.contains(id))
                .or_else(|| by_name.get(&(nbrand, name.trim().to_lowercase())).copied())
                .or_else(|| {
                    [barcode, barcode2]
                        .into_iter()
                        .filter_map(|b| b.as_deref().map(str::trim).filter(|b| !b.is_empty()))
                        .filter(|b| barcode_freq.get(*b).copied() == Some(1) && b.len() >= 8)
                        .find_map(|b| by_barcode.get(&(nbrand, b.to_string())).copied())
                });
            if let Some(pid) = found {
                maps.product.insert((*lid, nbrand), pid);
                if !linked.contains_key(&(*lid, nbrand)) {
                    link(tx, "product", *lid, nbrand, pid).await?;
                }
                stats.products_linked += 1;
                matched_any = true;
            }
        }
        // Reported only when the product matches in none of its brands.
        if !matched_any {
            stats.unmatched_products.insert(name.clone());
        }
    }
    Ok(())
}

/// Discounts: link by legacy_map or (customer, description, percent, earned
/// time); create missing ones; a legacy USED marks the Nimbus row used (a
/// Nimbus-used row never reverts).
async fn sync_discounts(tx: &mut Tx<'_>, legacy: &PgPool, maps: &mut Maps, stats: &mut Stats) -> Res<()> {
    let rows: Vec<(i64, i64, String, Decimal, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, customer_id, description, percent, status::text, earned_at FROM customer_discounts ORDER BY id",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut status_by_id: HashMap<i64, String> = HashMap::new();
    let mut by_key: HashMap<(i64, String, Decimal, i64), i64> = HashMap::new();
    for (id, cust, desc, pct, status, earned) in rows {
        status_by_id.insert(id, status);
        by_key.entry((cust, desc.trim().to_string(), pct.normalize(), earned.timestamp())).or_insert(id);
    }
    let linked = load_links(tx, "discount").await?;
    maps.discount = linked.iter().map(|((l, _), n)| (*l, *n)).collect();
    let mut taken: HashSet<i64> = linked.values().copied().collect();

    for d in load_legacy_discounts(legacy).await? {
        let Some(ncust) = d.customer_id.and_then(|c| maps.customer.get(&c)).copied() else { continue };
        let Some(pct) = d.discount_percentage.filter(|p| *p > Decimal::ZERO) else { continue };
        let desc = d.description_text();
        let earned = d.earned_utc();
        let found = maps.discount.get(&d.id).copied().filter(|id| status_by_id.contains_key(id)).or_else(|| {
            by_key
                .get(&(ncust, desc.clone(), pct.normalize(), earned.timestamp()))
                .copied()
                .filter(|id| !taken.contains(id))
        });
        match found {
            Some(nid) => {
                taken.insert(nid);
                if !linked.contains_key(&(d.id, 0)) {
                    link(tx, "discount", d.id, 0, nid).await?;
                    maps.discount.insert(d.id, nid);
                }
                stats.discounts_linked += 1;
                if d.status() == "used" && status_by_id.get(&nid).map(String::as_str) == Some("available") {
                    sqlx::query(
                        "UPDATE customer_discounts SET status = 'used', used_at = $2, used_invoice_id = $3
                         WHERE id = $1 AND status = 'available'",
                    )
                    .bind(nid)
                    .bind(d.useddate.map(to_utc).unwrap_or_else(Utc::now))
                    .bind(d.usedinvoice_id.and_then(|i| maps.invoice.get(&i)).copied())
                    .execute(&mut **tx)
                    .await?;
                    status_by_id.insert(nid, "used".into());
                    stats.discounts_used += 1;
                }
            }
            None => {
                let (nid,): (i64,) = sqlx::query_as(
                    "INSERT INTO customer_discounts (customer_id, description, percent, status, earned_at, expires_at, used_at, used_invoice_id)
                     VALUES ($1,$2,$3,$4::discount_status,$5,$6,$7,$8) RETURNING id",
                )
                .bind(ncust)
                .bind(&desc)
                .bind(pct)
                .bind(d.status())
                .bind(earned)
                .bind(d.expirydate.map(to_utc))
                .bind(d.useddate.map(to_utc))
                .bind(d.usedinvoice_id.and_then(|i| maps.invoice.get(&i)).copied())
                .fetch_one(&mut **tx)
                .await?;
                link(tx, "discount", d.id, 0, nid).await?;
                maps.discount.insert(d.id, nid);
                taken.insert(nid);
                status_by_id.insert(nid, d.status().into());
                stats.discounts_created += 1;
                stats.created_discounts.push(format!(
                    "legacy {} → {nid}: customer {ncust} '{desc}' {}% {} ({})",
                    d.id,
                    pct.normalize(),
                    d.status(),
                    earned.with_timezone(&Zagreb).format("%d.%m.%Y")
                ));
            }
        }
    }
    Ok(())
}

/// Copy one office's legacy stock into Nimbus as adjustment movements.
/// Services (both systems keep them on a huge "stock", legacy ≥ 999 000)
/// are skipped; several legacy rows that map to one Nimbus product (legacy
/// duplicates) fold to the largest quantity, with a warning when they disagree.
async fn snapshot_stock(tx: &mut Tx<'_>, legacy: &PgPool, maps: &mut Maps, stats: &mut Stats, loff: i64) -> Res<()> {
    const SERVICE_STOCK: i64 = 999_000;
    let noff = maps.office[&loff];
    let nbrand = maps.brand[&maps.office_company[&loff]];
    let rows: Vec<(i64, Option<i32>, Option<bool>)> = sqlx::query_as(
        "SELECT products_id, inventoryquantity, disabled FROM office_product WHERE offices_id = $1 ORDER BY products_id",
    )
    .bind(loff)
    .fetch_all(legacy)
    .await?;
    let names: HashMap<i64, String> = sqlx::query_as::<_, (i64, Option<String>)>("SELECT id, name FROM product")
        .fetch_all(legacy)
        .await?
        .into_iter()
        .map(|(id, n)| (id, n.unwrap_or_default()))
        .collect();
    println!("stock snapshot for legacy office {loff} → Nimbus office {noff}: {} rows", rows.len());

    // Fold legacy rows per Nimbus product: (wanted qty, active, sources).
    let mut want: BTreeMap<i64, (i64, bool, Vec<(i64, i64)>)> = BTreeMap::new();
    for (lprod, qty, disabled) in rows {
        stats.stock_rows += 1;
        let Some(&nprod) = maps.product.get(&(lprod, nbrand)) else {
            stats.stock_unmatched += 1;
            stats.unmatched_products.insert(names.get(&lprod).cloned().unwrap_or_else(|| format!("#{lprod}")));
            continue;
        };
        let qty = qty.unwrap_or(0) as i64;
        if maps.service_products.contains(&nprod) || qty >= SERVICE_STOCK {
            continue;
        }
        let e = want.entry(nprod).or_insert((0, false, vec![]));
        e.0 = e.0.max(qty);
        e.1 |= !disabled.unwrap_or(false);
        e.2.push((lprod, qty));
    }
    for (nprod, (qty, active, sources)) in want {
        if sources.len() > 1 && sources.iter().any(|(_, q)| *q != qty && *q != 0) {
            stats.warn(format!(
                "office {noff} product {nprod}: legacy duplicates disagree {:?} — took {qty}",
                sources.iter().map(|(l, q)| format!("{}={q}", names.get(l).cloned().unwrap_or_default())).collect::<Vec<_>>()
            ));
        }
        let want = Decimal::from(qty);
        let cur: Option<(Decimal,)> =
            sqlx::query_as("SELECT stock FROM office_products WHERE office_id = $1 AND product_id = $2")
                .bind(noff)
                .bind(nprod)
                .fetch_optional(&mut **tx)
                .await?;
        let have = match cur {
            Some((s,)) => s,
            None => {
                sqlx::query(
                    "INSERT INTO office_products (office_id, product_id, stock, active) VALUES ($1,$2,0,$3)
                     ON CONFLICT (office_id, product_id) DO NOTHING",
                )
                .bind(noff)
                .bind(nprod)
                .bind(active)
                .execute(&mut **tx)
                .await?;
                Decimal::ZERO
            }
        };
        if have >= Decimal::from(SERVICE_STOCK) {
            continue; // Nimbus keeps this one on the service convention
        }
        let delta = want - have;
        if delta == Decimal::ZERO {
            continue;
        }
        sqlx::query("UPDATE office_products SET stock = $3 WHERE office_id = $1 AND product_id = $2")
            .bind(noff)
            .bind(nprod)
            .bind(want)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, note)
             VALUES ($1, $2, NULL, 'adjustment', $3, $4, 'Prijenos zalihe iz starog sustava (wshp)')",
        )
        .bind(noff)
        .bind(nprod)
        .bind(delta)
        .bind(want)
        .execute(&mut **tx)
        .await?;
        stats.stock_changed += 1;
    }
    Ok(())
}

async fn verify(target: &PgPool) -> Result<(), sqlx::Error> {
    println!("\n== target summary ==");
    for (label, sql) in [
        ("companies", "SELECT COUNT(*) FROM companies"),
        ("offices", "SELECT COUNT(*) FROM offices"),
        ("registers", "SELECT COUNT(*) FROM registers"),
        ("users", "SELECT COUNT(*) FROM users"),
        ("customers", "SELECT COUNT(*) FROM customers"),
        ("products", "SELECT COUNT(*) FROM products"),
        ("office_products", "SELECT COUNT(*) FROM office_products"),
        ("invoices", "SELECT COUNT(*) FROM invoices"),
        ("invoice_items", "SELECT COUNT(*) FROM invoice_items"),
        ("fiscalized (JIR)", "SELECT COUNT(*) FROM invoices WHERE jir IS NOT NULL"),
        ("customer_discounts", "SELECT COUNT(*) FROM customer_discounts"),
        ("orders", "SELECT COUNT(*) FROM orders"),
        ("legacy_map links", "SELECT COUNT(*) FROM legacy_map"),
    ] {
        let (n,): (i64,) = sqlx::query_as(sql).fetch_one(target).await?;
        println!("  {label:<20} {n}");
    }
    Ok(())
}
