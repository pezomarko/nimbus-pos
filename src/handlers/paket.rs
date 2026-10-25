//! Paket za knjigovođu: one click → one ZIP, PDFs only, a folder per company:
//! 01 promet (po poslovnici, po vrsti, PDV), 02 napojnice (every worker tipped
//! in that company, home employer noted), 03 poklon bonovi + web shop,
//! 04 šihterice (from the booking app when `BOOKING_URL`/`BOOKING_API_KEY`
//! are set). Files with nothing to show are left out.

use std::collections::HashMap;
use std::io::Write;

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Europe::Zagreb;
use rust_decimal::Decimal;
use serde::Deserialize;

use super::reports::{self, MonthCompany};
use super::vouchers;
use crate::auth::Session;
use crate::domain::eur;
use crate::error::{AppError, AppResult};
use crate::pdf::{Col, ReportSection, ReportTable};
use crate::sihterica;
use crate::AppState;

#[derive(Deserialize)]
pub struct PaketQuery {
    /// "YYYY-MM"; default = previous month.
    pub month: Option<String>,
}

struct Zip {
    w: zip::ZipWriter<std::io::Cursor<Vec<u8>>>,
    opts: zip::write::SimpleFileOptions,
    root: String,
}

impl Zip {
    fn new(root: &str) -> Self {
        Self {
            w: zip::ZipWriter::new(std::io::Cursor::new(Vec::new())),
            opts: zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            root: root.to_string(),
        }
    }
    fn file(&mut self, path: &str, bytes: &[u8]) -> AppResult<()> {
        let full = format!("{}/{path}", self.root);
        self.w.start_file(&full, self.opts).map_err(|e| AppError::Bad(format!("ZIP: {e}")))?;
        self.w.write_all(bytes).map_err(|e| AppError::Bad(format!("ZIP: {e}")))?;
        Ok(())
    }
    fn finish(self) -> AppResult<Vec<u8>> {
        Ok(self.w.finish().map_err(|e| AppError::Bad(format!("ZIP: {e}")))?.into_inner())
    }
}

fn issuer_lines(c: &MonthCompany) -> Vec<String> {
    let mut issuer = vec![c.name.clone()];
    let addr = format!("{} {}", c.address.trim(), c.city.trim()).trim().to_string();
    if !addr.is_empty() {
        issuer.push(addr);
    }
    issuer.push(format!("OIB: {}", c.oib.trim()));
    issuer.push(if c.vat_liable { "U sustavu PDV-a".into() } else { "Nije u sustavu PDV-a".into() });
    issuer
}

/// Napojnice PDF: every operator who received a tip on this company's
/// receipts (not only its own employees), with the contractual employer.
fn tips_section(c: &MonthCompany, label: &str, generated: &str, employer_of: &HashMap<String, String>) -> ReportSection {
    let rows: Vec<Vec<String>> = c
        .tips
        .iter()
        .map(|t| {
            let employer = employer_of.get(&t.name.trim().to_lowercase()).cloned().unwrap_or_default();
            vec![t.office.clone(), t.name.clone(), t.oib.clone(), employer, eur(t.cash), eur(t.card), eur(t.total), t.n.to_string()]
        })
        .collect();
    let table = ReportTable {
        caption: "Napojnice po djelatniku (izvan prometa)".into(),
        columns: vec![
            Col { header: "Poslovnica", weight: 4, right: false },
            Col { header: "Djelatnik", weight: 6, right: false },
            Col { header: "OIB", weight: 4, right: false },
            Col { header: "Poslodavac (ugovor)", weight: 7, right: false },
            Col { header: "Gotovina", weight: 3, right: true },
            Col { header: "Kartica", weight: 3, right: true },
            Col { header: "Ukupno", weight: 3, right: true },
            Col { header: "Računa", weight: 2, right: true },
        ],
        rows,
        total: vec![
            "Ukupno".into(), String::new(), String::new(), String::new(),
            eur(c.tips.iter().map(|t| t.cash).sum::<Decimal>()),
            eur(c.tips.iter().map(|t| t.card).sum::<Decimal>()),
            eur(c.tips_total()),
            c.tips.iter().map(|t| t.n).sum::<i64>().to_string(),
        ],
        empty: "Nema napojnica u mjesecu.".into(),
    };
    ReportSection {
        issuer: issuer_lines(c),
        title: "Napojnice".into(),
        subtitle: label.to_string(),
        tables: vec![table],
        notes: vec![
            "Napojnice su fiskalizirane zasebnom porukom (NapojnicaZahtjev), nisu dio prometa ni PDV-a. Isplaćuje ih tvrtka koja ih je fiskalizirala (ova), izravno na IBAN radnika, i iskazuje na svom JOPPD-u oznakom 74 — i za radnike čiji je matični poslodavac druga povezana tvrtka (stupac „Poslodavac (ugovor)“ je informativan).".into(),
            "Neoporezivo do 3.600 € po radniku godišnje; iznad toga 20 % konačni drugi dohodak bez doprinosa. Isplata do 15. u sljedećem mjesecu.".into(),
            format!("Izvor: Nimbus POS, generirano {generated}."),
        ],
    }
}

