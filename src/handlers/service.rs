//! Reklamacije / servis: zaprimanje uređaja (fen, pegla…) od kupca u bilo
//! kojem salonu brenda, bez obzira koja je tvrtka uređaj prodala. Kupac dobiva
//! potpisanu „Potvrdu o primitku reklamacije” (termalni ispis u dva primjerka
//! ili PDF A4); zapis ostaje otvoren dok se ne upiše ishod.

use askama::Template;
use axum::extract::{Path, State};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use chrono_tz::Europe::Zagreb;
use serde::Deserialize;

use crate::auth::Session;
use crate::error::{AppError, AppResult};
use crate::escpos::{Align, Doc, PrinterCfg};
use crate::AppState;

const SWAP_OUTCOME: &str = "Zamijenjeno novim uređajem pri primitku";
const TEXT_SWAPPED: &str = "Kupcu je pri primitku izdan novi uređaj iste vrste. Neispravni uređaj ostaje prodavatelju.";
const TEXT_TAKEN: &str = "Uređaj je zaprimljen radi reklamacije. Pisani odgovor na reklamaciju dajemo u roku od 15 dana od primitka.";
const TEXT_LAW: &str = "Prodavatelj odgovara za materijalne nedostatke 2 godine od kupnje. Sačuvajte račun kao dokaz kupnje.";

pub struct Ticket {
    pub id: i64,
    pub display_number: String,
    pub company: String,
    pub company_addr: String,
    pub company_oib: String,
    pub office: String,
    pub created: String,
    pub created_by: String,
    pub product_name: String,
    pub serial_no: String,
    pub receipt_ref: String,
    pub purchased_on: String,
    pub customer_name: String,
    pub customer_phone: String,
    pub customer_email: String,
    pub fault: String,
    pub condition: String,
    pub swapped: bool,
    pub open: bool,
    pub outcome: String,
    pub closed: String,
    pub closed_by: String,
}

impl Ticket {
    fn statement(&self) -> &'static str {
        if self.swapped { TEXT_SWAPPED } else { TEXT_TAKEN }
    }
}

#[derive(sqlx::FromRow)]
struct TicketRow {
    id: i64,
    display_number: String,
    company: String,
    company_addr: String,
    company_oib: String,
    office: String,
    created_at: chrono::DateTime<chrono::Utc>,
    created_by: Option<String>,
    product_name: String,
    serial_no: String,
    receipt_ref: String,
    purchased_on: Option<chrono::NaiveDate>,
    customer_name: String,
    customer_phone: String,
    customer_email: String,
    fault: String,
    condition: String,
    swapped: bool,
    status: String,
    outcome: String,
    closed_at: Option<chrono::DateTime<chrono::Utc>>,
    closed_by: Option<String>,
}

async fn load(state: &AppState, brand_id: i64, id: i64) -> AppResult<Ticket> {
    let r: Option<TicketRow> = sqlx::query_as(
        "SELECT t.id, t.display_number, c.name AS company, c.address || ', ' || c.city AS company_addr,
                c.oib AS company_oib, o.name AS office, t.created_at, u.display_name AS created_by,
                t.product_name, t.serial_no, t.receipt_ref, t.purchased_on, t.customer_name,
                t.customer_phone, t.customer_email, t.fault, t.condition, t.swapped, t.status,
                t.outcome, t.closed_at, cu.display_name AS closed_by
         FROM service_tickets t
         JOIN companies c ON c.id = t.company_id
         JOIN offices o ON o.id = t.office_id
         LEFT JOIN users u ON u.id = t.created_by
         LEFT JOIN users cu ON cu.id = t.closed_by
         WHERE t.id = $1 AND t.brand_id = $2",
    )
    .bind(id)
    .bind(brand_id)
    .fetch_optional(&state.pool)
    .await?;
    let r = r.ok_or(AppError::NotFound)?;
    let fmt = |t: chrono::DateTime<chrono::Utc>| t.with_timezone(&Zagreb).format("%d.%m.%Y %H:%M").to_string();
    Ok(Ticket {
        id: r.id,
        display_number: r.display_number,
        company: r.company,
        company_addr: r.company_addr,
        company_oib: r.company_oib.trim().to_string(),
        office: r.office,
        created: fmt(r.created_at),
        created_by: r.created_by.unwrap_or_default(),
        product_name: r.product_name,
        serial_no: r.serial_no,
        receipt_ref: r.receipt_ref,
        purchased_on: r.purchased_on.map(|d| d.format("%d.%m.%Y").to_string()).unwrap_or_default(),
        customer_name: r.customer_name,
        customer_phone: r.customer_phone,
        customer_email: r.customer_email,
        fault: r.fault,
        condition: r.condition,
        swapped: r.swapped,
        open: r.status == "open",
        outcome: r.outcome,
        closed: r.closed_at.map(fmt).unwrap_or_default(),
        closed_by: r.closed_by.unwrap_or_default(),
    })
}

