//! Sync the `Silky Color … 100ml` products with the official color chart
//! (`data/silky-color-chart.csv`, generated from the silky-colorist app's
//! shade catalog). The chart is authoritative:
//!   * every chart shade gets its swatch stored as the product picture;
//!   * shades in the chart but missing from the DB are inserted (template
//!     values = the modal price/VAT/category/pricelist/office setup of the
//!     existing color products);
//!   * `Silky Color` products absent from the chart are deactivated, chart
//!     products that were inactive are reactivated. Soft-deleted rows are
//!     left untouched.
//!
//! Matching is by shade code (the part between "Silky Color " and " 100ml"),
//! case-insensitive, including the chart's `aliases` column (legacy spellings
//! like 011 for 0.11, 11.0 for 11.00, Anti-Yellow for NO YELLOW).
//!
//! Usage (dev DB comes from .env; add --apply to actually write):
//!   cargo run --release --bin sync_color_chart -- \
//!       --swatches /home/pezo/silky-colorist/assets/swatches \
//!       [--chart data/silky-color-chart.csv] \
//!       [--target postgres://…] [--brand "Studio Marcela"] [--apply]
//!
//! Re-runnable; keep this tool for the production-port import.

#[path = "shared/imgenc.rs"]
mod imgenc;

use rust_decimal::Decimal;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Postgres, Transaction};
use std::collections::HashMap;
use std::path::PathBuf;

struct Args {
    chart: String,
    swatches: PathBuf,
    target: String,
    brand: String,
    apply: bool,
}

fn parse_args() -> Args {
    dotenvy::dotenv().ok();
    let mut a = Args {
        chart: "data/silky-color-chart.csv".into(),
        swatches: PathBuf::new(),
        target: std::env::var("DATABASE_URL").unwrap_or_default(),
        brand: "Studio Marcela".into(),
        apply: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--chart" => a.chart = it.next().expect("--chart value"),
            "--swatches" => a.swatches = PathBuf::from(it.next().expect("--swatches value")),
            "--target" => a.target = it.next().expect("--target value"),
            "--brand" => a.brand = it.next().expect("--brand value"),
            "--apply" => a.apply = true,
            other => panic!("unknown argument: {other}"),
        }
    }
    if a.swatches.as_os_str().is_empty() {
        panic!("--swatches <dir> is required");
    }
    if a.target.is_empty() {
        panic!("no target database: set DATABASE_URL or pass --target");
    }
    a
}

struct Shade {
    code: String,
    aliases: Vec<String>,
    product_name: String,
    name_hr: String,
    swatch_file: String,
}

#[derive(sqlx::FromRow)]
struct DbColor {
    id: i64,
    name: String,
    active: bool,
    deleted: bool,
}

fn norm(code: &str) -> String {
    code.trim().to_uppercase()
}

/// Most frequent value in a list (ties broken arbitrarily).
fn modal<T: Clone + Eq + std::hash::Hash>(values: impl Iterator<Item = T>) -> Option<T> {
    let mut counts: HashMap<T, usize> = HashMap::new();
    for v in values {
        *counts.entry(v).or_default() += 1;
    }
    counts.into_iter().max_by_key(|(_, c)| *c).map(|(v, _)| v)
}

