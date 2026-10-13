//! Fiskalizacija 2.0 — eRačun via the ePoslovanje.hr intermediary (API v2).
//!
//! Scope, per requirements: plain invoices and their storno, nothing exotic.
//!  * Invoice  -> UBL 2.1 `Invoice`, type 380, ProfileID P1
//!  * Storno   -> UBL 2.1 `CreditNote`, type 381, ProfileID P10,
//!                with a BillingReference to the original invoice
//! Documents follow the CIUS-2025 spec
//! (`urn:cen.eu:en16931:2017#compliant#urn:mfin.gov.hr:cius-2025:1.0#...`);
//! the intermediary validates, signs, fiscalizes (when enabled on the
//! ePoslovanje profile) and forwards to the recipient's intermediary.
//!
//! API: `POST /api/v2/document/send` with `{document, softwareId, sendAsEmail}`,
//! API key in the `Authorization` header. B2B needs the buyer's OIB; B2C can
//! go out with `sendAsEmail=true` (download link, no AMS lookup).

use chrono::{DateTime, Utc};
use chrono_tz::Europe::Zagreb;
use rust_decimal::prelude::*;
use rust_decimal::Decimal;
use serde::Deserialize;
use sqlx::PgPool;

use crate::domain::{round2, PaymentMethod};
use crate::error::{AppError, AppResult};

const URL_TEST: &str = "https://test.eposlovanje.hr";
const URL_PROD: &str = "https://eracun.eposlovanje.hr";
const CUSTOMIZATION_ID: &str =
    "urn:cen.eu:en16931:2017#compliant#urn:mfin.gov.hr:cius-2025:1.0#conformant#urn:mfin.gov.hr:ext-2025:1.0";

pub struct EinvoiceConfig {
    pub api_key: String,
    pub base_url: &'static str,
    pub software_id: String,
}

/// Resolve the API key: company override first, then the .env default.
pub async fn resolve_config(
    pool: &PgPool,
    app: &crate::config::Config,
    company_id: i64,
) -> AppResult<EinvoiceConfig> {
    let (company_key,): (Option<String>,) =
        sqlx::query_as("SELECT eposlovanje_api_key FROM companies WHERE id = $1")
            .bind(company_id)
            .fetch_one(pool)
            .await?;
    let api_key = company_key
        .filter(|k| !k.trim().is_empty())
        .or_else(|| app.eposlovanje_api_key.clone())
        .ok_or_else(|| {
            AppError::Bad(
                "ePoslovanje API ključ nije postavljen (EPOSLOVANJE_API_KEY u .env ili na tvrtki).".into(),
            )
        })?;
    Ok(EinvoiceConfig {
        api_key: api_key.trim().to_string(),
        base_url: if app.eposlovanje_env == "production" { URL_PROD } else { URL_TEST },
        software_id: app.eposlovanje_software_id.clone(),
    })
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn amt(v: Decimal) -> String {
    format!("{:.2}", round2(v))
}

pub struct DocParty {
    pub name: String,
    pub oib: Option<String>, // 11-digit; None only for B2C email delivery
    pub street: String,
    pub city: String,
    pub email: Option<String>,
}

pub struct DocLine {
    pub name: String,
    pub quantity: Decimal,   // positive
    pub gross_total: Decimal, // positive, VAT-inclusive, after all discounts
    pub vat_rate: Decimal,   // percent
    /// KPD 2025 classification (mandatory per line from 1.1.2026); "" = omit.
    pub kpd: String,
    /// Unit of measure as entered ("kom", "kg"…); mapped to a UBL unitCode.
    pub unit: String,
}

/// UN/ECE Rec 20 unit codes for the units used around a salon.
pub fn unit_code(unit: &str) -> &'static str {
    match unit.trim().to_lowercase().as_str() {
        "" | "kom" | "komad" | "kos" => "H87", // piece
        "kg" => "KGM",
        "g" => "GRM",
        "l" | "lit" => "LTR",
        "ml" => "MLT",
        "m" => "MTR",
        "cm" => "CMT",
        "h" | "sat" => "HUR",
        "min" => "MIN",
        "par" => "PR",
        "pak" | "paket" => "XPK",
        _ => "C62", // unit (generic)
    }
}