struct LedgerRow {
    at: DateTime<Utc>,
    kind: String,
    number: String,
    issuer: String,
    booker: String,
    office: String,
    invoice: String,
    amount: Decimal,
    balance: Decimal,
    channel: String,
    payment: String,
}

/// Voucher ledger of the month touching one company (as issuer or as the
/// salon that redeemed a voucher).
async fn voucher_ledger(pool: &sqlx::PgPool, brand_id: i64, company: i64, start: NaiveDate, end: NaiveDate) -> AppResult<Vec<LedgerRow>> {
    let rows: Vec<(DateTime<Utc>, String, String, String, String, Option<String>, Option<String>, Decimal, Decimal, Option<String>, String)> = sqlx::query_as(
        "SELECT t.created_at, t.kind::text, v.display_number, ci.name, ct.name, o.name, i.display_number,
                t.amount, t.balance_after, v.payment_method::text, v.channel
         FROM voucher_transactions t
         JOIN vouchers v ON v.id = t.voucher_id
         JOIN companies ci ON ci.id = v.issuer_company_id
         JOIN companies ct ON ct.id = t.company_id
         LEFT JOIN offices o ON o.id = t.office_id
         LEFT JOIN invoices i ON i.id = t.invoice_id
         WHERE v.brand_id = $1 AND (v.issuer_company_id = $2 OR t.company_id = $2)
           AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date >= $3
           AND (t.created_at AT TIME ZONE 'Europe/Zagreb')::date < $4
         ORDER BY t.created_at, t.id",
    )
    .bind(brand_id)
    .bind(company)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(at, kind, number, issuer, booker, office, invoice, amount, balance, pm, channel)| LedgerRow {
            at,
            kind: match kind.as_str() {
                "sale" => "Prodaja",
                "redeem" => "Iskorištenje",
                "redeem_reversal" => "Storno iskorištenja",
                "expire" => "Istek (prihod)",
                "reactivate" => "Reaktivacija",
                "refund" => "Povrat",
                "void" => "Poništenje",
                k => k,
            }
            .to_string(),
            number,
            issuer,
            booker,
            office: office.unwrap_or_default(),
            invoice: invoice.unwrap_or_default(),
            amount,
            balance,
            channel: match channel.as_str() { "pos" => "blagajna", "web" => "web shop", "transfer" => "virman", "b2b" => "B2B", c => c }.to_string(),
            payment: pm.as_deref().and_then(crate::domain::PaymentMethod::parse).map(|p| p.label().to_string()).unwrap_or_default(),
        })
        .collect())
}

struct WebRow {
    at: DateTime<Utc>,
    kind: &'static str,
    reference: String,
    status: String,
    office: String,
    customer: String,
    amount: Decimal,
    counted: bool,
}