async fn upsert_image(
    tx: &mut Transaction<'_, Postgres>,
    pid: i64,
    thumb: &[u8],
    large: &[u8],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO product_images (product_id, thumb, large, content_type)
         VALUES ($1, $2, $3, 'image/jpeg')
         ON CONFLICT (product_id)
         DO UPDATE SET thumb = $2, large = $3, content_type = 'image/jpeg', updated_at = now()",
    )
    .bind(pid)
    .bind(thumb)
    .bind(large)
    .execute(&mut **tx)
    .await
    .map(|_| ())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args();
    let pool = PgPoolOptions::new().max_connections(4).connect(&args.target).await?;

    let (brand_id,): (i64,) = sqlx::query_as("SELECT id FROM brands WHERE name = $1")
        .bind(&args.brand)
        .fetch_optional(&pool)
        .await?
        .ok_or(format!("brand '{}' not found", args.brand))?;
    println!("brand: {} (id {brand_id});  mode: {}", args.brand, if args.apply { "APPLY" } else { "dry run" });

    // ---- chart ----
    let mut shades = Vec::new();
    let mut rdr = csv::Reader::from_path(&args.chart)?;
    for rec in rdr.records() {
        let rec = rec?;
        shades.push(Shade {
            code: rec[0].to_string(),
            aliases: rec[1].split('|').filter(|s| !s.is_empty()).map(str::to_string).collect(),
            product_name: rec[2].to_string(),
            name_hr: rec[3].to_string(),
            swatch_file: rec[9].to_string(),
        });
    }
    let mut index: HashMap<String, usize> = HashMap::new();
    for (i, s) in shades.iter().enumerate() {
        index.insert(norm(&s.code), i);
        for a in &s.aliases {
            index.insert(norm(a), i);
        }
    }
    println!("chart: {} shades", shades.len());

    // ---- current DB colors ----
    let colors: Vec<DbColor> = sqlx::query_as(
        "SELECT id, name, active, deleted_at IS NOT NULL AS deleted
         FROM products WHERE brand_id = $1 AND name LIKE 'Silky Color _% 100ml'",
    )
    .bind(brand_id)
    .fetch_all(&pool)
    .await?;

    let mut matched: Vec<(usize, DbColor)> = Vec::new(); // (shade idx, product)
    let mut extras: Vec<DbColor> = Vec::new();
    for c in colors {
        let code = c
            .name
            .strip_prefix("Silky Color ")
            .and_then(|r| r.strip_suffix(" 100ml"))
            .unwrap_or("")
            .to_string();
        match index.get(&norm(&code)) {
            Some(&i) if !c.deleted => matched.push((i, c)),
            Some(_) => println!("  soft-deleted, skipping: {}", c.name),
            None if c.deleted => {} // already gone, nothing to do
            None => extras.push(c),
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (i, c) in &matched {
        if !seen.insert(*i) {
            println!("  WARNING: duplicate products for chart code {}: {}", shades[*i].code, c.name);
        }
    }
    let missing: Vec<usize> =
        (0..shades.len()).filter(|i| !seen.contains(i)).collect();

    // ---- template = modal setup of the existing (matched) color products ----
    let ids: Vec<i64> = matched.iter().map(|(_, c)| c.id).collect();
    if ids.is_empty() {
        return Err("no existing chart products matched — refusing to invent a template".into());
    }
    #[derive(sqlx::FromRow, Clone, PartialEq, Eq, Hash)]
    struct Tpl {
        category_id: Option<i64>,
        price: Decimal,
        vat_rate: Decimal,
        purpose: String,
        unit: String,
        kpd: String,
        icon: String,
        purchase_price: Option<Decimal>,
    }
    let tpls: Vec<Tpl> = sqlx::query_as(
        "SELECT category_id, price, vat_rate, purpose, unit, kpd, icon, purchase_price
         FROM products WHERE id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&pool)
    .await?;
    let tpl = modal(tpls.into_iter()).unwrap();
    println!(
        "template: price {} / VAT {} / category {:?} / unit {} / purpose {}",
        tpl.price, tpl.vat_rate, tpl.category_id, tpl.unit, tpl.purpose
    );

    // Per-pricelist modal price (NULL = follow base price).
    let plp: Vec<(i64, Option<Decimal>)> = sqlx::query_as(
        "SELECT price_list_id, price FROM price_list_items WHERE product_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&pool)
    .await?;
    let mut by_list: HashMap<i64, Vec<Option<Decimal>>> = HashMap::new();
    for (l, p) in plp {
        by_list.entry(l).or_default().push(p);
    }
    let all_lists: Vec<(i64,)> =
        sqlx::query_as("SELECT id FROM price_lists WHERE brand_id = $1").bind(brand_id).fetch_all(&pool).await?;
    let list_prices: Vec<(i64, Option<Decimal>)> = all_lists
        .iter()
        .map(|l| (l.0, by_list.get(&l.0).and_then(|v| modal(v.iter().cloned())).flatten()))
        .collect();
    println!("pricelist template: {list_prices:?}");

    // Offices where at least half of the existing colors are assigned.
    let offs: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT office_id, count(*) FROM office_products WHERE product_id = ANY($1) GROUP BY 1",
    )
    .bind(&ids)
    .fetch_all(&pool)
    .await?;
    let offices: Vec<i64> =
        offs.iter().filter(|(_, n)| *n * 2 >= ids.len() as i64).map(|(o, _)| *o).collect();
    println!("office template: {offices:?}");

    // ---- apply ----
    let mut tx = pool.begin().await?;
    let mut n_img = 0usize;

    for c in &extras {
        if c.active {
            println!("  deactivate: {}", c.name);
            sqlx::query("UPDATE products SET active = false WHERE id = $1")
                .bind(c.id)
                .execute(&mut *tx)
                .await?;
        }
    }

    for (i, c) in &matched {
        if !c.active {
            println!("  reactivate: {}", c.name);
            sqlx::query("UPDATE products SET active = true WHERE id = $1")
                .bind(c.id)
                .execute(&mut *tx)
                .await?;
        }
        let (thumb, large) = imgenc::encode_pair(&args.swatches.join(&shades[*i].swatch_file))?;
        upsert_image(&mut tx, c.id, &thumb, &large).await?;
        n_img += 1;
    }

    for &i in &missing {
        let s = &shades[i];
        println!("  insert: {}  ({})", s.product_name, s.name_hr);
        let (pid,): (i64,) = sqlx::query_as(
            "INSERT INTO products (brand_id, category_id, name, price, vat_rate, is_service,
                                   kpd, unit, purpose, icon, purchase_price)
             VALUES ($1,$2,$3,$4,$5,false,$6,$7,$8,$9,$10) RETURNING id",
        )
        .bind(brand_id)
        .bind(tpl.category_id)
        .bind(&s.product_name)
        .bind(tpl.price)
        .bind(tpl.vat_rate)
        .bind(&tpl.kpd)
        .bind(&tpl.unit)
        .bind(&tpl.purpose)
        .bind(&tpl.icon)
        .bind(tpl.purchase_price)
        .fetch_one(&mut *tx)
        .await?;
        for (list, price) in &list_prices {
            sqlx::query(
                "INSERT INTO price_list_items (price_list_id, product_id, price) VALUES ($1,$2,$3)
                 ON CONFLICT DO NOTHING",
            )
            .bind(list)
            .bind(pid)
            .bind(price)
            .execute(&mut *tx)
            .await?;
        }
        for office in &offices {
            sqlx::query(
                "INSERT INTO office_products (office_id, product_id, stock) VALUES ($1,$2,0)
                 ON CONFLICT DO NOTHING",
            )
            .bind(office)
            .bind(pid)
            .execute(&mut *tx)
            .await?;
        }
        let (thumb, large) = imgenc::encode_pair(&args.swatches.join(&s.swatch_file))?;
        upsert_image(&mut tx, pid, &thumb, &large).await?;
        n_img += 1;
    }

    if args.apply {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }

    println!(
        "\nsummary: {} chart shades | {} matched | {} inserted | {} deactivated | {} swatch images {}",
        shades.len(),
        matched.len(),
        missing.len(),
        extras.iter().filter(|c| c.active).count(),
        n_img,
        if args.apply { "written" } else { "planned (dry run — nothing written)" },
    );
    Ok(())
}