pub struct EDocument {
    pub is_credit_note: bool,
    pub number: String, // display number, e.g. "17/POSL1/2"
    pub issued_at: DateTime<Utc>,
    /// For a credit note: the original invoice's number and issue date.
    pub reference: Option<(String, DateTime<Utc>)>,
    /// Buyer's own order/booking number (UBL BuyerReference, BT-10) — the
    /// platform booking id on partner sales.
    pub buyer_ref: Option<String>,
    /// Datum isporuke (BT-72) when it differs from the issue date.
    pub delivery_date: Option<chrono::NaiveDate>,
    pub supplier: DocParty,
    pub supplier_vat_liable: bool,
    pub supplier_iban: Option<String>,
    pub operator_name: String,
    pub operator_oib: Option<String>,
    pub customer: DocParty,
    pub payment: PaymentMethod,
    pub lines: Vec<DocLine>,
}

/// Payment term for transfer invoices (days from issue), shared with the PDF.
pub const TRANSFER_TERM_DAYS: i64 = 30;

/// UNCL4461 payment means codes.
fn payment_code(p: PaymentMethod) -> &'static str {
    match p {
        PaymentMethod::Cash => "10",
        PaymentMethod::Card => "48",
        PaymentMethod::Cheque => "20",
        PaymentMethod::Transfer | PaymentMethod::Other => "30",
    }
}

struct Totals {
    line_ext: Decimal,
    tax: Decimal,
    /// (rate, taxable, tax) per VAT rate, sorted.
    by_rate: Vec<(Decimal, Decimal, Decimal)>,
}

fn compute_totals(doc: &EDocument) -> Totals {
    let mut by_rate: Vec<(Decimal, Decimal, Decimal)> = vec![];
    for l in &doc.lines {
        let rate = if doc.supplier_vat_liable { l.vat_rate } else { Decimal::ZERO };
        let divisor = Decimal::ONE + rate / Decimal::from(100);
        let net = round2(l.gross_total / divisor);
        match by_rate.iter_mut().find(|(r, _, _)| *r == rate) {
            Some((_, taxable, _)) => *taxable += net,
            None => by_rate.push((rate, net, Decimal::ZERO)),
        }
    }
    by_rate.sort_by(|a, b| a.0.cmp(&b.0));
    for (rate, taxable, tax) in by_rate.iter_mut() {
        *tax = round2(*taxable * *rate / Decimal::from(100));
    }
    Totals {
        line_ext: by_rate.iter().map(|(_, t, _)| *t).sum(),
        tax: by_rate.iter().map(|(_, _, t)| *t).sum(),
        by_rate,
    }
}

fn line_net(l: &DocLine, vat_liable: bool) -> Decimal {
    let rate = if vat_liable { l.vat_rate } else { Decimal::ZERO };
    round2(l.gross_total / (Decimal::ONE + rate / Decimal::from(100)))
}

const EXEMPTION_REASON: &str = "Porezni obveznik nije u sustavu PDV-a, čl. 90. st. 2. Zakona o PDV-u";

fn party_xml(p: &DocParty, is_supplier: bool, vat_liable: bool) -> String {
    let endpoint = match (&p.oib, &p.email) {
        (Some(oib), _) => format!("<cbc:EndpointID schemeID=\"9934\">{}</cbc:EndpointID>", esc(oib)),
        (None, Some(email)) => format!("<cbc:EndpointID schemeID=\"EM\">{}</cbc:EndpointID>", esc(email)),
        (None, None) => String::new(),
    };
    let tax_scheme = match &p.oib {
        Some(oib) if is_supplier && !vat_liable => format!(
            "<cac:PartyTaxScheme><cbc:CompanyID>{}</cbc:CompanyID>\
             <cac:TaxScheme><cbc:ID>FRE</cbc:ID></cac:TaxScheme></cac:PartyTaxScheme>",
            esc(oib)
        ),
        Some(oib) => format!(
            "<cac:PartyTaxScheme><cbc:CompanyID>HR{}</cbc:CompanyID>\
             <cac:TaxScheme><cbc:ID>VAT</cbc:ID></cac:TaxScheme></cac:PartyTaxScheme>",
            esc(oib)
        ),
        None => String::new(),
    };
    let street = if p.street.is_empty() { String::new() } else {
        format!("<cbc:StreetName>{}</cbc:StreetName>", esc(&p.street))
    };
    let city = if p.city.is_empty() { String::new() } else {
        format!("<cbc:CityName>{}</cbc:CityName>", esc(&p.city))
    };
    // BT-30 legal registration identifier (the OIB). Mandatory in effect for
    // suppliers: BR-CO-26 wants BT-29/30/31, and a non-VAT supplier's tax id
    // rides under TaxScheme FRE (BT-32), which doesn't count — without this
    // the validator rejects every eRačun from a paušal/non-VAT company.
    let legal_id = match &p.oib {
        Some(oib) => format!("<cbc:CompanyID>{}</cbc:CompanyID>", esc(oib)),
        None => String::new(),
    };
    format!(
        "<cac:Party>{endpoint}\
         <cac:PostalAddress>{street}{city}\
         <cac:Country><cbc:IdentificationCode>HR</cbc:IdentificationCode></cac:Country>\
         </cac:PostalAddress>\
         {tax_scheme}\
         <cac:PartyLegalEntity><cbc:RegistrationName>{}</cbc:RegistrationName>{legal_id}</cac:PartyLegalEntity>\
         </cac:Party>",
        esc(&p.name)
    )
}

