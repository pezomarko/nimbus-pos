//! Import product pictures from image directories into `product_images`,
//! driven by the reviewed mapping file `data/product-image-map.csv`
//! (columns: image_file, name_pattern, note).
//!
//! One image may serve several products (the pattern is a SQL ILIKE over
//! product names, and several rows may reference the same file). Rows with an
//! empty pattern are documented skips.
//!
//! Usage (dev DB comes from .env; add --apply to actually write):
//!   cargo run --release --bin import_product_images -- \
//!       --images /home/pezo/NetBeansProjects/studio-marcela-silky/silky-product-images/transparent \
//!       --images /opt/mgms/Products \
//!       [--map data/product-image-map.csv] \
//!       [--target postgres://…] [--brand "Studio Marcela"] [--apply]
//!
//! Directories are searched in the given order — put the freshest set first.
//! Re-runnable: existing pictures are overwritten (the mapping file is the
//! source of truth). Keep this tool for the production-port import.

#[path = "shared/imgenc.rs"]
mod imgenc;

use sqlx::postgres::PgPoolOptions;
use std::path::PathBuf;

struct Args {
    map: String,
    images: Vec<PathBuf>,
    target: String,
    brand: String,
    apply: bool,
}

fn parse_args() -> Args {
    dotenvy::dotenv().ok();
    let mut a = Args {
        map: "data/product-image-map.csv".into(),
        images: Vec::new(),
        target: std::env::var("DATABASE_URL").unwrap_or_default(),
        brand: "Studio Marcela".into(),
        apply: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--map" => a.map = it.next().expect("--map value"),
            "--images" => a.images.push(PathBuf::from(it.next().expect("--images value"))),
            "--target" => a.target = it.next().expect("--target value"),
            "--brand" => a.brand = it.next().expect("--brand value"),
            "--apply" => a.apply = true,
            other => panic!("unknown argument: {other}"),
        }
    }
    if a.images.is_empty() {
        panic!("at least one --images <dir> is required");
    }
    if a.target.is_empty() {
        panic!("no target database: set DATABASE_URL or pass --target");
    }
    a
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

    let mut rdr = csv::Reader::from_path(&args.map)?;
    let mut encoded: std::collections::HashMap<PathBuf, (Vec<u8>, Vec<u8>)> = Default::default();
    let mut missing_files = Vec::new();
    let mut empty_patterns = Vec::new();
    let mut products_hit = std::collections::HashSet::new();
    let mut tx = pool.begin().await?;

    for rec in rdr.records() {
        let rec = rec?;
        let (file, pattern) = (rec[0].trim().to_string(), rec[1].trim().to_string());
        if pattern.is_empty() {
            continue; // documented skip
        }
        let Some(path) = args.images.iter().map(|d| d.join(&file)).find(|p| p.is_file()) else {
            missing_files.push(file);
            continue;
        };
        let matches: Vec<(i64, String)> = sqlx::query_as(
            "SELECT id, name FROM products
             WHERE brand_id = $1 AND name ILIKE $2 AND deleted_at IS NULL
             ORDER BY name",
        )
        .bind(brand_id)
        .bind(&pattern)
        .fetch_all(&mut *tx)
        .await?;
        if matches.is_empty() {
            empty_patterns.push(pattern.clone());
            continue;
        }
        let (thumb, large) = match encoded.entry(path.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(imgenc::encode_pair(&path)?),
        }
        .clone();
        for (pid, name) in &matches {
            println!("  {file}  ->  [{pid}] {name}");
            products_hit.insert(*pid);
            if args.apply {
                sqlx::query(
                    "INSERT INTO product_images (product_id, thumb, large, content_type)
                     VALUES ($1, $2, $3, 'image/jpeg')
                     ON CONFLICT (product_id)
                     DO UPDATE SET thumb = $2, large = $3, content_type = 'image/jpeg', updated_at = now()",
                )
                .bind(pid)
                .bind(&thumb)
                .bind(&large)
                .execute(&mut *tx)
                .await?;
            }
        }
    }

    if args.apply {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }

    println!("\n{} products {}", products_hit.len(), if args.apply { "updated" } else { "would be updated" });
    if !missing_files.is_empty() {
        println!("image files not found in any --images dir: {missing_files:?}");
    }
    if !empty_patterns.is_empty() {
        println!("patterns matching no product: {empty_patterns:?}");
    }
    Ok(())
}
