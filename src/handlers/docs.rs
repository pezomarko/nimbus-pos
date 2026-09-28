//! Robni dokumenti: primka (ulaz od dobavljača), otpremnica (isporuka drugoj
//! pravnoj osobi), međuskladišnica (prijenos unutar iste tvrtke) i inventura.
//! Svaki dokument ima HTML prikaz, PDF A4 i termalni (80 mm) ispis.
//! Ovdje žive i inventura (popis robe) te knjiga popisa robe.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
// axum_extra Form: inventura submits parallel per-product arrays.
use axum_extra::extract::Form;
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;
use sqlx::{Postgres, Transaction};

use crate::auth::Session;
use crate::domain::{eur, round2};
use crate::error::{AppError, AppResult};
use crate::AppState;

pub fn kind_prefix(kind: &str) -> &'static str {
    match kind {
        "primka" => "PRI",
        "otpremnica" => "OTP",
        "medjuskladisnica" => "MSK",
        "inventura" => "INV",
        "poklon_bon" => "PB",
        "namira" => "NAM",
        _ => "DOK",
    }
}

pub fn kind_hr(kind: &str) -> &'static str {
    match kind {
        "primka" => "Primka",
        "otpremnica" => "Otpremnica",
        "medjuskladisnica" => "Međuskladišnica",
        "inventura" => "Inventura",
        "poklon_bon" => "Poklon bon",
        "namira" => "Obračun namire",
        _ => "Dokument",
    }
}

pub struct DocItemInput {
    pub product_id: Option<i64>,
    pub name: String,
    pub unit: String,
    pub quantity: Decimal,
    pub unit_cost: Option<Decimal>,  // net (nabavna)
    pub unit_price: Option<Decimal>, // gross retail at destination
    pub vat_rate: Option<Decimal>,
    pub expected_qty: Option<Decimal>, // inventura only
}

pub struct NewDoc<'a> {
    pub kind: &'a str,
    pub company_id: i64,
    pub from_office_id: Option<i64>,
    pub to_office_id: Option<i64>,
    pub supplier_id: Option<i64>,
    pub order_id: Option<i64>,
    pub invoice_id: Option<i64>,
    pub note: &'a str,
    pub created_by: i64,
}

/// Create a numbered document with items inside the caller's transaction.
/// Numbering: atomic per company / kind / year (like invoice numbers).
pub async fn create_doc(
    tx: &mut Transaction<'_, Postgres>,
    d: NewDoc<'_>,
    items: &[DocItemInput],
) -> AppResult<(i64, String)> {
    let year: i32 = chrono::Utc::now().with_timezone(&Zagreb).format("%Y").to_string().parse().unwrap_or(2026);
    let (number,): (i32,) = sqlx::query_as(
        "INSERT INTO document_counters (company_id, kind, year, last_number) VALUES ($1, $2, $3, 1)
         ON CONFLICT (company_id, kind, year)
         DO UPDATE SET last_number = document_counters.last_number + 1
         RETURNING last_number",
    )
    .bind(d.company_id)
    .bind(d.kind)
    .bind(year)
    .fetch_one(&mut **tx)
    .await?;
    let display_number = format!("{}-{}/{}", kind_prefix(d.kind), number, year);
    let (doc_id,): (i64,) = sqlx::query_as(
        "INSERT INTO stock_docs (kind, number, year, display_number, company_id, from_office_id,
                                 to_office_id, supplier_id, order_id, invoice_id, note, created_by)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) RETURNING id",
    )
    .bind(d.kind)
    .bind(number)
    .bind(year)
    .bind(&display_number)
    .bind(d.company_id)
    .bind(d.from_office_id)
    .bind(d.to_office_id)
    .bind(d.supplier_id)
    .bind(d.order_id)
    .bind(d.invoice_id)
    .bind(d.note)
    .bind(d.created_by)
    .fetch_one(&mut **tx)
    .await?;
    for i in items {
        sqlx::query(
            "INSERT INTO stock_doc_items (doc_id, product_id, name, unit, quantity, unit_cost,
                                          unit_price, vat_rate, expected_qty)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(doc_id)
        .bind(i.product_id)
        .bind(&i.name)
        .bind(&i.unit)
        .bind(i.quantity)
        .bind(i.unit_cost)
        .bind(i.unit_price)
        .bind(i.vat_rate)
        .bind(i.expected_qty)
        .execute(&mut **tx)
        .await?;
    }
    Ok((doc_id, display_number))
}