fn tax_category_xml(rate: Decimal, vat_liable: bool, wrap: &str) -> String {
    if vat_liable {
        format!(
            "<{wrap}><cbc:ID>S</cbc:ID><cbc:Name>HR:PDV{r}</cbc:Name><cbc:Percent>{r}</cbc:Percent>\
             <cac:TaxScheme><cbc:ID>VAT</cbc:ID></cac:TaxScheme></{wrap}>",
            r = rate.normalize()
        )
    } else {
        format!(
            "<{wrap}><cbc:ID>E</cbc:ID><cbc:Name>HR:E</cbc:Name><cbc:Percent>0</cbc:Percent>\
             <cbc:TaxExemptionReason>{}</cbc:TaxExemptionReason>\
             <cac:TaxScheme><cbc:ID>VAT</cbc:ID></cac:TaxScheme></{wrap}>",
            EXEMPTION_REASON
        )
    }
}

/// Build the complete UBL 2.1 document (Invoice or CreditNote) per CIUS-2025.
pub fn build_ubl(doc: &EDocument) -> String {
    let totals = compute_totals(doc);
    let tax_inclusive = totals.line_ext + totals.tax;
    let zagreb = doc.issued_at.with_timezone(&Zagreb);
    let issue_date = zagreb.format("%Y-%m-%d");
    let issue_time = zagreb.format("%H:%M:%S");
    // POS sales are settled immediately; transfer invoices get the usual
    // 30-day term (same as the PDF's „Datum dospijeća").
    let due_date = match doc.payment {
        PaymentMethod::Transfer => (zagreb.date_naive() + chrono::Duration::days(TRANSFER_TERM_DAYS)).to_string(),
        _ => zagreb.date_naive().to_string(),
    };
    let delivery = doc
        .delivery_date
        .map(|d| format!("<cac:Delivery><cbc:ActualDeliveryDate>{d}</cbc:ActualDeliveryDate></cac:Delivery>"))
        .unwrap_or_default();

    let (root, type_el, line_el, qty_el, profile) = if doc.is_credit_note {
        ("CreditNote", "<cbc:CreditNoteTypeCode>381</cbc:CreditNoteTypeCode>",
         "cac:CreditNoteLine", "cbc:CreditedQuantity", "P10")
    } else {
        ("Invoice", "<cbc:InvoiceTypeCode>380</cbc:InvoiceTypeCode>",
         "cac:InvoiceLine", "cbc:InvoicedQuantity", "P1")
    };

    // HRFISK20Data extension is required for out-of-VAT-scope suppliers.
    let hr_extension = if doc.supplier_vat_liable {
        String::new()
    } else {
        format!(
            "<ext:UBLExtension><ext:ExtensionContent><hrextac:HRFISK20Data>\
             <hrextac:HRTaxTotal><cbc:TaxAmount currencyID=\"EUR\">0.00</cbc:TaxAmount>\
             <hrextac:HRTaxSubtotal>\
             <cbc:TaxableAmount currencyID=\"EUR\">{le}</cbc:TaxableAmount>\
             <cbc:TaxAmount currencyID=\"EUR\">0.00</cbc:TaxAmount>\
             <hrextac:HRTaxCategory><cbc:ID>E</cbc:ID><cbc:Name>HR:E</cbc:Name><cbc:Percent>0</cbc:Percent>\
             <cbc:TaxExemptionReason>{reason}</cbc:TaxExemptionReason>\
             <hrextac:HRTaxScheme><cbc:ID>VAT</cbc:ID></hrextac:HRTaxScheme>\
             </hrextac:HRTaxCategory></hrextac:HRTaxSubtotal></hrextac:HRTaxTotal>\
             <hrextac:HRLegalMonetaryTotal>\
             <cbc:TaxExclusiveAmount currencyID=\"EUR\">{le}</cbc:TaxExclusiveAmount>\
             <hrextac:OutOfScopeOfVATAmount currencyID=\"EUR\">0.00</hrextac:OutOfScopeOfVATAmount>\
             </hrextac:HRLegalMonetaryTotal>\
             </hrextac:HRFISK20Data></ext:ExtensionContent></ext:UBLExtension>",
            le = amt(totals.line_ext),
            reason = EXEMPTION_REASON,
        )
    };

    let buyer_reference = doc
        .buyer_ref
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|r| format!("<cbc:BuyerReference>{}</cbc:BuyerReference>", esc(r)))
        .unwrap_or_default();

    let billing_reference = match &doc.reference {
        Some((num, date)) => format!(
            "<cac:BillingReference><cac:InvoiceDocumentReference>\
             <cbc:ID>{}</cbc:ID><cbc:IssueDate>{}</cbc:IssueDate>\
             </cac:InvoiceDocumentReference></cac:BillingReference>",
            esc(num),
            date.with_timezone(&Zagreb).format("%Y-%m-%d")
        ),
        None => String::new(),
    };

    let payee_account = doc
        .supplier_iban
        .as_deref()
        .filter(|i| !i.trim().is_empty())
        .map(|iban| {
            format!(
                "<cac:PayeeFinancialAccount><cbc:ID>{}</cbc:ID></cac:PayeeFinancialAccount>",
                esc(iban.trim())
            )
        })
        .unwrap_or_default();

    let tax_subtotals: String = totals
        .by_rate
        .iter()
        .map(|(rate, taxable, tax)| {
            format!(
                "<cac:TaxSubtotal>\
                 <cbc:TaxableAmount currencyID=\"EUR\">{}</cbc:TaxableAmount>\
                 <cbc:TaxAmount currencyID=\"EUR\">{}</cbc:TaxAmount>\
                 {}\
                 </cac:TaxSubtotal>",
                amt(*taxable),
                amt(*tax),
                tax_category_xml(*rate, doc.supplier_vat_liable, "cac:TaxCategory")
            )
        })
        .collect();

    let lines_xml: String = doc
        .lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let net = line_net(l, doc.supplier_vat_liable);
            let unit_net = if l.quantity.is_zero() { net } else { net / l.quantity };
            // KPD šifra (BT-158): mandatory per line under Fiskalizacija 2.0.
            let kpd = if l.kpd.trim().is_empty() {
                String::new()
            } else {
                format!(
                    "<cac:CommodityClassification>\
                     <cbc:ItemClassificationCode listID=\"CG\" listVersionID=\"KPD 2025\">{}</cbc:ItemClassificationCode>\
                     </cac:CommodityClassification>",
                    esc(l.kpd.trim())
                )
            };
            let uc = unit_code(&l.unit);
            format!(
                "<{line_el}>\
                 <cbc:ID>{id}</cbc:ID>\
                 <{qty_el} unitCode=\"{uc}\">{qty:.3}</{qty_el}>\
                 <cbc:LineExtensionAmount currencyID=\"EUR\">{net}</cbc:LineExtensionAmount>\
                 <cac:Item><cbc:Name>{name}</cbc:Name>\
                 {kpd}\
                 {cat}\
                 </cac:Item>\
                 <cac:Price><cbc:PriceAmount currencyID=\"EUR\">{price:.6}</cbc:PriceAmount>\
                 <cbc:BaseQuantity unitCode=\"{uc}\">1.000</cbc:BaseQuantity></cac:Price>\
                 </{line_el}>",
                id = i + 1,
                qty = l.quantity,
                net = amt(net),
                name = esc(&l.name),
                cat = tax_category_xml(
                    if doc.supplier_vat_liable { l.vat_rate } else { Decimal::ZERO },
                    doc.supplier_vat_liable,
                    "cac:ClassifiedTaxCategory"
                ),
                price = unit_net,
            )
        })
        .collect();

    let seller_contact = format!(
        "<cac:SellerContact><cbc:ID>{}</cbc:ID><cbc:Name>{}</cbc:Name></cac:SellerContact>",
        esc(doc.operator_oib.as_deref().unwrap_or("")),
        esc(&doc.operator_name)
    );

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<{root} xmlns=\"urn:oasis:names:specification:ubl:schema:xsd:{root}-2\" \
xmlns:cac=\"urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2\" \
xmlns:cbc=\"urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2\" \
xmlns:ext=\"urn:oasis:names:specification:ubl:schema:xsd:CommonExtensionComponents-2\" \
xmlns:sac=\"urn:oasis:names:specification:ubl:schema:xsd:SignatureAggregateComponents-2\" \
xmlns:sig=\"urn:oasis:names:specification:ubl:schema:xsd:CommonSignatureComponents-2\" \
xmlns:hrextac=\"urn:mfin.gov.hr:schema:xsd:HRExtensionAggregateComponents-1\">\
<ext:UBLExtensions>{hr_extension}\
<ext:UBLExtension><ext:ExtensionContent><sig:UBLDocumentSignatures>\
<sac:SignatureInformation></sac:SignatureInformation>\
</sig:UBLDocumentSignatures></ext:ExtensionContent></ext:UBLExtension>\
</ext:UBLExtensions>\
<cbc:CustomizationID>{customization}</cbc:CustomizationID>\
<cbc:ProfileID>{profile}</cbc:ProfileID>\
<cbc:ID>{number}</cbc:ID>\
<cbc:IssueDate>{issue_date}</cbc:IssueDate>\
<cbc:IssueTime>{issue_time}</cbc:IssueTime>\
{due}\
{type_el}\
<cbc:DocumentCurrencyCode>EUR</cbc:DocumentCurrencyCode>\
{buyer_reference}\
{billing_reference}\
<cac:AccountingSupplierParty>{supplier}{seller_contact}</cac:AccountingSupplierParty>\
<cac:AccountingCustomerParty>{customer}</cac:AccountingCustomerParty>\
{delivery}\
<cac:PaymentMeans><cbc:PaymentMeansCode>{pay_code}</cbc:PaymentMeansCode>{payee_account}</cac:PaymentMeans>\
<cac:TaxTotal><cbc:TaxAmount currencyID=\"EUR\">{tax}</cbc:TaxAmount>{tax_subtotals}</cac:TaxTotal>\
<cac:LegalMonetaryTotal>\
<cbc:LineExtensionAmount currencyID=\"EUR\">{le}</cbc:LineExtensionAmount>\
<cbc:TaxExclusiveAmount currencyID=\"EUR\">{le}</cbc:TaxExclusiveAmount>\
<cbc:TaxInclusiveAmount currencyID=\"EUR\">{ti}</cbc:TaxInclusiveAmount>\
<cbc:PayableAmount currencyID=\"EUR\">{ti}</cbc:PayableAmount>\
</cac:LegalMonetaryTotal>\
{lines}\
</{root}>",
        customization = CUSTOMIZATION_ID,
        number = esc(&doc.number),
        due = if doc.is_credit_note { String::new() } else { format!("<cbc:DueDate>{due_date}</cbc:DueDate>") },
        supplier = party_xml(&doc.supplier, true, doc.supplier_vat_liable),
        customer = party_xml(&doc.customer, false, true),
        pay_code = payment_code(doc.payment),
        tax = amt(totals.tax),
        le = amt(totals.line_ext),
        ti = amt(tax_inclusive),
        lines = lines_xml,
    )
}