// ---------- list + new ----------

pub struct ListRow {
    pub id: i64,
    pub number: String,
    pub created: String,
    pub office: String,
    pub product: String,
    pub customer: String,
    pub open: bool,
    pub outcome: String,
    /// Open longer than the 15-day answer deadline.
    pub late: bool,
}

#[derive(Template)]
#[template(path = "pages/service.html")]
struct ServicePage {
    s: Session,
    active: &'static str,
    rows: Vec<ListRow>,
    n_open: usize,
    /// Retail articles offered in the device field (free text is fine too).
    products: Vec<String>,
}

pub async fn list(State(state): State<AppState>, s: Session) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let raw: Vec<(i64, String, chrono::DateTime<chrono::Utc>, String, String, String, String, String)> = sqlx::query_as(
        "SELECT t.id, t.display_number, t.created_at, o.name, t.product_name, t.customer_name, t.status, t.outcome
         FROM service_tickets t JOIN offices o ON o.id = t.office_id
         WHERE t.brand_id = $1
         ORDER BY (t.status = 'open') DESC, t.id DESC LIMIT 300",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    let now = chrono::Utc::now();
    let rows: Vec<ListRow> = raw
        .into_iter()
        .map(|(id, number, at, office, product, customer, status, outcome)| {
            let open = status == "open";
            ListRow {
                id,
                number,
                created: at.with_timezone(&Zagreb).format("%d.%m.%Y").to_string(),
                office,
                product,
                customer,
                open,
                outcome,
                late: open && (now - at).num_days() >= 15,
            }
        })
        .collect();
    let products: Vec<(String,)> = sqlx::query_as(
        "SELECT p.name FROM products p JOIN product_groups g ON g.id = p.group_id
         WHERE p.brand_id = $1 AND g.name = 'Alati' AND NOT p.is_service AND p.active AND p.deleted_at IS NULL
         ORDER BY p.sort_key, p.name",
    )
    .bind(s.brand_id)
    .fetch_all(&state.pool)
    .await?;
    super::html(ServicePage {
        n_open: rows.iter().filter(|r| r.open).count(),
        rows,
        products: products.into_iter().map(|(n,)| n).collect(),
        s,
        active: "service",
    })
}

#[derive(Deserialize)]
pub struct NewForm {
    pub product_name: String,
    #[serde(default)]
    pub serial_no: String,
    #[serde(default)]
    pub receipt_ref: String,
    #[serde(default)]
    pub purchased_on: String,
    pub customer_name: String,
    #[serde(default)]
    pub customer_phone: String,
    #[serde(default)]
    pub customer_email: String,
    pub fault: String,
    #[serde(default)]
    pub condition: String,
    #[serde(default)]
    pub swapped: bool,
}

pub async fn create(State(state): State<AppState>, s: Session, Form(f): Form<NewForm>) -> AppResult<Response> {
    s.require(s.role.can_sell())?;
    let (product, customer, fault) = (f.product_name.trim(), f.customer_name.trim(), f.fault.trim());
    if product.is_empty() || customer.is_empty() || fault.is_empty() {
        return Err(AppError::Bad("Uređaj, kupac i opis kvara su obavezni.".into()));
    }
    let mut tx = state.pool.begin().await?;
    let year: i32 = chrono::Utc::now().with_timezone(&Zagreb).format("%Y").to_string().parse().unwrap_or(2026);
    let (number,): (i32,) = sqlx::query_as(
        "INSERT INTO document_counters (company_id, kind, year, last_number) VALUES ($1, 'reklamacija', $2, 1)
         ON CONFLICT (company_id, kind, year)
         DO UPDATE SET last_number = document_counters.last_number + 1
         RETURNING last_number",
    )
    .bind(s.company_id)
    .bind(year)
    .fetch_one(&mut *tx)
    .await?;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO service_tickets (brand_id, company_id, office_id, number, year, display_number,
                product_id, product_name, serial_no, receipt_ref, purchased_on, customer_name,
                customer_phone, customer_email, fault, condition, swapped, status, outcome,
                closed_at, closed_by, created_by)
         VALUES ($1,$2,$3,$4,$5,$6,
                 (SELECT id FROM products WHERE brand_id = $1 AND name = $7 AND deleted_at IS NULL ORDER BY id LIMIT 1),
                 $7,$8,$9,$10,$11,$12,$13,$14,$15,$16,
                 CASE WHEN $16 THEN 'closed' ELSE 'open' END,
                 CASE WHEN $16 THEN $17 ELSE '' END,
                 CASE WHEN $16 THEN now() END,
                 CASE WHEN $16 THEN $18 END,
                 $18)
         RETURNING id",
    )
    .bind(s.brand_id)
    .bind(s.company_id)
    .bind(s.office_id)
    .bind(number)
    .bind(year)
    .bind(format!("REK-{number}/{year}"))
    .bind(product)
    .bind(f.serial_no.trim())
    .bind(f.receipt_ref.trim())
    .bind(chrono::NaiveDate::parse_from_str(&f.purchased_on, "%Y-%m-%d").ok())
    .bind(customer)
    .bind(f.customer_phone.trim())
    .bind(f.customer_email.trim())
    .bind(fault)
    .bind(f.condition.trim())
    .bind(f.swapped)
    .bind(SWAP_OUTCOME)
    .bind(s.sub)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/reklamacije/{id}?print=1")).into_response())
}