// ---------- loading ----------

pub struct DocItemRow {
    pub name: String,
    pub unit: String,
    pub qty: String,
    pub expected: String,   // inventura; "" otherwise
    pub unit_cost: String,  // "" when absent
    pub total_cost: String,
    pub unit_price: String,
    pub total_price: String,
}

pub struct DocData {
    pub id: i64,
    pub kind: String,
    pub kind_label: &'static str,
    pub display_number: String,
    pub company: String,
    pub company_addr: String,
    pub company_oib: String,
    pub from_office: String,
    pub to_office: String,
    pub supplier: String,
    pub order_id: Option<i64>,
    pub invoice: Option<(i64, String)>,
    pub note: String,
    pub created: String,
    pub created_by: String,
    pub items: Vec<DocItemRow>,
    pub total_cost: String,   // "" when no costs recorded
    pub total_price: String,  // "" when no retail values recorded
    pub is_inventura: bool,
}

pub async fn load_doc(state: &AppState, brand_id: i64, id: i64) -> AppResult<DocData> {
    let head: Option<(String, String, String, String, String, Option<String>, Option<String>, Option<String>, Option<i64>, Option<i64>, String, chrono::DateTime<chrono::Utc>, Option<String>)> =
        sqlx::query_as(
            "SELECT d.kind, d.display_number, c.name, c.address || ', ' || c.city, c.oib,
                    fo.name, t.name, sup.name, d.order_id, d.invoice_id, d.note, d.created_at,
                    u.display_name
             FROM stock_docs d
             JOIN companies c ON c.id = d.company_id
             LEFT JOIN offices fo ON fo.id = d.from_office_id
             LEFT JOIN offices t ON t.id = d.to_office_id
             LEFT JOIN suppliers sup ON sup.id = d.supplier_id
             LEFT JOIN users u ON u.id = d.created_by
             WHERE d.id = $1 AND c.brand_id = $2",
        )
        .bind(id)
        .bind(brand_id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((kind, num, cname, caddr, coib, from_o, to_o, sup, order_id, invoice_id, note, created, by)) = head
    else {
        return Err(AppError::NotFound);
    };

    let invoice = match invoice_id {
        Some(iid) => sqlx::query_as::<_, (String,)>("SELECT display_number FROM invoices WHERE id = $1")
            .bind(iid)
            .fetch_optional(&state.pool)
            .await?
            .map(|(n,)| (iid, n)),
        None => None,
    };

    let raw: Vec<(String, String, Decimal, Option<Decimal>, Option<Decimal>, Option<Decimal>)> =
        sqlx::query_as(
            "SELECT name, unit, quantity, unit_cost, unit_price, expected_qty
             FROM stock_doc_items WHERE doc_id = $1 ORDER BY id",
        )
        .bind(id)
        .fetch_all(&state.pool)
        .await?;

    let mut total_cost = Decimal::ZERO;
    let mut total_price = Decimal::ZERO;
    let (mut any_cost, mut any_price) = (false, false);
    let items = raw
        .into_iter()
        .map(|(name, unit, qty, cost, price, expected)| {
            let line_cost = cost.map(|c| round2(c * qty));
            let line_price = price.map(|p| round2(p * qty));
            if let Some(c) = line_cost {
                total_cost += c;
                any_cost = true;
            }
            if let Some(p) = line_price {
                total_price += p;
                any_price = true;
            }
            DocItemRow {
                name,
                unit,
                qty: qty.normalize().to_string(),
                expected: expected.map(|e| e.normalize().to_string()).unwrap_or_default(),
                unit_cost: cost.map(eur).unwrap_or_default(),
                total_cost: line_cost.map(eur).unwrap_or_default(),
                unit_price: price.map(eur).unwrap_or_default(),
                total_price: line_price.map(eur).unwrap_or_default(),
            }
        })
        .collect();

    Ok(DocData {
        id,
        kind_label: kind_hr(&kind),
        is_inventura: kind == "inventura",
        kind,
        display_number: num,
        company: cname,
        company_addr: caddr,
        company_oib: coib.trim().to_string(),
        from_office: from_o.unwrap_or_default(),
        to_office: to_o.unwrap_or_default(),
        supplier: sup.unwrap_or_default(),
        order_id,
        invoice,
        note,
        created: created.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string(),
        created_by: by.unwrap_or_default(),
        items,
        total_cost: if any_cost { eur(total_cost) } else { String::new() },
        total_price: if any_price { eur(total_price) } else { String::new() },
    })
}

// ---------- list & detail pages ----------

#[derive(Template)]
#[template(path = "pages/docs.html")]
struct DocsPage {
    s: Session,
    active: &'static str,
    rows: Vec<(i64, String, &'static str, String, String, String)>, // id, number, kind, parties, created, value
    kind: String,
}

#[derive(Deserialize)]
pub struct DocsQuery {
    #[serde(default)]
    pub kind: String,
}

pub async fn list(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<DocsQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let kind = match q.kind.as_str() {
        "primka" | "otpremnica" | "medjuskladisnica" | "inventura" => q.kind.as_str(),
        _ => "",
    };
    let rows: Vec<(i64, String, String, Option<String>, Option<String>, Option<String>, chrono::DateTime<chrono::Utc>, Option<Decimal>)> =
        sqlx::query_as(
            "SELECT d.id, d.display_number, d.kind, fo.name, t.name, sup.name, d.created_at,
                    (SELECT SUM(quantity * COALESCE(unit_price, unit_cost, 0)) FROM stock_doc_items WHERE doc_id = d.id)
             FROM stock_docs d
             JOIN companies c ON c.id = d.company_id
             LEFT JOIN offices fo ON fo.id = d.from_office_id
             LEFT JOIN offices t ON t.id = d.to_office_id
             LEFT JOIN suppliers sup ON sup.id = d.supplier_id
             WHERE c.brand_id = $1 AND ($2 = '' OR d.kind = $2)
             ORDER BY d.id DESC LIMIT 200",
        )
        .bind(s.brand_id)
        .bind(kind)
        .fetch_all(&state.pool)
        .await?;
    let rows = rows
        .into_iter()
        .map(|(id, num, k, from_o, to_o, sup, at, value)| {
            let parties = match (from_o, to_o, sup) {
                (Some(f), Some(t), _) => format!("{f} → {t}"),
                (None, Some(t), Some(sp)) => format!("{sp} → {t}"),
                (None, Some(t), None) => t,
                (Some(f), None, _) => f,
                _ => String::new(),
            };
            (
                id,
                num,
                kind_hr(&k),
                parties,
                at.with_timezone(&Zagreb).format("%d.%m.%Y").to_string(),
                value.map(eur).unwrap_or_default(),
            )
        })
        .collect();
    super::html(DocsPage { s, active: "docs", rows, kind: kind.to_string() })
}

#[derive(Template)]
#[template(path = "pages/doc_detail.html")]
struct DocDetailPage {
    s: Session,
    active: &'static str,
    d: DocData,
}

pub async fn detail(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Html<String>> {
    let d = load_doc(&state, s.brand_id, id).await?;
    super::html(DocDetailPage { s, active: "docs", d })
}

#[derive(Template)]
#[template(path = "pages/doc_print.html")]
struct DocPrintPage {
    d: DocData,
}

/// A4 HTML print view (browser print; the PDF endpoint serves the same data).
pub async fn print_view(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Html<String>> {
    let d = load_doc(&state, s.brand_id, id).await?;
    super::html(DocPrintPage { d })
}

// ---------- PDF / thermal ----------

fn doc_meta(d: &DocData) -> Vec<(String, String)> {
    let mut meta = vec![("Datum".to_string(), d.created.clone())];
    if !d.supplier.is_empty() {
        meta.push(("Dobavljač".into(), d.supplier.clone()));
    }
    if !d.from_office.is_empty() {
        meta.push(("Iz".into(), d.from_office.clone()));
    }
    if !d.to_office.is_empty() {
        meta.push(("Za".into(), d.to_office.clone()));
    }
    if let Some((_, num)) = &d.invoice {
        meta.push(("Račun".into(), num.clone()));
    }
    if let Some(oid) = d.order_id {
        meta.push(("Narudžba".into(), format!("#{oid}")));
    }
    if !d.created_by.is_empty() {
        meta.push(("Izradio".into(), d.created_by.clone()));
    }
    meta
}

pub fn build_pdf(d: &DocData) -> AppResult<Vec<u8>> {
    use crate::pdf::{Col, PdfDoc};
    let mut columns = vec![
        Col { header: "R.br.", weight: 2, right: false },
        Col { header: "Naziv", weight: 12, right: false },
        Col { header: "JM", weight: 2, right: false },
        Col { header: "Količina", weight: 3, right: true },
    ];
    let has_cost = d.items.iter().any(|i| !i.unit_cost.is_empty());
    let has_price = d.items.iter().any(|i| !i.unit_price.is_empty());
    if d.is_inventura {
        columns.push(Col { header: "Knjižno", weight: 3, right: true });
    }
    if has_cost {
        columns.push(Col { header: "Nab. cijena", weight: 3, right: true });
        columns.push(Col { header: "Nab. iznos", weight: 3, right: true });
    }
    if has_price {
        columns.push(Col { header: "MPC", weight: 3, right: true });
        columns.push(Col { header: "Iznos MPC", weight: 3, right: true });
    }
    let rows = d
        .items
        .iter()
        .enumerate()
        .map(|(i, it)| {
            let mut r = vec![format!("{}.", i + 1), it.name.clone(), it.unit.clone(), it.qty.clone()];
            if d.is_inventura {
                r.push(it.expected.clone());
            }
            if has_cost {
                r.push(it.unit_cost.clone());
                r.push(it.total_cost.clone());
            }
            if has_price {
                r.push(it.unit_price.clone());
                r.push(it.total_price.clone());
            }
            r
        })
        .collect();
    let mut totals = vec![];
    if !d.total_cost.is_empty() {
        totals.push(("Ukupno nabavno".to_string(), format!("{} €", d.total_cost)));
    }
    if !d.total_price.is_empty() {
        totals.push(("Ukupno po MPC".to_string(), format!("{} €", d.total_price)));
    }
    crate::pdf::render(&PdfDoc {
        title: format!("{} {}", d.kind_label, d.display_number),
        issuer: vec![d.company.clone(), d.company_addr.clone(), format!("OIB: {}", d.company_oib)],
        meta: doc_meta(d),
        columns,
        rows,
        totals,
        note: d.note.clone(),
        signatures: vec!["Izdao", "Primio"],
        ..Default::default()
    })
}

pub async fn pdf(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    let d = load_doc(&state, s.brand_id, id).await?;
    let bytes = build_pdf(&d)?;
    Ok(crate::pdf::response(&format!("{}.pdf", d.display_number.replace('/', "-")), bytes))
}

fn build_thermal(d: &DocData) -> crate::escpos::SimpleDoc {
    crate::escpos::SimpleDoc {
        title: format!("{} {}", d.kind_label.to_uppercase(), d.display_number),
        header: vec![d.company.clone(), d.company_addr.clone(), format!("OIB: {}", d.company_oib)],
        meta: doc_meta(d).into_iter().collect(),
        items: d
            .items
            .iter()
            .map(|i| {
                let detail = if d.is_inventura {
                    format!("{} {} (knjizno {})", i.qty, i.unit, i.expected)
                } else if !i.unit_price.is_empty() {
                    format!("{} {} x {}", i.qty, i.unit, i.unit_price)
                } else if !i.unit_cost.is_empty() {
                    format!("{} {} x {}", i.qty, i.unit, i.unit_cost)
                } else {
                    format!("{} {}", i.qty, i.unit)
                };
                let value = if !i.total_price.is_empty() {
                    i.total_price.clone()
                } else {
                    i.total_cost.clone()
                };
                (i.name.clone(), detail, value)
            })
            .collect(),
        totals: {
            let mut t = vec![];
            if !d.total_cost.is_empty() {
                t.push(("Ukupno nabavno".to_string(), d.total_cost.clone()));
            }
            if !d.total_price.is_empty() {
                t.push(("Ukupno MPC".to_string(), d.total_price.clone()));
            }
            t
        },
        footer: d.note.clone(),
    }
}

pub async fn escpos(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    let d = load_doc(&state, s.brand_id, id).await?;
    let cfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let bytes = crate::escpos::simple_doc_bytes(&build_thermal(&d), &cfg);
    use axum::http::header;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response())
}

pub async fn thermal_print(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
) -> AppResult<impl IntoResponse> {
    let d = load_doc(&state, s.brand_id, id).await?;
    let cfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let bytes = crate::escpos::simple_doc_bytes(&build_thermal(&d), &cfg);
    super::print::deliver(&state, &cfg, &format!("{} {}", d.kind_label, d.display_number), bytes).await?;
    Ok((super::toast("Dokument poslan na pisač."), Html(String::new())))
}

// ---------- inventura (stock count) ----------

#[derive(Template)]
#[template(path = "pages/inventura.html")]
struct InventuraPage {
    s: Session,
    active: &'static str,
    rows: Vec<InvRow>,
    groups: Vec<InvGroup>,
    n_retail: usize,
    n_salon: usize,
}

/// One countable article of the current office. `label` is what the picture
/// slot shows when there is no photo: the shade code for Silky Color tubes
/// (staff know "7.33" better than the row name), initials otherwise.
pub struct InvRow {
    pub id: i64,
    pub name: String,
    pub sku: String,
    pub unit: String,
    pub book: String,
    pub img_v: Option<i64>,
    pub label: String,
    /// Shade code of a Silky Color tube ("7.13", "900", "anti-yellow") — the
    /// key the quick-entry field resolves first; empty for other articles.
    pub code: String,
    pub barcode: String,
    /// Learned carton codes (product_codes.kind = 'box'), comma-separated.
    pub boxes: String,
    /// Learned extra piece codes (kind = 'unit'), comma-separated.
    pub units: String,
    /// Pieces per supplier carton (products.box_qty); 0 = unknown, no "+kutija".
    pub box_qty: i32,
    pub group_id: i64,
    pub group: String,
    pub color: String,
    pub search: String, // lower-cased name + sku + barcode
    /// "retail" (take-home, priced in the magazine/web shop) or "salon"
    /// (professional: colour tubes, hidrogen, 1000 ml) — the two tabs.
    pub scope: &'static str,
    /// Group changed from the previous row → the list prints a section label.
    pub sec: bool,
}

pub struct InvGroup {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub n_retail: usize,
    pub n_salon: usize,
}

fn inv_label(name: &str) -> String {
    let n = name.trim();
    if let Some(rest) = n.strip_prefix("Silky Color ") {
        let code = rest.split_whitespace().next().unwrap_or("");
        if !code.is_empty() {
            return code.to_string();
        }
    }
    let mut it = n.split_whitespace().filter(|w| w.chars().any(|c| c.is_alphanumeric()));
    let mut out = String::new();
    for w in it.by_ref().take(2) {
        if let Some(c) = w.chars().next() {
            out.extend(c.to_uppercase());
        }
    }
    out
}

/// Popis robe: every active retail article of the office with its picture,
/// grouped like the till. Open to everyone who sells (the salon logins are
/// cashiers) — the count itself is fully audited (movement per difference
/// with the user, plus the archived Inventura document).
pub async fn inventura_page(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_manage_catalog())?;
    // Salons walk their shelves by category (group order, then the till order).
    // The central warehouse walks the supplier's PO form: every article's
    // sort_key is its line on that form, so the list is flat in PO order and
    // the categories interleave exactly as the form does.
    let (warehouse,): (bool,) = sqlx::query_as("SELECT is_warehouse FROM offices WHERE id = $1")
        .bind(s.office_id)
        .fetch_one(&state.pool)
        .await?;
    let order = if warehouse { "p.sort_key, p.name" } else { "COALESCE(g.sort_key, 999), p.sort_key, p.name" };
    #[allow(clippy::type_complexity)]
    let rows: Vec<(i64, String, String, String, Decimal, Option<i64>, Option<i64>, Option<String>, Option<String>, Option<String>, String, Option<i32>)> = sqlx::query_as(&format!(
        "SELECT p.id, p.name, p.sku, p.unit, op.stock,
                extract(epoch FROM pi.updated_at)::bigint,
                g.id, g.name, g.color, p.barcode, p.purpose, p.box_qty
         FROM office_products op
         JOIN products p ON p.id = op.product_id
         LEFT JOIN product_images pi ON pi.product_id = p.id
         LEFT JOIN product_groups g ON g.id = p.group_id
         WHERE op.office_id = $1 AND op.active AND p.active AND p.deleted_at IS NULL AND NOT p.is_service
         ORDER BY {order}"
    ))
    .bind(s.office_id)
    .fetch_all(&state.pool)
    .await?;
    // Learned scan codes of the brand: carton QR/barcodes and extra piece codes.
    let codes: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT product_id, kind, code FROM product_codes WHERE brand_id = $1 ORDER BY id")
            .bind(s.brand_id)
            .fetch_all(&state.pool)
            .await?;
    let mut code_map: std::collections::HashMap<i64, (Vec<String>, Vec<String>)> = std::collections::HashMap::new();
    for (pid, kind, code) in codes {
        let e = code_map.entry(pid).or_default();
        if kind == "box" { e.0.push(code) } else { e.1.push(code) }
    }
    let mut groups: Vec<InvGroup> = vec![];
    let (mut n_retail, mut n_salon) = (0usize, 0usize);
    let mut last_group: Option<i64> = None;
    let rows: Vec<InvRow> = rows
        .into_iter()
        .map(|(id, name, sku, unit, stock, img_v, gid, gname, gcolor, barcode, purpose, box_qty)| {
            let group_id = gid.unwrap_or(0);
            let group = gname.unwrap_or_else(|| "Ostalo".into());
            let color = gcolor.unwrap_or_else(|| "slate".into());
            let scope = if purpose == "salon" { "salon" } else { "retail" };
            if scope == "salon" {
                n_salon += 1;
            } else {
                n_retail += 1;
            }
            let g = match groups.iter_mut().position(|g| g.id == group_id) {
                Some(i) => &mut groups[i],
                None => {
                    groups.push(InvGroup { id: group_id, name: group.clone(), color: color.clone(), n_retail: 0, n_salon: 0 });
                    groups.last_mut().expect("just pushed")
                }
            };
            if scope == "salon" {
                g.n_salon += 1;
            } else {
                g.n_retail += 1;
            }
            let sec = last_group != Some(group_id);
            last_group = Some(group_id);
            let barcode = barcode.unwrap_or_default();
            let (boxes, units) = code_map.remove(&id).map(|(b, u)| (b.join(","), u.join(","))).unwrap_or_default();
            let code = if name.trim().starts_with("Silky Color ") { inv_label(&name).to_lowercase() } else { String::new() };
            InvRow {
                scope,
                sec,
                label: inv_label(&name),
                code,
                search: format!("{} {} {} {}", name, sku, barcode, units).to_lowercase(),
                barcode,
                boxes,
                units,
                box_qty: box_qty.unwrap_or(0),
                id,
                name,
                sku,
                unit,
                book: stock.normalize().to_string(),
                img_v,
                group_id,
                group,
                color,
            }
        })
        .collect();
    super::html(InventuraPage { s, active: "inventory", rows, groups, n_retail, n_salon })
}

#[derive(Deserialize)]
pub struct InventuraForm {
    /// Parallel arrays: product id + counted qty ("" = not counted, skip).
    #[serde(default)]
    pub cp: Vec<i64>,
    #[serde(default)]
    pub cq: Vec<String>,
    #[serde(default)]
    pub note: String,
    /// "1" = retail (take-home) articles left empty count as 0 — a full count
    /// of the shelf. Professional stock has its own switch so a salon can
    /// close a sales-only count without zeroing 150 colour tubes.
    #[serde(default)]
    pub zero_retail: String,
    #[serde(default)]
    pub zero_salon: String,
}

pub async fn inventura_commit(
    State(state): State<AppState>,
    s: Session,
    Form(f): Form<InventuraForm>,
) -> AppResult<impl IntoResponse> {
    s.require(s.role.can_sell() || s.role.can_manage_catalog())?;
    if f.cp.len() != f.cq.len() {
        return Err(AppError::Bad("Neispravan obrazac inventure.".into()));
    }
    let zero_retail = f.zero_retail == "1";
    let zero_salon = f.zero_salon == "1";
    let mut items = vec![];
    let mut changes: Vec<(i64, Decimal, Decimal)> = vec![]; // product, delta, counted
    let mut tx = state.pool.begin().await?;
    for (pid, raw) in f.cp.iter().zip(f.cq.iter()) {
        let raw = raw.trim();
        let row: Option<(String, String, Decimal, Decimal, Decimal, String)> = sqlx::query_as(
            "SELECT p.name, p.unit, p.vat_rate, op.stock, COALESCE(pli.price, p.price), p.purpose
             FROM office_products op
             JOIN products p ON p.id = op.product_id
             JOIN offices o ON o.id = op.office_id
             LEFT JOIN office_price_items pli ON pli.office_id = o.id AND pli.product_id = p.id
             WHERE op.office_id = $1 AND op.product_id = $2 AND op.active AND NOT p.is_service
             FOR UPDATE OF op",
        )
        .bind(s.office_id)
        .bind(pid)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((name, unit, vat, book, retail, purpose)) = row else { continue };
        let counted: Decimal = if raw.is_empty() {
            let zero = if purpose == "salon" { zero_salon } else { zero_retail };
            if !zero {
                continue;
            }
            Decimal::ZERO
        } else {
            raw.replace(',', ".")
                .parse()
                .map_err(|_| AppError::Bad(format!("Neispravna količina: {raw}")))?
        };
        if counted < Decimal::ZERO {
            return Err(AppError::Bad("Popisana količina ne može biti negativna.".into()));
        }
        let delta = counted - book;
        if !delta.is_zero() {
            changes.push((*pid, delta, counted));
        }
        items.push(DocItemInput {
            product_id: Some(*pid),
            name,
            unit,
            quantity: counted,
            unit_cost: None,
            unit_price: Some(retail),
            vat_rate: Some(vat),
            expected_qty: Some(book),
        });
    }
    if items.is_empty() {
        return Err(AppError::Bad("Nijedna količina nije unesena.".into()));
    }
    let (doc_id, number) = create_doc(
        &mut tx,
        NewDoc {
            kind: "inventura",
            company_id: s.company_id,
            from_office_id: None,
            to_office_id: Some(s.office_id),
            supplier_id: None,
            order_id: None,
            invoice_id: None,
            note: f.note.trim(),
            created_by: s.sub,
        },
        &items,
    )
    .await?;
    // Differences are booked only after the document exists, so every
    // movement in the ledger names the Inventura it came from.
    let note = format!("Inventura {number}");
    for (pid, delta, counted) in changes {
        sqlx::query("UPDATE office_products SET stock = $3 WHERE office_id = $1 AND product_id = $2")
            .bind(s.office_id)
            .bind(pid)
            .bind(counted)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO stock_movements (office_id, product_id, user_id, kind, qty, stock_after, note)
             VALUES ($1, $2, $3, 'inventory', $4, $5, $6)",
        )
        .bind(s.office_id)
        .bind(pid)
        .bind(s.sub)
        .bind(delta)
        .bind(counted)
        .bind(&note)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/docs/{doc_id}")))
}

// ---------- knjiga popisa robe ----------

pub struct KnjigaRow {
    pub date: String,
    pub document: String,
    pub debit: String,  // zaduženje (MPC)
    pub credit: String, // razduženje (MPC)
    pub saldo: String,
}

#[derive(Template)]
#[template(path = "pages/knjiga.html")]
struct KnjigaPage {
    s: Session,
    active: &'static str,
    from: String,
    to: String,
    rows: Vec<KnjigaRow>,
    total_debit: String,
    total_credit: String,
    saldo: String,
}

#[derive(Deserialize)]
pub struct KnjigaQuery {
    pub from: Option<String>,
    pub to: Option<String>,
}

/// Knjiga popisa o nabavi i prodaji robe (maloprodajna evidencija, Zakon o
/// trgovini): zaduženje po MPC iz robnih dokumenata, razduženje iz prodaje.
/// Saldo teče od početka evidencije (nema početnog stanja izvan sustava).
pub async fn knjiga(
    State(state): State<AppState>,
    s: Session,
    Query(q): Query<KnjigaQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_view_reports() || s.role.can_manage_catalog())?;
    let today = chrono::Utc::now().with_timezone(&Zagreb).date_naive();
    let from = q.from.filter(|v| !v.is_empty()).unwrap_or_else(|| format!("{}-01-01", today.format("%Y")));
    let to = q.to.filter(|v| !v.is_empty()).unwrap_or_else(|| today.to_string());

    // Zaduženja: robni dokumenti prema ovoj poslovnici (primka, međuskladišnica,
    // otpremnica prema nama) po MPC; inventura kao razlika popisano − knjižno.
    let debits: Vec<(chrono::DateTime<chrono::Utc>, String, String, Decimal)> = sqlx::query_as(
        "SELECT d.created_at, d.kind, d.display_number,
                SUM(CASE WHEN d.kind = 'inventura'
                         THEN (i.quantity - COALESCE(i.expected_qty, i.quantity)) * COALESCE(i.unit_price, 0)
                         ELSE i.quantity * COALESCE(i.unit_price, 0) END)
         FROM stock_docs d JOIN stock_doc_items i ON i.doc_id = d.id
         WHERE d.to_office_id = $1
         GROUP BY d.id ORDER BY d.id",
    )
    .bind(s.office_id)
    .fetch_all(&state.pool)
    .await?;

    // Razduženja: maloprodaja robe (bez usluga); storno je negativan pa se
    // sam netira.
    let credits: Vec<(chrono::DateTime<chrono::Utc>, String, Decimal)> = sqlx::query_as(
        "SELECT i.issued_at, i.display_number, SUM(ii.line_total)
         FROM invoices i
         JOIN invoice_items ii ON ii.invoice_id = i.id
         JOIN products p ON p.id = ii.product_id
         WHERE i.office_id = $1 AND NOT p.is_service
         GROUP BY i.id ORDER BY i.id",
    )
    .bind(s.office_id)
    .fetch_all(&state.pool)
    .await?;

    // Merge chronologically with a running saldo over the entire history.
    enum Entry {
        Debit(chrono::DateTime<chrono::Utc>, String, Decimal),
        Credit(chrono::DateTime<chrono::Utc>, String, Decimal),
    }
    let mut entries: Vec<Entry> = debits
        .into_iter()
        .map(|(at, kind, num, v)| Entry::Debit(at, format!("{} {}", kind_hr(&kind), num), v))
        .chain(credits.into_iter().map(|(at, num, v)| Entry::Credit(at, format!("Račun {num}"), v)))
        .collect();
    entries.sort_by_key(|e| match e {
        Entry::Debit(at, ..) | Entry::Credit(at, ..) => *at,
    });

    let from_date: chrono::NaiveDate = from.parse().map_err(|_| AppError::Bad("Neispravan datum.".into()))?;
    let to_date: chrono::NaiveDate = to.parse().map_err(|_| AppError::Bad("Neispravan datum.".into()))?;
    let mut saldo = Decimal::ZERO;
    let (mut total_debit, mut total_credit) = (Decimal::ZERO, Decimal::ZERO);
    let mut rows = vec![];
    for e in entries {
        let (at, doc, debit, credit) = match e {
            Entry::Debit(at, doc, v) => (at, doc, v, Decimal::ZERO),
            Entry::Credit(at, doc, v) => (at, doc, Decimal::ZERO, v),
        };
        saldo += debit - credit;
        let local = at.with_timezone(&Zagreb).date_naive();
        if local < from_date || local > to_date {
            continue;
        }
        total_debit += debit;
        total_credit += credit;
        rows.push(KnjigaRow {
            date: local.format("%d.%m.%Y").to_string(),
            document: doc,
            debit: if debit.is_zero() { String::new() } else { eur(debit) },
            credit: if credit.is_zero() { String::new() } else { eur(credit) },
            saldo: eur(saldo),
        });
    }

    super::html(KnjigaPage {
        s,
        active: "docs",
        from,
        to,
        rows,
        total_debit: eur(total_debit),
        total_credit: eur(total_credit),
        saldo: eur(saldo),
    })
}