// ---------- API client ----------

#[derive(Deserialize)]
pub struct SendResponse {
    pub id: i64,
    #[serde(default)]
    pub message: String,
}

#[derive(Deserialize)]
struct ApiError {
    error: String,
    #[serde(default)]
    details: String,
}

pub async fn send_document(
    client: &reqwest::Client,
    cfg: &EinvoiceConfig,
    ubl_xml: &str,
    send_as_email: bool,
) -> AppResult<SendResponse> {
    let resp = client
        .post(format!("{}/api/v2/document/send", cfg.base_url))
        .header("Authorization", &cfg.api_key)
        .json(&serde_json::json!({
            "document": ubl_xml,
            "softwareId": cfg.software_id,
            "sendAsEmail": send_as_email,
        }))
        .send()
        .await
        .map_err(|e| AppError::Bad(format!("ePoslovanje nedostupan: {e}")))?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| AppError::Bad(e.to_string()))?;
    if status.is_success() {
        serde_json::from_str(&body).map_err(|e| AppError::Bad(format!("neočekivan odgovor: {e}")))
    } else {
        let msg = serde_json::from_str::<ApiError>(&body)
            .map(|e| if e.details.is_empty() { e.error } else { format!("{}: {}", e.error, e.details) })
            .unwrap_or_else(|_| format!("HTTP {status}: {}", body.chars().take(300).collect::<String>()));
        Err(AppError::Bad(msg))
    }
}