// ---------- detail, close ----------

#[derive(Template)]
#[template(path = "pages/service_detail.html")]
struct DetailPage {
    s: Session,
    active: &'static str,
    t: Ticket,
    print_buttons: String,
}

#[derive(Deserialize)]
pub struct DetailQuery {
    /// Set by the redirect after creation: the slip prints as the page opens.
    #[serde(default)]
    pub print: Option<u8>,
}

pub async fn detail(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    axum::extract::Query(q): axum::extract::Query<DetailQuery>,
) -> AppResult<Html<String>> {
    s.require(s.role.can_sell() || s.role.can_view_reports())?;
    let t = load(&state, s.brand_id, id).await?;
    let cfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let print_buttons = super::print::buttons_for_bytes_auto(
        &cfg,
        "Ispiši potvrdu",
        &format!("/reklamacije/{id}/print"),
        &format!("/reklamacije/{id}/escpos"),
        slip_bytes(&t, &cfg),
        q.print.is_some(),
        "Ispiši ponovno",
        "Potvrda je već ispisana. Ispisati je ponovno?",
    )?;
    super::html(DetailPage { s, active: "service", t, print_buttons })
}

#[derive(Deserialize)]
pub struct CloseForm {
    pub outcome: String,
    #[serde(default)]
    pub note: String,
}

pub async fn close(
    State(state): State<AppState>,
    s: Session,
    Path(id): Path<i64>,
    Form(f): Form<CloseForm>,
) -> AppResult<Response> {
    s.require(s.role.can_sell())?;
    let outcome = match (f.outcome.trim(), f.note.trim()) {
        ("", _) => return Err(AppError::Bad("Odaberite ishod reklamacije.".into())),
        (o, "") => o.to_string(),
        (o, n) => format!("{o} — {n}"),
    };
    let done = sqlx::query(
        "UPDATE service_tickets SET status = 'closed', outcome = $3, closed_at = now(), closed_by = $4
         WHERE id = $1 AND brand_id = $2 AND status = 'open'",
    )
    .bind(id)
    .bind(s.brand_id)
    .bind(outcome)
    .bind(s.sub)
    .execute(&state.pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::Bad("Reklamacija je već zatvorena.".into()));
    }
    Ok(Redirect::to(&format!("/reklamacije/{id}")).into_response())
}

// ---------- thermal slip / PDF ----------

/// Greedy word wrap to the paper width (words longer than a line are split).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let mut word: Vec<char> = word.chars().collect();
            while word.len() > width {
                if !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                }
                out.push(word.drain(..width).collect());
            }
            let w: String = word.into_iter().collect();
            if !line.is_empty() && line.chars().count() + 1 + w.chars().count() > width {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&w);
        }
        if !line.is_empty() {
            out.push(line);
        }
    }
    out
}