/// Web shop (Stripe) orders + web gift vouchers of the month. Only orders
/// with a Stripe PaymentIntent (`pi_…`) count — rows planted for print
/// tests carry another payment_ref.
async fn webshop_rows(pool: &sqlx::PgPool, brand_id: i64, start: NaiveDate, end: NaiveDate) -> AppResult<Vec<WebRow>> {
    let orders: Vec<(DateTime<Utc>, String, String, String, String, Decimal, bool)> = sqlx::query_as(
        "SELECT w.created_at, w.order_ref, w.status, o.name, w.customer_name, w.total, w.transfer_needed
         FROM web_orders w JOIN offices o ON o.id = w.office_id
         WHERE w.brand_id = $1 AND w.payment_ref LIKE 'pi_%'
           AND (w.created_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (w.created_at AT TIME ZONE 'Europe/Zagreb')::date < $3
         ORDER BY w.created_at",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;
    let web_vouchers: Vec<(DateTime<Utc>, String, String, Decimal, String, Option<String>)> = sqlx::query_as(
        "SELECT v.sold_at, v.display_number, v.status::text, v.face_value, v.buyer_name, c.name
         FROM vouchers v LEFT JOIN companies c ON c.id = v.issuer_company_id
         WHERE v.brand_id = $1 AND v.channel = 'web'
           AND (v.sold_at AT TIME ZONE 'Europe/Zagreb')::date >= $2
           AND (v.sold_at AT TIME ZONE 'Europe/Zagreb')::date < $3
         ORDER BY v.sold_at",
    )
    .bind(brand_id)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;
    let mut out: Vec<WebRow> = orders
        .into_iter()
        .map(|(at, order_ref, status, office, customer, total, transfer)| WebRow {
            at,
            kind: "Proizvodi",
            reference: order_ref,
            status: match status.as_str() {
                "paid" => "plaćeno, čeka preuzimanje",
                "picked_up" => "preuzeto",
                "cancelled" => "otkazano (povrat u Stripeu)",
                s => s,
            }
            .to_string(),
            office: format!("{office}{}", if transfer { " (prijenos)" } else { "" }),
            customer,
            amount: total,
            counted: status != "cancelled",
        })
        .collect();
    out.extend(web_vouchers.into_iter().map(|(at, number, status, face, customer, issuer)| WebRow {
        at,
        kind: "Poklon bon",
        reference: number,
        status: match status.as_str() { "active" => "aktivan", "used" => "iskorišten", "expired" => "istekao", "void" => "poništen", s => s }.to_string(),
        office: format!("izdavatelj {}", issuer.unwrap_or_default()),
        customer,
        amount: face,
        counted: status != "void",
    }));
    out.sort_by_key(|r| r.at);
    Ok(out)
}

/// Poklon bonovi (summary as issuer + ledger) and, on the online company,
/// the web shop list — one PDF.
fn vouchers_section(
    c: &MonthCompany,
    label: &str,
    generated: &str,
    summary: Option<&vouchers::ReportCompany>,
    last_day: NaiveDate,
    ledger: &[LedgerRow],
    web: Option<&[WebRow]>,
) -> ReportSection {
    let mut tables = vec![];
    if let Some(r) = summary {
        let kv = |k: &str, v: &str| vec![k.to_string(), v.to_string()];
        tables.push(ReportTable {
            caption: "Poklon bonovi — sažetak kao izdavatelj".into(),
            columns: vec![Col { header: "Stavka", weight: 8, right: false }, Col { header: "Iznos", weight: 3, right: true }],
            rows: vec![
                kv(&format!("Prodano bonova ({} kom) — obveza, nije prihod", r.sold_count), &r.sold),
                kv("   od toga gotovina", &r.sold_cash),
                kv("   od toga kartica", &r.sold_card),
                kv("   od toga virman / web", &r.sold_transfer),
                kv("Iskorišteno u vlastitim salonima (prihod)", &r.redeemed_internal),
                kv("Iskorišteno kod drugih firmi grupe (namira)", &r.redeemed_cross),
                kv("Storno iskorištenja", &r.reversed),
                kv("Istekli bonovi (prihod)", &r.expired_income),
                kv("Povrati", &r.refunded),
                kv("Poništeno", &r.voided),
                kv("Tuđi bonovi iskorišteni u našim salonima (potraživanje od izdavatelja)", &r.accepted_foreign),
            ],
            total: vec![format!("Saldo obveze za izdane bonove na {}", last_day.format("%d.%m.%Y.")), r.liability_end.clone()],
            empty: String::new(),
        });
    }
    tables.push(ReportTable {
        caption: "Knjiga poklon bonova u mjesecu".into(),
        columns: vec![
            Col { header: "Datum", weight: 4, right: false },
            Col { header: "Vrsta", weight: 4, right: false },
            Col { header: "Bon", weight: 3, right: false },
            Col { header: "Izdavatelj", weight: 5, right: false },
            Col { header: "Knjižila", weight: 5, right: false },
            Col { header: "Poslovnica", weight: 4, right: false },
            Col { header: "Račun", weight: 4, right: false },
            Col { header: "Kanal / plaćanje", weight: 4, right: false },
            Col { header: "Iznos", weight: 3, right: true },
            Col { header: "Saldo bona", weight: 3, right: true },
        ],
        rows: ledger
            .iter()
            .map(|r| vec![
                vouchers::fmt_dt(r.at), r.kind.clone(), r.number.clone(), r.issuer.clone(), r.booker.clone(), r.office.clone(),
                r.invoice.clone(),
                if r.payment.is_empty() { r.channel.clone() } else { format!("{} / {}", r.channel, r.payment) },
                eur(r.amount), eur(r.balance),
            ])
            .collect(),
        total: vec![],
        empty: "Nema prometa poklon bonova u mjesecu.".into(),
    });
    if let Some(web) = web {
        let sum: Decimal = web.iter().filter(|r| r.counted).map(|r| r.amount).sum();
        tables.push(ReportTable {
            caption: "Web shop studiomarcela.hr (Stripe)".into(),
            columns: vec![
                Col { header: "Datum", weight: 4, right: false },
                Col { header: "Vrsta", weight: 3, right: false },
                Col { header: "Narudžba / bon", weight: 4, right: false },
                Col { header: "Status", weight: 6, right: false },
                Col { header: "Preuzimanje", weight: 6, right: false },
                Col { header: "Kupac", weight: 6, right: false },
                Col { header: "Iznos", weight: 3, right: true },
            ],
            rows: web
                .iter()
                .map(|r| vec![vouchers::fmt_dt(r.at), r.kind.to_string(), r.reference.clone(), r.status.clone(), r.office.clone(), r.customer.clone(), eur(r.amount)])
                .collect(),
            total: vec!["Ukupno naplaćeno (bez otkazanih)".into(), String::new(), String::new(), String::new(), String::new(), String::new(), eur(sum)],
            empty: "Nema web narudžbi u mjesecu.".into(),
        });
    }
    ReportSection {
        issuer: issuer_lines(c),
        title: if web.is_some() { "Poklon bonovi i web shop".into() } else { "Poklon bonovi".into() },
        subtitle: label.to_string(),
        tables,
        notes: vec![
            "Prodaja poklon bona je obveza prema kupcu (bez računa i PDV-a); prihod nastaje iskorištenjem (na računu kao način plaćanja „ostalo“) ili istekom. Iskorištenje tuđeg bona obračunava se mjesečnom namirom između firmi (provizija 3 %).".into(),
            "Web shop: kartice naplaćuje Stripe za STUDIO MARCELA d.o.o. (vlasnik Stripe računa); narudžbe nemaju fiskalni račun u POS-u, isplate Stripea su podloga za knjiženje.".into(),
            format!("Izvor: Nimbus POS, generirano {generated}."),
        ],
    }
}


/// `GET /reports/paket.zip?month=YYYY-MM` — the whole month for the
/// accountant in one archive.
pub async fn paket_zip(State(state): State<AppState>, s: Session, Query(q): Query<PaketQuery>) -> AppResult<Response> {
    s.require(s.role.can_view_reports())?;
    let (month, start, end) = reports::month_bounds(q.month)?;
    let last_day = end - chrono::Duration::days(1);
    let generated = Utc::now().with_timezone(&Zagreb).format("%d.%m.%Y. %H:%M").to_string();
    let label = reports::month_label(start);
    let pool = &state.pool;
    let brand_id = s.brand_id;

    let companies = reports::load_month(pool, brand_id, start, end).await?;
    if companies.is_empty() {
        return Err(AppError::NotFound);
    }
    let voucher_summary = vouchers::report_data(pool, brand_id, &month).await?;
    let web = webshop_rows(pool, brand_id, start, end).await?;

    // Šihterice from the booking app (optional integration).
    let (work_hours, sihterice_note) = match sihterica::fetch(&state, start, last_day).await {
        Ok(Some(d)) => (Some(d), String::new()),
        Ok(None) => (None, "Šihterice nisu uključene: POS nema postavljen BOOKING_URL / BOOKING_API_KEY — izvezite ih iz bookinga (Radni sati → Šihterice (PDF)).".to_string()),
        Err(e) => (None, format!("Šihterice nisu uključene — booking nije odgovorio ({e}). Izvezite ih iz bookinga (Radni sati → Šihterice (PDF)).")),
    };
    if !sihterice_note.is_empty() {
        // No README in the package any more (Pezo: no bloat) — the gap is logged only.
        tracing::warn!(month = %month, "paket: {sihterice_note}");
    }
    let groups = work_hours.as_ref().map(sihterica::groups).unwrap_or_default();
    // worker display name (lower-cased) → employer short name, for the tips PDF
    let employer_of: HashMap<String, String> = groups
        .iter()
        .flat_map(|g| {
            let er = g.employer.as_ref().and_then(|e| e.short_name.clone()).unwrap_or_default();
            g.employees.iter().map(move |e| (sihterica::display_name(e).trim().to_lowercase(), er.clone()))
        })
        .collect();
    let period_title = sihterica::period_title(start, last_day);

    let root = format!("knjigovodstvo_{month}");
    let mut zip = Zip::new(&root);
    for c in &companies {
        let dir = reports::file_slug(&c.name);
        let oib = c.oib.trim();
        let ledger = voucher_ledger(pool, brand_id, c.id, start, end).await?;
        let mine: Vec<usize> = groups
            .iter()
            .enumerate()
            .filter(|(_, g)| g.employer.as_ref().and_then(|e| e.oib.as_deref()).map(str::trim) == Some(oib))
            .map(|(i, _)| i)
            .collect();
        let my_web: Option<&[WebRow]> = c.web_orders.map(|_| web.as_slice());
        let web_n = my_web.map(|w| w.len()).unwrap_or(0);
        // Nothing happened on this company this month (partner salons): no folder.
        if c.receipts() == 0 && c.tips.is_empty() && ledger.is_empty() && mine.is_empty() && web_n == 0 {
            continue;
        }

        // 01 promet
        let section = reports::month_section_opts(c, start, &generated, false);
        let pdf = crate::pdf::render_report(&format!("Promet {month} - {}", c.name), &[section])?;
        zip.file(&format!("{dir}/01_promet_{month}.pdf"), &pdf)?;

        // 02 napojnice
        if !c.tips.is_empty() {
            let section = tips_section(c, &label, &generated, &employer_of);
            let pdf = crate::pdf::render_report(&format!("Napojnice {month} - {}", c.name), &[section])?;
            zip.file(&format!("{dir}/02_napojnice_{month}.pdf"), &pdf)?;
        }

        // 03 poklon bonovi (+ web shop on the online company)
        let vsum = voucher_summary.rows.iter().find(|r| r.company == c.name);
        let has_vouchers = !ledger.is_empty() || vsum.map(|r| r.liability_end != eur(Decimal::ZERO)).unwrap_or(false);
        if has_vouchers || web_n > 0 {
            let section = vouchers_section(c, &label, &generated, vsum, last_day, &ledger, my_web.filter(|w| !w.is_empty()));
            let pdf = crate::pdf::render_report(&format!("Poklon bonovi {month} - {}", c.name), &[section])?;
            let name = if my_web.is_some() && web_n > 0 { "03_poklon-bonovi-i-webshop" } else { "03_poklon-bonovi" };
            zip.file(&format!("{dir}/{name}_{month}.pdf"), &pdf)?;
        }

        // 04 šihterice — only this company's own contract holders (booking
        // employer OIB = company OIB); other employers are not the accountant's.
        if !mine.is_empty() {
            let sections: Vec<_> = mine.iter().map(|&i| sihterica::section(&groups[i], &s.brand_name, &period_title, start, last_day, &generated)).collect();
            let pdf = crate::pdf::render_report_landscape(&format!("Sihterice {month} - {}", c.name), &sections)?;
            zip.file(&format!("{dir}/04_sihterice_{month}.pdf"), &pdf)?;
        }
    }


    let bytes = zip.finish()?;
    use axum::http::header;
    Ok((
        [
            (header::CONTENT_TYPE, "application/zip".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{root}.zip\"")),
        ],
        bytes,
    )
        .into_response())
}