pub fn status_label(code: i64) -> &'static str {
    match code {
        1 => "Na čekanju",
        2 => "Na slanju",
        3 => "Poslan",
        4 => "Isporučen",
        5 => "Odobren",
        6 => "Odbijen",
        7 => "Plaćen u potpunosti",
        8 => "Parcijalno plaćen",
        9 => "Neuspješna isporuka",
        _ => "Nepoznat",
    }
}

#[derive(Deserialize)]
pub struct StatusResponse {
    #[serde(default)]
    pub status: i64,
    #[serde(default, rename = "statusHistory")]
    pub status_history: Vec<StatusHistoryEntry>,
}

#[derive(Deserialize)]
pub struct StatusHistoryEntry {
    #[serde(default)]
    pub status: i64,
    #[serde(default, rename = "statusText")]
    pub status_text: String,
}

/// One received (incoming) document from the ePoslovanje account.
pub struct IncomingDoc {
    pub edoc_id: i64,
    pub sender_name: String,
    pub sender_oib: String,
    pub doc_number: String,
    pub issued_on: Option<chrono::NaiveDate>,
    pub amount: Option<Decimal>,
    pub status: String,
}

/// Pull the list of received documents (ulazni eRačuni). The response shape
/// is parsed tolerantly (the v2 docs are behind a SPA); unknown fields are
/// simply skipped so a schema drift degrades to blanks, not errors.
pub async fn fetch_incoming(
    client: &reqwest::Client,
    cfg: &EinvoiceConfig,
    from: chrono::NaiveDate,
    to: chrono::NaiveDate,
) -> AppResult<Vec<IncomingDoc>> {
    let resp = client
        .get(format!(
            "{}/api/v2/document/incoming?issuedFrom={from}&issuedTo={to}&limit=200",
            cfg.base_url
        ))
        .header("Authorization", &cfg.api_key)
        .send()
        .await
        .map_err(|e| AppError::Bad(format!("ePoslovanje nedostupan: {e}")))?;
    let status = resp.status();
    let body = resp.text().await.map_err(|e| AppError::Bad(e.to_string()))?;
    if !status.is_success() {
        let msg = serde_json::from_str::<ApiError>(&body)
            .map(|e| e.error)
            .unwrap_or_else(|_| format!("HTTP {status}: {}", body.chars().take(200).collect::<String>()));
        return Err(AppError::Bad(format!("dohvat ulaznih eRačuna: {msg}")));
    }
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| AppError::Bad(format!("neočekivan odgovor: {e}")))?;
    let items = value
        .as_array()
        .cloned()
        .or_else(|| value.get("documents").and_then(|d| d.as_array().cloned()))
        .or_else(|| value.get("data").and_then(|d| d.as_array().cloned()))
        .unwrap_or_default();
    let text = |v: &serde_json::Value, keys: &[&str]| -> String {
        keys.iter()
            .find_map(|k| v.get(*k))
            .map(|x| match x {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string().trim_matches('"').to_string(),
            })
            .unwrap_or_default()
    };
    Ok(items
        .iter()
        .filter_map(|d| {
            let edoc_id = d.get("id").and_then(|v| v.as_i64())?;
            let issued = text(d, &["issued", "issueDate", "issuedDate", "date"]);
            let amount = text(d, &["amount", "payableAmount", "total", "totalAmount"]);
            Some(IncomingDoc {
                edoc_id,
                sender_name: text(d, &["senderName", "sender", "supplierName", "issuerName"]),
                sender_oib: text(d, &["senderOib", "senderId", "supplierOib", "issuerOib"]),
                doc_number: text(d, &["documentNumber", "number", "invoiceNumber", "docNumber"]),
                issued_on: issued.get(..10).and_then(|s| s.parse().ok()),
                amount: amount.replace(',', ".").parse().ok(),
                status: {
                    let s = text(d, &["status", "statusText"]);
                    s.parse::<i64>().map(|c| status_label(c).to_string()).unwrap_or(s)
                },
            })
        })
        .collect())
}