fn slip_copy(t: &Ticket, cfg: &PrinterCfg, copy: &str) -> Vec<u8> {
    let mut d = Doc::new(cfg);
    let width = cfg.width;
    let para = |d: &mut Doc, label: &str, text: &str| {
        if text.is_empty() {
            return;
        }
        d.bold(true).line(label).bold(false);
        for l in wrap(text, width) {
            d.line(&l);
        }
    };
    d.align(Align::Center).bold(true);
    d.line("POTVRDA O PRIMITKU REKLAMACIJE");
    d.line(&t.display_number);
    d.bold(false);
    for h in [&t.company, &t.company_addr, &format!("OIB: {}", t.company_oib), &t.office] {
        d.line(h);
    }
    d.align(Align::Left).rule();
    d.kv("Datum", &t.created);
    if !t.created_by.is_empty() {
        d.kv("Zaprimio", &t.created_by);
    }
    d.kv("Kupac", &t.customer_name);
    if !t.customer_phone.is_empty() {
        d.kv("Telefon", &t.customer_phone);
    }
    if !t.customer_email.is_empty() {
        d.kv("E-mail", &t.customer_email);
    }
    d.rule();
    para(&mut d, "Uređaj", &t.product_name);
    if !t.serial_no.is_empty() {
        d.kv("Serijski broj", &t.serial_no);
    }
    if !t.receipt_ref.is_empty() {
        d.kv("Račun", &t.receipt_ref);
    }
    if !t.purchased_on.is_empty() {
        d.kv("Datum kupnje", &t.purchased_on);
    }
    d.rule();
    para(&mut d, "Opis kvara", &t.fault);
    para(&mut d, "Stanje i pribor", &t.condition);
    d.rule();
    for l in wrap(t.statement(), width) {
        d.line(&l);
    }
    for l in wrap(TEXT_LAW, width) {
        d.line(&l);
    }
    d.feed(3);
    d.line("Predao (kupac): ________________");
    d.feed(3);
    d.line("Preuzeo (salon): _______________");
    d.feed(1);
    d.align(Align::Center).line(copy);
    d.finish(cfg)
}

/// One print job, two slips: the customer's copy and the one the salon keeps
/// with the device.
fn slip_bytes(t: &Ticket, cfg: &PrinterCfg) -> Vec<u8> {
    let mut bytes = slip_copy(t, cfg, "Primjerak za kupca");
    bytes.extend(slip_copy(t, cfg, "Primjerak za salon"));
    bytes
}

pub async fn escpos(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    let t = load(&state, s.brand_id, id).await?;
    let cfg = super::print::load_printer(&state.pool, s.register_id).await?;
    Ok(super::print::escpos_response(slip_bytes(&t, &cfg)))
}

pub async fn print(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<impl IntoResponse> {
    let t = load(&state, s.brand_id, id).await?;
    let cfg = super::print::load_printer(&state.pool, s.register_id).await?;
    let bytes = slip_bytes(&t, &cfg);
    super::print::deliver(&state, &cfg, &format!("Reklamacija {}", t.display_number), bytes).await?;
    Ok((super::toast("Potvrda poslana na pisač."), Html(String::new())))
}

pub async fn pdf(State(state): State<AppState>, s: Session, Path(id): Path<i64>) -> AppResult<Response> {
    use crate::pdf::{Col, PdfDoc};
    let t = load(&state, s.brand_id, id).await?;
    let mut meta = vec![("Datum".to_string(), t.created.clone()), ("Salon".to_string(), t.office.clone())];
    if !t.created_by.is_empty() {
        meta.push(("Zaprimio".into(), t.created_by.clone()));
    }
    let mut party = vec![t.customer_name.clone()];
    party.extend([&t.customer_phone, &t.customer_email].into_iter().filter(|v| !v.is_empty()).cloned());
    let rows = [
        ("Uređaj", &t.product_name),
        ("Serijski broj", &t.serial_no),
        ("Račun", &t.receipt_ref),
        ("Datum kupnje", &t.purchased_on),
        ("Opis kvara", &t.fault),
        ("Stanje i pribor", &t.condition),
        ("Ishod", &t.outcome),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .map(|(k, v)| vec![k.to_string(), v.clone()])
    .collect();
    let bytes = crate::pdf::render(&PdfDoc {
        title: format!("Potvrda o primitku reklamacije {}", t.display_number),
        issuer: vec![t.company.clone(), t.company_addr.clone(), format!("OIB: {}", t.company_oib)],
        meta,
        party_label: "Kupac".into(),
        party,
        columns: vec![
            Col { header: "Podatak", weight: 4, right: false },
            Col { header: "Opis", weight: 12, right: false },
        ],
        rows,
        note: format!("{} {}", t.statement(), TEXT_LAW),
        signatures: vec!["Predao (kupac)", "Preuzeo (salon)"],
        ..Default::default()
    })?;
    Ok(crate::pdf::response(&format!("{}.pdf", t.display_number.replace('/', "-")), bytes))
}
