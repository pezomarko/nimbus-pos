//! One-time migration: legacy wshp-web (silky) database -> nimbus_pos.
//!
//! Usage:
//!   cargo run --release --bin migrate_legacy -- \
//!       --legacy postgres://user@localhost/silky \
//!       [--target postgres://user@localhost/nimbus_pos] \
//!       [--hrk-rate 7.5345]
//!
//! The target must be a freshly-migrated (empty) nimbus database — the tool
//! refuses to run if any invoices exist. Everything runs in ONE transaction:
//! either the whole legacy dataset lands, or nothing does.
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
//!    from the base product price.
//!  * NARUDZBA invoices become orders; PONUDA/OTPREMNICA are skipped (modules
//!    dropped in the rewrite).

use argon2::password_hash::{rand_core::OsRng, PasswordHasher, SaltString};
use argon2::Argon2;
use chrono::{NaiveDateTime, TimeZone, Utc};
use chrono_tz::Europe::Zagreb;
use rand::Rng;
use rust_decimal::prelude::*;
use rust_decimal::Decimal;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::{HashMap, HashSet};

const HRK_CUTOFF: &str = "2023-01-01T00:00:00";

fn round2(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn to_utc(naive: NaiveDateTime) -> chrono::DateTime<Utc> {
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

struct Args {
    legacy: String,
    target: String,
    hrk_rate: Decimal,
}

fn parse_args() -> Args {
    let mut legacy = None;
    let mut target = std::env::var("DATABASE_URL").ok();
    let mut hrk_rate = Decimal::from_str("7.5345").unwrap();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--legacy" => legacy = it.next(),
            "--target" => target = it.next(),
            "--hrk-rate" => {
                hrk_rate = it.next().and_then(|v| Decimal::from_str(&v).ok()).expect("--hrk-rate value")
            }
            other => panic!("unknown argument: {other}"),
        }
    }
    Args {
        legacy: legacy.expect("--legacy <postgres-url> is required"),
        target: target.expect("--target <postgres-url> or DATABASE_URL required"),
        hrk_rate,
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    let args = parse_args();

    let legacy = PgPoolOptions::new().max_connections(4).connect(&args.legacy).await?;
    let target = PgPoolOptions::new().max_connections(4).connect(&args.target).await?;
    sqlx::migrate!("./migrations").run(&target).await?;

    let (existing,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM invoices").fetch_one(&target).await?;
    if existing > 0 {
        eprintln!("REFUSING: target already has {existing} invoices. Use a fresh database.");
        std::process::exit(1);
    }

    let mut tx = target.begin().await?;

    // Drop the bootstrap starter set — real companies are coming.
    sqlx::query("DELETE FROM registers WHERE office_id IN (SELECT id FROM offices WHERE company_id IN (SELECT id FROM companies WHERE oib = '00000000000'))").execute(&mut *tx).await?;
    sqlx::query("UPDATE users SET office_id = NULL WHERE office_id IN (SELECT id FROM offices WHERE company_id IN (SELECT id FROM companies WHERE oib = '00000000000'))").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM offices WHERE company_id IN (SELECT id FROM companies WHERE oib = '00000000000')").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM companies WHERE oib = '00000000000'").execute(&mut *tx).await?;
    sqlx::query("DELETE FROM brands WHERE id NOT IN (SELECT brand_id FROM companies)").execute(&mut *tx).await?;

    // ---- 1. Companies ----------------------------------------------------
    let rows: Vec<(i64, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<bool>)> =
        sqlx::query_as("SELECT id, name, oib, address, postoffice, iban, vat FROM company ORDER BY id")
            .fetch_all(&legacy)
            .await?;
    let mut company_map: HashMap<i64, i64> = HashMap::new();
    let mut brand_map: HashMap<i64, i64> = HashMap::new(); // legacy company -> new brand
    for (lid, name, oib, address, city, iban, vat) in rows {
        let name = name.unwrap_or_else(|| format!("Tvrtka {lid}"));
        // One brand per company; merge related brands afterwards in the admin UI.
        let (bid,): (i64,) = sqlx::query_as("INSERT INTO brands (name) VALUES ($1) RETURNING id")
            .bind(&name)
            .fetch_one(&mut *tx)
            .await?;
        brand_map.insert(lid, bid);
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
        company_map.insert(lid, nid);
    }
    println!("companies: {}", company_map.len());

    // ---- 2. Offices -------------------------------------------------------
    let rows: Vec<(i64, Option<String>, Option<String>, i64, Option<String>, Option<String>, Option<bool>, Option<Decimal>)> =
        sqlx::query_as(
            "SELECT id, name, invoicesignature, company_id, address, postoffice, disabled, deposit
             FROM office ORDER BY id",
        )
        .fetch_all(&legacy)
        .await?;
    let mut office_map: HashMap<i64, i64> = HashMap::new();
    let mut office_company: HashMap<i64, i64> = HashMap::new(); // legacy office -> legacy company
    let mut office_deposit: HashMap<i64, Decimal> = HashMap::new();
    for (lid, name, sig, comp, address, city, disabled, deposit) in rows {
        let Some(&ncomp) = company_map.get(&comp) else { continue };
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
        office_map.insert(lid, nid);
        office_company.insert(lid, comp);
        if let Some(d) = deposit {
            if d > Decimal::ZERO {
                office_deposit.insert(lid, d);
            }
        }
    }
    println!("offices: {}", office_map.len());

    // ---- 3. Registers from invoice-number device suffixes -----------------
    // ("652/PRE/4" -> device 4 on that invoice's office)
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT DISTINCT office_id, substring(invoicenumber FROM '/([0-9]+)$') AS dev
         FROM invoice
         WHERE invoicetype = 0 AND office_id IS NOT NULL
           AND invoicenumber ~ '/[0-9]+$'",
    )
    .fetch_all(&legacy)
    .await?;
    let mut register_map: HashMap<(i64, i32), i64> = HashMap::new(); // (legacy office, device) -> new register
    for (loff, dev) in rows {
        let (Some(&noff), Ok(dev)) = (office_map.get(&loff), dev.parse::<i32>()) else { continue };
        let (rid,): (i64,) = sqlx::query_as(
            "INSERT INTO registers (office_id, name, device_code) VALUES ($1,$2,$3)
             ON CONFLICT (office_id, device_code) DO UPDATE SET name = EXCLUDED.name RETURNING id",
        )
        .bind(noff)
        .bind(format!("Blagajna {dev}"))
        .bind(dev)
        .fetch_one(&mut *tx)
        .await?;
        register_map.insert((loff, dev), rid);
    }
    // Every office also gets an "Arhiva" register (device 99) for dash-format
    // company-level documents, and offices without any register get device 1.
    let mut archive_register: HashMap<i64, i64> = HashMap::new();
    for (&loff, &noff) in &office_map {
        let (rid,): (i64,) = sqlx::query_as(
            "INSERT INTO registers (office_id, name, device_code, active) VALUES ($1,'Arhiva (dokumenti)',99,false)
             ON CONFLICT (office_id, device_code) DO UPDATE SET name = EXCLUDED.name RETURNING id",
        )
        .bind(noff)
        .fetch_one(&mut *tx)
        .await?;
        archive_register.insert(loff, rid);
        if !register_map.keys().any(|(o, _)| *o == loff) {
            let (r1,): (i64,) = sqlx::query_as(
                "INSERT INTO registers (office_id, name, device_code) VALUES ($1,'Blagajna 1',1)
                 ON CONFLICT (office_id, device_code) DO UPDATE SET name = EXCLUDED.name RETURNING id",
            )
            .bind(noff)
            .fetch_one(&mut *tx)
            .await?;
            register_map.insert((loff, 1), r1);
        }
    }
    println!("registers: {} (+ {} archive)", register_map.len(), archive_register.len());

    // ---- 4. Customers & users ---------------------------------------------
    // office_customer gives each person's home office; default = first company.
    let links: Vec<(i64, i64)> =
        sqlx::query_as("SELECT customers_id, offices_id FROM office_customer").fetch_all(&legacy).await?;
    let mut home_office: HashMap<i64, i64> = HashMap::new();
    for (cust, off) in links {
        home_office.entry(cust).or_insert(off);
    }
    let default_company_legacy: i64 = *company_map.keys().min().unwrap();

    let rows: Vec<(i64, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<i32>, Option<bool>, Option<chrono::NaiveDate>, Option<chrono::NaiveDate>, Option<String>, Option<bool>)> =
        sqlx::query_as(
            "SELECT id, name, lastname, address, oib, phone, email, password, role,
                    privatecustomer, entrydate, birthday, loyaltycarduid, loyaltyprogram
             FROM customer ORDER BY id",
        )
        .fetch_all(&legacy)
        .await?;

    // Operators referenced by invoices must exist as users even without a password.
    let operator_ids: HashSet<i64> = sqlx::query_as::<_, (i64,)>(
        "SELECT DISTINCT madeby_id FROM invoice WHERE madeby_id IS NOT NULL",
    )
    .fetch_all(&legacy)
    .await?
    .into_iter()
    .map(|(id,)| id)
    .collect();

    let mut customer_map: HashMap<i64, i64> = HashMap::new();
    let mut user_map: HashMap<i64, i64> = HashMap::new();
    let mut usernames: HashSet<String> = HashSet::new();
    let mut card_seen: HashSet<String> = HashSet::new();
    let (mut n_users, mut n_active_users) = (0u32, 0u32);

    for (lid, name, lastname, address, oib, phone, email, password, role, privcust, entry, birthday, card, loyal) in rows {
        let full_name = match (&name, &lastname) {
            (Some(n), Some(l)) if !l.trim().is_empty() => format!("{} {}", n.trim(), l.trim()),
            (Some(n), _) => n.trim().to_string(),
            _ => format!("Kupac {lid}"),
        };
        let oib_norm = oib
            .as_deref()
            .map(str::trim)
            .filter(|o| o.len() == 11 && o.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_string);
        let loffice = home_office.get(&lid).copied();
        let lcompany = loffice
            .and_then(|o| office_company.get(&o).copied())
            .unwrap_or(default_company_legacy);
        let ncompany = brand_map[&lcompany];  // customers are brand-scoped

        // Everyone becomes a customer row (buyers, incl. staff who also buy).
        let card_norm = card
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_uppercase)
            .filter(|c| card_seen.insert(c.clone()));
        let (ncust,): (i64,) = sqlx::query_as(
            "INSERT INTO customers (brand_id, name, oib, address, email, phone, is_company,
                                    loyalty_card_uid, loyalty_member, birthday, active, created_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,true,$11) RETURNING id",
        )
        .bind(ncompany)
        .bind(&full_name)
        .bind(&oib_norm)
        .bind(address.as_deref().unwrap_or(""))
        .bind(email.as_deref().map(str::trim).filter(|e| !e.is_empty()))
        .bind(phone.as_deref().map(str::trim).filter(|p| !p.is_empty()))
        .bind(!privcust.unwrap_or(true) && oib_norm.is_some())
        .bind(&card_norm)
        .bind(loyal.unwrap_or(false) || card_norm.is_some())
        .bind(birthday)
        .bind(entry.and_then(|d| d.and_hms_opt(12, 0, 0)).map(to_utc).unwrap_or_else(Utc::now))
        .fetch_one(&mut *tx)
        .await?;
        customer_map.insert(lid, ncust);

        // Staff (ordinal: 0 IT_ADMIN, 1 ADMINISTRATOR, 2 REGULAR_USER, 4 ACCOUNTANT,
        // 5 COMPANY_OWNER) with a password — or anyone who operated the POS.
        let staff_role = match role {
            Some(0) | Some(1) => Some("admin"),
            Some(2) => Some("cashier"),
            Some(4) => Some("accountant"),
            Some(5) => Some("owner"),
            _ => None,
        };
        let has_password = password.as_deref().map(|p| !p.trim().is_empty()).unwrap_or(false);
        let is_operator = operator_ids.contains(&lid);
        if (staff_role.is_some() && has_password) || is_operator {
            let role_str = staff_role.unwrap_or("cashier");
            let mut username = email
                .as_deref()
                .map(str::trim)
                .filter(|e| !e.is_empty())
                .map(str::to_lowercase)
                .unwrap_or_else(|| format!("user{lid}"));
            while !usernames.insert(username.clone()) {
                username = format!("{username}.{lid}");
            }
            let hash = if has_password {
                n_active_users += 1;
                hash_password(password.as_deref().unwrap().trim())
            } else {
                hash_password(&random_secret())
            };
            let (nuser,): (i64,) = sqlx::query_as(
                "INSERT INTO users (brand_id, username, password_hash, display_name, oib, role,
                                    office_id, active)
                 VALUES ($1,$2,$3,$4,$5,$6::user_role,$7,$8) RETURNING id",
            )
            .bind(if role_str == "admin" { None } else { Some(brand_map[&lcompany]) })
            .bind(&username)
            .bind(hash)
            .bind(&full_name)
            .bind(&oib_norm)
            .bind(role_str)
            .bind(loffice.and_then(|o| office_map.get(&o)).copied())
            .bind(has_password)
            .fetch_one(&mut *tx)
            .await?;
            user_map.insert(lid, nuser);
            n_users += 1;
        }
    }
    println!("customers: {} | users: {n_users} ({n_active_users} with working passwords)", customer_map.len());
    let fallback_user: i64 = *user_map.values().min().expect("at least one user must exist");

    // ---- 5. Categories & products ------------------------------------------
    let cats: Vec<(i64, Option<String>)> =
        sqlx::query_as("SELECT id, name FROM productcategory").fetch_all(&legacy).await?;
    let cat_names: HashMap<i64, String> =
        cats.into_iter().map(|(id, n)| (id, n.unwrap_or_else(|| format!("Kategorija {id}")))).collect();
    let mut category_map: HashMap<(i64, i64), i64> = HashMap::new(); // (new company, legacy cat) -> new cat

    let products: Vec<(i64, Option<String>, Option<Decimal>, Option<String>, Option<bool>, Option<bool>, Option<i64>)> =
        sqlx::query_as(
            "SELECT id, name, price, barcode, service, disabled, productcategory_id FROM product ORDER BY id",
        )
        .fetch_all(&legacy)
        .await?;
    // Which companies carry each product (via office_product)?
    let carried: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT DISTINCT op.products_id, o.company_id
         FROM office_product op JOIN office o ON o.id = op.offices_id",
    )
    .fetch_all(&legacy)
    .await?;
    let mut product_companies: HashMap<i64, Vec<i64>> = HashMap::new();
    for (p, c) in carried {
        product_companies.entry(p).or_default().push(c);
    }

    let mut product_map: HashMap<(i64, i64), i64> = HashMap::new(); // (legacy product, legacy company) -> new product
    let mut product_by_name: HashMap<(i64, String), i64> = HashMap::new(); // (new company, name) -> new product
    let mut barcode_seen: HashSet<(i64, String)> = HashSet::new();
    let mut base_price: HashMap<i64, Decimal> = HashMap::new();
    for (lid, name, price, barcode, service, disabled, cat) in &products {
        let name = name.clone().unwrap_or_else(|| format!("Proizvod {lid}"));
        let companies = product_companies.get(lid).cloned().unwrap_or_else(|| vec![default_company_legacy]);
        base_price.insert(*lid, price.unwrap_or_default());
        for lcomp in companies {
            let ncomp = brand_map[&lcomp];  // catalog is brand-scoped
            let ncat = match cat {
                Some(c) if cat_names.contains_key(c) => {
                    match category_map.get(&(ncomp, *c)) {
                        Some(&id) => Some(id),
                        None => {
                            let (id,): (i64,) = sqlx::query_as(
                                "INSERT INTO categories (brand_id, name) VALUES ($1,$2)
                                 ON CONFLICT (brand_id, name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
                            )
                            .bind(ncomp)
                            .bind(&cat_names[c])
                            .fetch_one(&mut *tx)
                            .await?;
                            category_map.insert((ncomp, *c), id);
                            Some(id)
                        }
                    }
                }
                _ => None,
            };
            let bc = barcode
                .as_deref()
                .map(str::trim)
                .filter(|b| !b.is_empty())
                .filter(|b| barcode_seen.insert((ncomp, b.to_string())));
            let (npid,): (i64,) = sqlx::query_as(
                "INSERT INTO products (brand_id, category_id, name, barcode, price, vat_rate, is_service, active)
                 VALUES ($1,$2,$3,$4,$5,25.00,$6,$7) RETURNING id",
            )
            .bind(ncomp)
            .bind(ncat)
            .bind(&name)
            .bind(bc)
            .bind(round2(price.unwrap_or_default()))
            .bind(service.unwrap_or(false))
            .bind(!disabled.unwrap_or(false))
            .fetch_one(&mut *tx)
            .await?;
            product_map.insert((*lid, lcomp), npid);
            product_by_name.entry((ncomp, name.to_lowercase())).or_insert(npid);
        }
    }
    println!("products: {} (legacy {} across companies)", product_map.len(), products.len());

    // ---- 6. Office assortment / stock + pricelists ---------------------------
    // Legacy held the authoritative price per (office, product). In nimbus,
    // prices live in pricelists: each office's differing-from-base prices
    // become a pricelist, and offices with identical price sets share one.
    let rows: Vec<(i64, i64, Option<Decimal>, Option<i32>, Option<i32>, Option<bool>)> = sqlx::query_as(
        "SELECT offices_id, products_id, price, inventoryquantity, inventorydesiredquantity, disabled
         FROM office_product ORDER BY offices_id, products_id",
    )
    .fetch_all(&legacy)
    .await?;
    let mut n_op = 0u32;
    let mut office_prices: HashMap<i64, Vec<(i64, Decimal)>> = HashMap::new(); // legacy office -> [(new product, price)]
    for (loff, lprod, price, stock, desired, disabled) in rows {
        let Some(&noff) = office_map.get(&loff) else { continue };
        let Some(&lcomp) = office_company.get(&loff) else { continue };
        let Some(&nprod) = product_map.get(&(lprod, lcomp)) else { continue };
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
    let mut list_by_sig: HashMap<(i64, String), i64> = HashMap::new(); // (new company, signature) -> list id
    let mut n_lists = 0u32;
    let mut office_ids: Vec<i64> = office_prices.keys().copied().collect();
    office_ids.sort();
    for loff in office_ids {
        let mut set = office_prices.remove(&loff).unwrap();
        set.sort();
        let sig = set.iter().map(|(p, pr)| format!("{p}:{pr}")).collect::<Vec<_>>().join(",");
        let ncomp = brand_map[&office_company[&loff]];
        let noff = office_map[&loff];
        let list_id = match list_by_sig.get(&(ncomp, sig.clone())) {
            Some(&id) => id,
            None => {
                let office_name: (String,) = sqlx::query_as("SELECT name FROM offices WHERE id = $1")
                    .bind(noff)
                    .fetch_one(&mut *tx)
                    .await?;
                let (id,): (i64,) = sqlx::query_as(
                    "INSERT INTO price_lists (brand_id, name) VALUES ($1,$2) RETURNING id",
                )
                .bind(ncomp)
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
                list_by_sig.insert((ncomp, sig), id);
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

    // ---- 7. Invoices (RACUN) -------------------------------------------------
    let hrk_cutoff = NaiveDateTime::parse_from_str(HRK_CUTOFF, "%Y-%m-%dT%H:%M:%S").unwrap();
    let rows: Vec<(i64, Option<String>, Option<NaiveDateTime>, Option<String>, Option<Decimal>, Option<Decimal>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>, Option<i64>)> =
        sqlx::query_as(
            "SELECT id, invoicenumber, createdat, paymenttype, invoicetotal, totaldiscount,
                    zki, jir, company_id, office_id, madeby_id, customer_id, loyaltycustomer_id
             FROM invoice WHERE invoicetype = 0 ORDER BY createdat, id",
        )
        .fetch_all(&legacy)
        .await?;
    println!("migrating {} invoices…", rows.len());

    let mut invoice_map: HashMap<i64, i64> = HashMap::new();
    let mut counters: HashMap<(i64, i32), i32> = HashMap::new(); // (register, year) -> max number
    let (mut n_inv, mut n_skipped, mut n_hrk) = (0u32, 0u32, 0u32);

    for (lid, number_str, created, paytype, total, _totaldisc, zki, jir, lcomp, loff, madeby, lcust, lloyal) in rows {
        let created = created.unwrap_or_else(|| Utc::now().naive_utc());
        let issued_at = to_utc(created);
        let year = created.format("%Y").to_string().parse::<i32>().unwrap_or(2020);
        let is_hrk = created < hrk_cutoff;
        let rate = if is_hrk { args.hrk_rate } else { Decimal::ONE };
        if is_hrk {
            n_hrk += 1;
        }

        let loff = loff.or_else(|| {
            lcomp.and_then(|c| office_company.iter().find(|(_, &v)| v == c).map(|(&k, _)| k))
        });
        let Some(loff) = loff else { n_skipped += 1; continue };
        let Some(&noff) = office_map.get(&loff) else { n_skipped += 1; continue };
        let lcomp = office_company[&loff];
        let ncomp = company_map[&lcomp];

        // Number + register from the stored display number.
        let raw = number_str.clone().unwrap_or_default();
        let (number, register_id) = if let Some((num, dev)) = parse_slash(&raw) {
            let reg = register_map
                .get(&(loff, dev))
                .copied()
                .unwrap_or_else(|| archive_register[&loff]);
            (num, reg)
        } else {
            // Dash-format company documents: the sequence number was per
            // company-year and collides across offices; key by legacy id
            // (display_number keeps the human-visible number).
            (lid as i32, archive_register[&loff])
        };

        let total = round2(total.unwrap_or_default() / rate);
        let payment = map_payment(paytype.as_deref());
        let user_id = madeby.and_then(|m| user_map.get(&m)).copied().unwrap_or(fallback_user);
        let customer_id = lloyal.or(lcust).and_then(|c| customer_map.get(&c)).copied();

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
        .bind(zki.as_deref().filter(|z| !z.is_empty()))
        .bind(jir.as_deref().filter(|j| !j.is_empty()))
        .fetch_optional(&mut *tx)
        .await?;
        let Some((nid,)) = inserted else { n_skipped += 1; continue };
        invoice_map.insert(lid, nid);
        let c = counters.entry((register_id, year)).or_insert(0);
        *c = (*c).max(number);
        n_inv += 1;
    }
    println!("invoices: {n_inv} (skipped {n_skipped}, HRK-converted {n_hrk})");

    // ---- 8. Invoice items -----------------------------------------------------
    let rows: Vec<(i64, i64, Option<String>, Option<Decimal>, Option<Decimal>, Option<Decimal>, Option<bool>)> =
        sqlx::query_as(
            "SELECT ii.id, ii.invoice_id, ii.product, ii.quantity, ii.listprice, ii.discount, ii.service
             FROM invoiceitem ii JOIN invoice i ON i.id = ii.invoice_id
             WHERE i.invoicetype = 0 ORDER BY ii.id",
        )
        .fetch_all(&legacy)
        .await?;
    // Need each invoice's company + HRK flag for item conversion/name lookup.
    let inv_meta: Vec<(i64, i64, Option<NaiveDateTime>)> =
        sqlx::query_as("SELECT id, company_id, createdat FROM invoice WHERE invoicetype = 0")
            .fetch_all(&legacy)
            .await?;
    let inv_meta: HashMap<i64, (i64, bool)> = inv_meta
        .into_iter()
        .map(|(id, c, t)| (id, (c, t.map(|t| t < hrk_cutoff).unwrap_or(false))))
        .collect();

    let mut n_items = 0u32;
    let mut discount_sums: HashMap<i64, Decimal> = HashMap::new();
    for (_lid, linv, name, qty, listprice, discount, _service) in rows {
        let Some(&ninv) = invoice_map.get(&linv) else { continue };
        let (lcomp, is_hrk) = inv_meta.get(&linv).copied().unwrap_or((default_company_legacy, false));
        let rate = if is_hrk { args.hrk_rate } else { Decimal::ONE };
        let name = name.unwrap_or_else(|| "Stavka".into());
        let qty = qty.unwrap_or(Decimal::ONE);
        let unit = round2(listprice.unwrap_or_default() / rate);
        let disc = discount.unwrap_or_default(); // fraction 0..1
        let line_total = round2(unit * (Decimal::ONE - disc) * qty);
        let ncomp = brand_map[&lcomp];
        let product_id = product_by_name.get(&(ncomp, name.to_lowercase())).copied();
        sqlx::query(
            "INSERT INTO invoice_items (invoice_id, product_id, name, quantity, unit_price, discount_pct, vat_rate, line_total)
             VALUES ($1,$2,$3,$4,$5,$6,25.00,$7)",
        )
        .bind(ninv)
        .bind(product_id)
        .bind(&name)
        .bind(qty)
        .bind(unit)
        .bind(round2(disc * Decimal::from(100)))
        .bind(line_total)
        .execute(&mut *tx)
        .await?;
        *discount_sums.entry(ninv).or_default() += line_total;
        n_items += 1;
    }
    // discount_total = items sum − charged total (invoice-level discount).
    sqlx::query(
        "UPDATE invoices i SET discount_total = GREATEST(0, sub.items_sum - i.total)
         FROM (SELECT invoice_id, SUM(line_total) AS items_sum FROM invoice_items GROUP BY invoice_id) sub
         WHERE sub.invoice_id = i.id",
    )
    .execute(&mut *tx)
    .await?;
    println!("invoice items: {n_items}");

    // ---- 9. Counters ------------------------------------------------------------
    for ((reg, year), maxn) in &counters {
        sqlx::query(
            "INSERT INTO invoice_counters (register_id, year, last_number) VALUES ($1,$2,$3)
             ON CONFLICT (register_id, year) DO UPDATE SET last_number = GREATEST(invoice_counters.last_number, $3)",
        )
        .bind(reg)
        .bind(year)
        .bind(maxn)
        .execute(&mut *tx)
        .await?;
    }
    println!("counters seeded: {}", counters.len());

    // ---- 10. Loyalty discounts ----------------------------------------------------
    let rows: Vec<(i64, Option<String>, Option<String>, Option<Decimal>, Option<i32>, Option<NaiveDateTime>, Option<NaiveDateTime>, Option<NaiveDateTime>, Option<i64>, Option<i64>)> =
        sqlx::query_as(
            "SELECT id, description, activitytype, discount_percentage, discounttype,
                    earneddate, expirydate, useddate, customer_id, usedinvoice_id
             FROM customerdiscount ORDER BY id",
        )
        .fetch_all(&legacy)
        .await?;
    let mut n_disc = 0u32;
    for (_lid, desc, activity, pct, dtype, earned, expiry, used, lcust, linv) in rows {
        let Some(ncust) = lcust.and_then(|c| customer_map.get(&c)).copied() else { continue };
        let Some(pct) = pct.filter(|p| *p > Decimal::ZERO) else { continue };
        let status = match dtype {
            Some(1) => "used",
            Some(2) => "permanent",
            _ => "available",
        };
        let description = match (desc, activity) {
            (Some(d), _) if !d.trim().is_empty() => d,
            (_, Some(a)) => a,
            _ => "Popust".into(),
        };
        sqlx::query(
            "INSERT INTO customer_discounts (customer_id, description, percent, status, earned_at, expires_at, used_at, used_invoice_id)
             VALUES ($1,$2,$3,$4::discount_status,$5,$6,$7,$8)",
        )
        .bind(ncust)
        .bind(description.trim())
        .bind(pct)
        .bind(status)
        .bind(earned.map(to_utc).unwrap_or_else(Utc::now))
        .bind(expiry.map(to_utc))
        .bind(used.map(to_utc))
        .bind(linv.and_then(|i| invoice_map.get(&i)).copied())
        .execute(&mut *tx)
        .await?;
        n_disc += 1;
    }
    println!("loyalty discounts: {n_disc}");

    // ---- 11. Orders (NARUDZBA) ------------------------------------------------------
    let rows: Vec<(i64, Option<String>, Option<NaiveDateTime>, Option<i64>, Option<i64>, Option<i32>)> =
        sqlx::query_as(
            "SELECT id, invoicenumber, createdat, office_id, madeby_id, deliverystatus
             FROM invoice WHERE invoicetype = 3 ORDER BY id",
        )
        .fetch_all(&legacy)
        .await?;
    let mut n_orders = 0u32;
    for (lid, number, created, loff, madeby, status) in rows {
        let loff = loff.unwrap_or_else(|| *office_map.keys().min().unwrap());
        let Some(&noff) = office_map.get(&loff) else { continue };
        let lcomp = office_company[&loff];
        let status = match status {
            Some(1) => "approved",
            Some(2) => "delivered",
            _ => "ordered",
        };
        let (noid,): (i64,) = sqlx::query_as(
            "INSERT INTO orders (company_id, office_id, created_by, status, note, created_at, updated_at)
             VALUES ($1,$2,$3,$4::order_status,$5,$6,$6) RETURNING id",
        )
        .bind(company_map[&lcomp])
        .bind(noff)
        .bind(madeby.and_then(|m| user_map.get(&m)).copied().unwrap_or(fallback_user))
        .bind(status)
        .bind(format!("Migrirano: {}", number.unwrap_or_default()))
        .bind(created.map(to_utc).unwrap_or_else(Utc::now))
        .fetch_one(&mut *tx)
        .await?;
        let items: Vec<(Option<String>, Option<Decimal>)> = sqlx::query_as(
            "SELECT product, quantity FROM invoiceitem WHERE invoice_id = $1",
        )
        .bind(lid)
        .fetch_all(&legacy)
        .await?;
        for (name, qty) in items {
            let Some(name) = name else { continue };
            let Some(&pid) = product_by_name.get(&(brand_map[&lcomp], name.to_lowercase())) else { continue };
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

    // ---- 12. Register floats (legacy office deposits) ----------------------------------
    for (loff, deposit) in &office_deposit {
        let reg = register_map
            .get(&(*loff, 4))
            .or_else(|| register_map.get(&(*loff, 1)))
            .copied()
            .unwrap_or(archive_register[loff]);
        sqlx::query(
            "INSERT INTO register_movements (register_id, user_id, kind, amount, note)
             VALUES ($1,$2,'opening_float',$3,'Polog (migracija iz starog sustava)')",
        )
        .bind(reg)
        .bind(fallback_user)
        .bind(round2(*deposit))
        .execute(&mut *tx)
        .await?;
    }
    println!("register floats: {}", office_deposit.len());

    tx.commit().await?;
    println!("\n✔ migration committed. Skipped by design: PONUDA/OTPREMNICA documents, webshop, contracts.");
    verify(&target).await?;
    Ok(())
}

/// "652/PRE/4" -> (652, 4)
fn parse_slash(s: &str) -> Option<(i32, i32)> {
    let mut parts = s.split('/');
    let num = parts.next()?.trim().parse().ok()?;
    let _premises = parts.next()?;
    let dev = parts.next()?.trim().parse().ok()?;
    Some((num, dev))
}

fn parse_leading_int(s: &str) -> Option<i32> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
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
    ] {
        let (n,): (i64,) = sqlx::query_as(sql).fetch_one(target).await?;
        println!("  {label:<20} {n}");
    }
    Ok(())
}