pub async fn fetch_status(
    client: &reqwest::Client,
    cfg: &EinvoiceConfig,
    document_id: i64,
) -> AppResult<String> {
    let resp = client
        .get(format!("{}/api/v2/document/status/{document_id}", cfg.base_url))
        .header("Authorization", &cfg.api_key)
        .send()
        .await
        .map_err(|e| AppError::Bad(format!("ePoslovanje nedostupan: {e}")))?;
    let status = resp.status();
    let body = resp.text().await.map_err(|e| AppError::Bad(e.to_string()))?;
    if !status.is_success() {
        let msg = serde_json::from_str::<ApiError>(&body)
            .map(|e| e.error)
            .unwrap_or_else(|_| format!("HTTP {status}"));
        return Err(AppError::Bad(msg));
    }
    let parsed: StatusResponse =
        serde_json::from_str(&body).map_err(|e| AppError::Bad(format!("neočekivan odgovor: {e}")))?;
    let code = parsed
        .status_history
        .last()
        .map(|h| h.status)
        .filter(|&c| c > 0)
        .unwrap_or(parsed.status);
    Ok(status_label(code).to_string())
}

/// Background refresher: keep eRačun delivery statuses current without the
/// user pressing "Osvježi" (rejections surface on the dashboard/invoice).
pub async fn status_sweeper(
    pool: PgPool,
    client: reqwest::Client,
    config: std::sync::Arc<crate::config::Config>,
) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(900));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let rows: Vec<(i64, i64, i64)> = match sqlx::query_as(
            "SELECT i.id, i.einvoice_id, i.company_id FROM invoices i
             WHERE i.einvoice_id IS NOT NULL
               AND COALESCE(i.einvoice_status, '') NOT IN
                   ('Odobren', 'Plaćen u potpunosti', 'Odbijen', 'Neuspješna isporuka')
             ORDER BY i.einvoice_sent_at DESC NULLS LAST LIMIT 50",
        )
        .fetch_all(&pool)
        .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::error!(error = %e, "einvoice status sweeper query failed");
                continue;
            }
        };
        for (id, edoc, company_id) in rows {
            let Ok(cfg) = resolve_config(&pool, &config, company_id).await else { continue };
            match fetch_status(&client, &cfg, edoc).await {
                Ok(label) => {
                    let _ = sqlx::query(
                        "UPDATE invoices SET einvoice_status = $2, einvoice_error = NULL WHERE id = $1",
                    )
                    .bind(id)
                    .bind(&label)
                    .execute(&pool)
                    .await;
                }
                Err(e) => tracing::debug!(invoice = id, error = %e, "einvoice status refresh failed"),
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    pub(crate) fn sample_doc() -> EDocument {
        EDocument {
            is_credit_note: false,
            number: "17/POSL1/2".into(),
            issued_at: chrono::DateTime::parse_from_rfc3339("2026-07-17T10:00:00+02:00")
                .unwrap()
                .with_timezone(&Utc),
            reference: None,
            buyer_ref: None,
            delivery_date: None,
            supplier: DocParty {
                name: "Studio & Co d.o.o.".into(),
                oib: Some("47523637355".into()),
                street: "Ilica 1".into(),
                city: "Zagreb".into(),
                email: None,
            },
            supplier_vat_liable: true,
            supplier_iban: Some("HR1210010051863000160".into()),
            operator_name: "Marko".into(),
            operator_oib: Some("11111111119".into()),
            customer: DocParty {
                name: "Kupac <d.o.o.>".into(),
                oib: Some("11111111119".into()),
                street: "Ulica 2".into(),
                city: "Rijeka".into(),
                email: None,
            },
            payment: PaymentMethod::Transfer,
            lines: vec![
                DocLine { name: "Šišanje".into(), quantity: dec!(2), gross_total: dec!(50.00), vat_rate: dec!(25), kpd: "96.21.11".into(), unit: "kom".into() },
                DocLine { name: "Kava".into(), quantity: dec!(1), gross_total: dec!(2.50), vat_rate: dec!(25), kpd: String::new(), unit: "kom".into() },
            ],
        }
    }

    #[test]
    fn buyer_reference_emitted_when_set() {
        let mut doc = sample_doc();
        assert!(!build_ubl(&doc).contains("<cbc:BuyerReference>"));
        doc.buyer_ref = Some(" GC-12345 & 6 ".into());
        let xml = build_ubl(&doc);
        assert!(xml.contains("<cbc:BuyerReference>GC-12345 &amp; 6</cbc:BuyerReference>"));
        // Schema order: right after DocumentCurrencyCode.
        assert!(xml.contains(
            "</cbc:DocumentCurrencyCode><cbc:BuyerReference>"
        ));
    }

    #[test]
    fn kpd_classification_is_emitted_per_line() {
        let xml = build_ubl(&sample_doc());
        assert!(xml.contains(
            "<cac:CommodityClassification>\
             <cbc:ItemClassificationCode listID=\"CG\" listVersionID=\"KPD 2025\">96.21.11</cbc:ItemClassificationCode>\
             </cac:CommodityClassification>"
        ));
        // The line without a KPD code omits the element entirely.
        assert_eq!(xml.matches("CommodityClassification>").count(), 2); // open+close, one line only
    }

    #[test]
    fn unit_codes_map_common_units() {
        assert_eq!(unit_code("kom"), "H87");
        assert_eq!(unit_code(""), "H87");
        assert_eq!(unit_code("KG"), "KGM");
        assert_eq!(unit_code("l"), "LTR");
        assert_eq!(unit_code("sat"), "HUR");
        assert_eq!(unit_code("čudna"), "C62");
    }

    #[test]
    fn invoice_ubl_is_consistent() {
        let d = sample_doc();
        let xml = build_ubl(&d);
        assert!(xml.starts_with("<?xml"));
        assert!(xml.contains("<cbc:InvoiceTypeCode>380</cbc:InvoiceTypeCode>"));
        assert!(xml.contains("<cbc:ProfileID>P1</cbc:ProfileID>"));
        assert!(xml.contains(CUSTOMIZATION_ID));
        // 50.00/1.25 = 40.00, 2.50/1.25 = 2.00 → base 42.00, VAT 10.50, total 52.50
        assert!(xml.contains("<cbc:LineExtensionAmount currencyID=\"EUR\">42.00</cbc:LineExtensionAmount>"));
        assert!(xml.contains("<cbc:TaxableAmount currencyID=\"EUR\">42.00</cbc:TaxableAmount>"));
        assert!(xml.contains("<cbc:TaxAmount currencyID=\"EUR\">10.50</cbc:TaxAmount>"));
        assert!(xml.contains("<cbc:TaxInclusiveAmount currencyID=\"EUR\">52.50</cbc:TaxInclusiveAmount>"));
        assert!(xml.contains("<cbc:PayableAmount currencyID=\"EUR\">52.50</cbc:PayableAmount>"));
        // escaping
        assert!(xml.contains("Kupac &lt;d.o.o.&gt;"));
        assert!(xml.contains("Studio &amp; Co d.o.o."));
        // buyer identified by OIB
        assert!(xml.contains("<cbc:EndpointID schemeID=\"9934\">11111111119</cbc:EndpointID>"));
        assert!(xml.contains("<cbc:CompanyID>HR11111111119</cbc:CompanyID>"));
        // transfer → IBAN + due date
        assert!(xml.contains("HR1210010051863000160"));
        assert!(xml.contains("<cbc:DueDate>2026-08-16</cbc:DueDate>"));
    }

    #[test]
    fn credit_note_references_original() {
        let mut d = sample_doc();
        d.is_credit_note = true;
        d.number = "18/POSL1/2".into();
        d.reference = Some(("17/POSL1/2".into(), d.issued_at));
        let xml = build_ubl(&d);
        assert!(xml.contains("<CreditNote "));
        assert!(xml.contains("<cbc:CreditNoteTypeCode>381</cbc:CreditNoteTypeCode>"));
        assert!(xml.contains("<cbc:ProfileID>P10</cbc:ProfileID>"));
        assert!(xml.contains("<cac:BillingReference>"));
        assert!(xml.contains("<cbc:ID>17/POSL1/2</cbc:ID>"));
        assert!(xml.contains("<cbc:CreditedQuantity unitCode=\"H87\">2.000</cbc:CreditedQuantity>"));
        assert!(!xml.contains("DueDate"));
    }

    #[test]
    fn non_vat_supplier_uses_e_category_and_hr_extension() {
        let mut d = sample_doc();
        d.supplier_vat_liable = false;
        let xml = build_ubl(&d);
        assert!(xml.contains("<hrextac:HRFISK20Data>"));
        assert!(xml.contains("<cbc:ID>E</cbc:ID>"));
        assert!(xml.contains("<cbc:ID>FRE</cbc:ID>"));
        assert!(xml.contains(EXEMPTION_REASON));
        // no VAT: net == gross
        assert!(xml.contains("<cbc:TaxInclusiveAmount currencyID=\"EUR\">52.50</cbc:TaxInclusiveAmount>"));
        assert!(xml.contains("<cbc:LineExtensionAmount currencyID=\"EUR\">52.50</cbc:LineExtensionAmount>"));
        assert!(xml.contains("<cbc:TaxAmount currencyID=\"EUR\">0.00</cbc:TaxAmount>"));
    }

    #[test]
    fn b2c_uses_email_endpoint() {
        let mut d = sample_doc();
        d.customer.oib = None;
        d.customer.email = Some("ana@example.com".into());
        let xml = build_ubl(&d);
        assert!(xml.contains("<cbc:EndpointID schemeID=\"EM\">ana@example.com</cbc:EndpointID>"));
    }
}

#[cfg(test)]
mod dump {
    /// Dev fixture: `EINVOICE_DUMP_DIR=/tmp cargo test dump_ubl -- --nocapture`
    /// writes sample documents for external validation (xmllint / ePoslovanje
    /// /api/v2/document/validate).
    #[test]
    fn dump_ubl_samples() {
        let Ok(dir) = std::env::var("EINVOICE_DUMP_DIR") else { return };
        let mut d = super::tests::sample_doc();
        std::fs::write(format!("{dir}/sample_invoice.xml"), super::build_ubl(&d)).unwrap();
        d.is_credit_note = true;
        d.reference = Some(("17/POSL1/2".into(), d.issued_at));
        std::fs::write(format!("{dir}/sample_creditnote.xml"), super::build_ubl(&d)).unwrap();
        d.is_credit_note = false;
        d.reference = None;
        d.supplier_vat_liable = false;
        std::fs::write(format!("{dir}/sample_nonvat.xml"), super::build_ubl(&d)).unwrap();
    }
}
