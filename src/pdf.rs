//! Server-side A4 PDF generation for business documents (računi, otpremnice,
//! primke, međuskladišnice, inventure, narudžbenice).
//!
//! One generic document model → genpdf (pure Rust, no external binaries).
//! Croatian diacritics come from the bundled Liberation Sans family
//! (static/fonts, SIL OFL) — embedded into every PDF.

use crate::error::{AppError, AppResult};
use genpdf::elements::{Break, LinearLayout, PaddedElement, Paragraph, StyledElement, TableLayout};
use genpdf::style::Style;
use genpdf::{Alignment, Element, Margins};

/// A column: header, relative width, right-aligned?
pub struct Col {
    pub header: &'static str,
    pub weight: usize,
    pub right: bool,
}

/// Generic A4 business document.
pub struct PdfDoc {
    /// e.g. "Otpremnica OTP-3/2026"
    pub title: String,
    /// Issuer block (company name, address, OIB…), one line each.
    pub issuer: Vec<String>,
    /// Right-hand meta block: ("Datum", "24.07.2026."), ("Prima", …)
    pub meta: Vec<(String, String)>,
    pub columns: Vec<Col>,
    pub rows: Vec<Vec<String>>,
    /// Totals under the table, right-aligned: ("Ukupno", "123,45 €")
    pub totals: Vec<(String, String)>,
    /// Free note under the totals ("" = none).
    pub note: String,
    /// Signature line labels, e.g. ["Izdao", "Primio"]; empty = none.
    pub signatures: Vec<&'static str>,
}

fn cell(text: &str, style: Style, align: Alignment) -> PaddedElement<StyledElement<Paragraph>> {
    PaddedElement::new(
        Paragraph::new(text).aligned(align).styled(style),
        Margins::trbl(0.6, 1.2, 0.6, 1.2),
    )
}

/// Render the document to PDF bytes.
pub fn render(doc: &PdfDoc) -> AppResult<Vec<u8>> {
    let font = genpdf::fonts::from_files("static/fonts", "LiberationSans", None)
        .map_err(|e| AppError::Bad(format!("PDF fontovi nisu dostupni (static/fonts): {e}")))?;
    let mut pdf = genpdf::Document::new(font);
    pdf.set_paper_size(genpdf::PaperSize::A4);
    pdf.set_title(doc.title.clone());
    let mut decorator = genpdf::SimplePageDecorator::new();
    decorator.set_margins(Margins::trbl(15, 14, 18, 14));
    pdf.set_page_decorator(decorator);

    // Header: issuer block left, meta block right.
    let mut header = TableLayout::new(vec![1, 1]);
    let mut issuer = LinearLayout::vertical();
    for (i, line) in doc.issuer.iter().enumerate() {
        let style = if i == 0 { Style::new().bold().with_font_size(12) } else { Style::new().with_font_size(9) };
        issuer.push(Paragraph::new(line).styled(style));
    }
    let mut meta = LinearLayout::vertical();
    for (k, v) in &doc.meta {
        meta.push(
            Paragraph::default()
                .styled_string(format!("{k}: "), Style::new().with_font_size(9))
                .styled_string(v, Style::new().bold().with_font_size(9))
                .aligned(Alignment::Right),
        );
    }
    header
        .row()
        .element(issuer)
        .element(meta)
        .push()
        .map_err(|e| AppError::Bad(e.to_string()))?;
    pdf.push(header);
    pdf.push(Break::new(1.0));

    pdf.push(Paragraph::new(&doc.title).styled(Style::new().bold().with_font_size(14)));
    pdf.push(Break::new(0.6));

    // Items table.
    if !doc.columns.is_empty() {
        let mut table = TableLayout::new(doc.columns.iter().map(|c| c.weight).collect());
        table.set_cell_decorator(genpdf::elements::FrameCellDecorator::new(true, true, false));
        let mut row = table.row();
        for c in &doc.columns {
            let align = if c.right { Alignment::Right } else { Alignment::Left };
            row = row.element(cell(c.header, Style::new().bold().with_font_size(8), align));
        }
        row.push().map_err(|e| AppError::Bad(e.to_string()))?;
        for r in &doc.rows {
            let mut row = table.row();
            for (i, v) in r.iter().enumerate() {
                let align = if doc.columns.get(i).map(|c| c.right).unwrap_or(false) {
                    Alignment::Right
                } else {
                    Alignment::Left
                };
                row = row.element(cell(v, Style::new().with_font_size(9), align));
            }
            row.push().map_err(|e| AppError::Bad(e.to_string()))?;
        }
        pdf.push(table);
    }

    if !doc.totals.is_empty() {
        pdf.push(Break::new(0.5));
        for (k, v) in &doc.totals {
            pdf.push(
                Paragraph::default()
                    .styled_string(format!("{k}:  "), Style::new().with_font_size(10))
                    .styled_string(v, Style::new().bold().with_font_size(10))
                    .aligned(Alignment::Right),
            );
        }
    }

    if !doc.note.is_empty() {
        pdf.push(Break::new(0.8));
        pdf.push(Paragraph::new(&doc.note).styled(Style::new().with_font_size(9)));
    }

    if !doc.signatures.is_empty() {
        pdf.push(Break::new(3.0));
        let mut sig = TableLayout::new(doc.signatures.iter().map(|_| 1usize).collect());
        let mut row = sig.row();
        for label in &doc.signatures {
            row = row.element(
                Paragraph::new(format!("{label}: ______________________"))
                    .styled(Style::new().with_font_size(10)),
            );
        }
        row.push().map_err(|e| AppError::Bad(e.to_string()))?;
        pdf.push(sig);
    }

    let mut out = Vec::new();
    pdf.render(&mut out).map_err(|e| AppError::Bad(format!("PDF render: {e}")))?;
    Ok(out)
}

/// Wrap PDF bytes into an inline HTTP response.
pub fn response(filename: &str, bytes: Vec<u8>) -> axum::response::Response {
    use axum::http::header;
    use axum::response::IntoResponse;
    (
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("inline; filename=\"{}\"", filename.replace('"', "")),
            ),
        ],
        bytes,
    )
        .into_response()
}
