//! Server-side A4 PDF generation for business documents (računi, otpremnice,
//! primke, međuskladišnice, inventure, narudžbenice).
//!
//! One generic document model → genpdf (pure Rust, no external binaries).
//! Croatian diacritics come from DocSans (static/fonts) — a glyph subset of
//! Liberation Sans (SIL OFL, renamed per the license; see static/fonts/README).
//! genpdf embeds the full font files into every PDF, so the subset is what
//! keeps invoices ~100 KB instead of ~2.5 MB.
//!
//! Layout follows the classic Croatian invoice paper: issuer + big title on
//! top, ZTD čl. 21 small print between rules, bill-to block, an items table
//! with horizontal rules only, totals on the right, and the fiscal QR code
//! (porezna.gov.hr/rn) with JIR/ZKI at the bottom.

use crate::error::{AppError, AppResult};
use genpdf::elements::{
    Break, CellDecorator, LinearLayout, PaddedElement, Paragraph, StyledElement, TableLayout,
};
use genpdf::style::{Color, Style};
use genpdf::{Alignment, Context, Element, Margins, Mm, Position, RenderResult, Size};
use qrcode::{types::Color as QrColor, EcLevel, QrCode};

/// A column: header, relative width, right-aligned?
pub struct Col {
    pub header: &'static str,
    pub weight: usize,
    pub right: bool,
}

/// Fiscal verification block rendered at the bottom of an invoice.
#[derive(Default)]
pub struct FiscalBlock {
    /// Empty until fiscalized.
    pub jir: String,
    pub zki: String,
    /// porezna.gov.hr/rn verification URL, rendered as a QR code.
    pub qr_url: String,
}

/// Generic A4 business document.
#[derive(Default)]
pub struct PdfDoc {
    /// e.g. "Otpremnica OTP-3/2026"
    pub title: String,
    /// Issuer block (company name, address, OIB…), one line each.
    pub issuer: Vec<String>,
    /// ZTD čl. 21 small print (sud registra, MBS, uprava, kapital, IBAN),
    /// one line each, rendered between horizontal rules under the header.
    pub legal: Vec<String>,
    /// Left-hand meta block: ("Datum", "24.07.2026."), ("Operater", …)
    pub meta: Vec<(String, String)>,
    /// Bill-to block label, e.g. "Kupac" ("" = no block).
    pub party_label: String,
    /// Bill-to lines (name first, then address, OIB…).
    pub party: Vec<String>,
    pub columns: Vec<Col>,
    pub rows: Vec<Vec<String>>,
    /// Totals under the table, right-aligned: ("Ukupno", "123,45 €").
    /// The last entry is emphasized as the grand total.
    pub totals: Vec<(String, String)>,
    /// Free note under the totals ("" = none).
    pub note: String,
    /// QR + JIR/ZKI block (invoices only).
    pub fiscal: Option<FiscalBlock>,
    /// Signature line labels, e.g. ["Izdao", "Primio"]; empty = none.
    pub signatures: Vec<&'static str>,
    /// HUB3A payment slip with a PDF417 barcode (transfer invoices).
    pub payment: Option<PaymentSlip>,
    /// Generic QR block (poklon bon verification): caption + text lines next
    /// to the code, rendered before the fiscal block.
    pub qr: Option<QrBlock>,
}

/// A QR code with a caption and explanatory lines (e.g. the voucher code).
#[derive(Default)]
pub struct QrBlock {
    pub caption: String,
    pub data: String,
    pub lines: Vec<String>,
    /// Module size in mm (0 = default 0.7).
    pub module: f64,
}

/// Data for the HUB3A slip: the payment order plus the display amount
/// (e.g. "=1.234,56").
pub struct PaymentSlip {
    pub hub3: crate::hub3::Hub3,
    pub amount: String,
}

const MUTED: Color = Color::Rgb(95, 95, 95);
const RULE_DARK: Color = Color::Rgb(40, 40, 40);
const RULE_LIGHT: Color = Color::Rgb(210, 210, 210);

/// Full-width horizontal rule (genpdf has no primitive for this — draw a
/// stroked line across the area; stroke width is the PDF default 1 pt).
struct Rule {
    color: Color,
}

impl Element for Rule {
    fn render(
        &mut self,
        _context: &Context,
        area: genpdf::render::Area<'_>,
        _style: Style,
    ) -> Result<RenderResult, genpdf::error::Error> {
        let h = Mm::from(0.9);
        if area.size().height < h {
            return Ok(RenderResult { size: Size::new(0, 0), has_more: true });
        }
        area.draw_line(
            vec![Position::new(0, 0.45), Position::new(area.size().width, 0.45)],
            Style::new().with_color(self.color),
        );
        Ok(RenderResult { size: Size::new(area.size().width, h), has_more: false })
    }
}

/// QR code drawn as vector strokes (no raster deps): each module row is
/// covered by three overlapping 1 pt scanlines, dark runs merged per row.
struct QrElement {
    code: QrCode,
    /// Module size in mm.
    module: f64,
}

impl Element for QrElement {
    fn render(
        &mut self,
        _context: &Context,
        area: genpdf::render::Area<'_>,
        _style: Style,
    ) -> Result<RenderResult, genpdf::error::Error> {
        let n = self.code.width();
        let side = Mm::from(n as f64 * self.module);
        if area.size().height < side || area.size().width < side {
            return Ok(RenderResult { size: Size::new(0, 0), has_more: true });
        }
        let colors = self.code.to_colors();
        let black = Style::new().with_color(Color::Rgb(0, 0, 0));
        for row in 0..n {
            let y0 = row as f64 * self.module;
            let mut x = 0;
            while x < n {
                if colors[row * n + x] == QrColor::Dark {
                    let start = x;
                    while x < n && colors[row * n + x] == QrColor::Dark {
                        x += 1;
                    }
                    let (x1, x2) = (start as f64 * self.module, x as f64 * self.module);
                    // Three 1 pt strokes per module row overlap into a
                    // solid square (stroke half-width ≈ 0.18 mm).
                    for dy in [0.25, 0.5, 0.75] {
                        let y = y0 + self.module * dy;
                        area.draw_line(vec![Position::new(x1, y), Position::new(x2, y)], black);
                    }
                } else {
                    x += 1;
                }
            }
        }
        Ok(RenderResult { size: Size::new(side, side), has_more: false })
    }
}

/// Items-table decorator: dark rules above and below the header row and after
/// the last row, a light rule under every body row — no vertical grid.
struct RuleDecorator {
    num_rows: usize,
}

impl CellDecorator for RuleDecorator {
    fn set_table_size(&mut self, _num_columns: usize, num_rows: usize) {
        self.num_rows = num_rows;
    }

    fn decorate_cell(
        &mut self,
        _column: usize,
        row: usize,
        has_more: bool,
        area: genpdf::render::Area<'_>,
        _style: Style,
    ) {
        let size = area.size();
        let dark = Style::new().with_color(RULE_DARK);
        let light = Style::new().with_color(RULE_LIGHT);
        if row == 0 {
            area.draw_line(vec![Position::new(0, 0), Position::new(size.width, 0)], dark);
        }
        let last = row + 1 == self.num_rows && !has_more;
        let style = if row == 0 || last { dark } else { light };
        area.draw_line(
            vec![Position::new(0, size.height), Position::new(size.width, size.height)],
            style,
        );
    }
}

/// HUB3A-style payment slip (nalog za plaćanje): payer/receiver blocks and
/// the PDF417 barcode on the left, amount/IBAN/model fields in the middle,
/// a receipt stub (talon) on the right — the layout utility companies print
/// at the bottom of their invoices. Hand-drawn at fixed mm coordinates.
struct SlipElement {
    hub3: crate::hub3::Hub3,
    amount: String,
    barcode: crate::pdf417::Pdf417,
    /// Form frame top in mm below the cut line (the element's y=0).
    top: f64,
    /// Total element height in mm.
    h: f64,
}

/// Total slip height in mm when embedded at the bottom of an invoice.
const SLIP_H: f64 = 64.0;
/// Height of the slip form frame in mm.
const SLIP_FRAME_H: f64 = 59.0;

impl SlipElement {
    fn dashed_h(&self, area: &genpdf::render::Area<'_>, x0: f64, x1: f64, y: f64, style: Style) {
        let mut x = x0;
        while x < x1 {
            let end = (x + 1.8).min(x1);
            area.draw_line(vec![Position::new(x, y), Position::new(end, y)], style);
            x += 3.0;
        }
    }

    fn dashed_v(&self, area: &genpdf::render::Area<'_>, x: f64, y0: f64, y1: f64, style: Style) {
        let mut y = y0;
        while y < y1 {
            let end = (y + 1.8).min(y1);
            area.draw_line(vec![Position::new(x, y), Position::new(x, end)], style);
            y += 3.0;
        }
    }

    fn rect(&self, area: &genpdf::render::Area<'_>, x0: f64, y0: f64, x1: f64, y1: f64, style: Style) {
        area.draw_line(
            vec![
                Position::new(x0, y0),
                Position::new(x1, y0),
                Position::new(x1, y1),
                Position::new(x0, y1),
                Position::new(x0, y0),
            ],
            style,
        );
    }
}

impl Element for SlipElement {
    fn render(
        &mut self,
        context: &Context,
        area: genpdf::render::Area<'_>,
        _style: Style,
    ) -> Result<RenderResult, genpdf::error::Error> {
        if area.size().height < Mm::from(self.h) {
            return Ok(RenderResult { size: Size::new(0, 0), has_more: true });
        }
        let w: f64 = area.size().width.into();
        let fc = &context.font_cache;
        let cap = Style::new().with_font_size(6).with_color(MUTED);
        let val8 = Style::new().with_font_size(8);
        let val9 = Style::new().bold().with_font_size(9);
        let val10 = Style::new().bold().with_font_size(10);
        let thin = Style::new().with_color(RULE_DARK);
        let light = Style::new().with_color(Color::Rgb(150, 150, 150));

        let txt = |x: f64, y: f64, style: Style, s: &str| {
            let _ = area.print_str(fc, Position::new(x, y), style, s);
        };
        let txt_r = |x_right: f64, y: f64, style: Style, s: &str| {
            let width: f64 = style.str_width(fc, s).into();
            let _ = area.print_str(fc, Position::new(x_right - width, y), style, s);
        };

        // Cut line and form frame with the talon divider.
        self.dashed_h(&area, 0.0, w, 0.0, light);
        let (top, bot) = (self.top, self.top + SLIP_FRAME_H);
        txt(0.0, top - 3.2, cap, "NALOG ZA PLAĆANJE (HUB 3A)");
        txt_r(w, top - 3.2, cap, "Primjerak za platitelja");
        self.rect(&area, 0.0, top, w, bot, thin);
        let talon = w - 61.0;
        self.dashed_v(&area, talon, top, bot, light);

        // Left: payer, receiver, barcode.
        txt(3.0, top + 2.0, cap, "PLATITELJ (naziv/ime i adresa)");
        for (i, line) in self.hub3.payer.iter().enumerate() {
            txt(3.0, top + 5.3 + i as f64 * 3.6, val8, line);
        }
        txt(3.0, top + 18.5, cap, "PRIMATELJ (naziv/ime i adresa)");
        for (i, line) in self.hub3.receiver.iter().enumerate() {
            txt(3.0, top + 21.8 + i as f64 * 3.6, val8, line);
        }

        let bc_x = 2.5;
        let bc_y = top + 36.5;
        // Leave ≥3 mm quiet zone before the field column (fx − 1.5 box edge).
        let bc_w = talon - 62.0;
        let module = (bc_w / self.barcode.width as f64).min(0.26);
        let row_h = module * 3.0;
        let scans = (row_h / 0.25).ceil().max(2.0) as usize;
        let black = Style::new().with_color(Color::Rgb(0, 0, 0));
        for (r, row) in self.barcode.matrix.iter().enumerate() {
            let y0 = bc_y + r as f64 * row_h;
            for s in 0..scans {
                let y = y0 + (s as f64 + 0.5) * row_h / scans as f64;
                let mut x = 0;
                while x < row.len() {
                    if row[x] {
                        let start = x;
                        while x < row.len() && row[x] {
                            x += 1;
                        }
                        area.draw_line(
                            vec![
                                Position::new(bc_x + start as f64 * module, y),
                                Position::new(bc_x + x as f64 * module, y),
                            ],
                            black,
                        );
                    } else {
                        x += 1;
                    }
                }
            }
        }

        // Middle column: currency/amount, IBAN, model + poziv, opis.
        let fx = talon - 56.0;
        let fr = talon - 4.0; // right edge of the field boxes
        txt(fx, top + 2.0, cap, "VALUTA");
        txt(fx, top + 5.3, val9, "EUR");
        txt(fx + 24.0, top + 2.0, cap, "IZNOS");
        self.rect(&area, fx + 22.0, top + 4.6, fr, top + 10.0, light);
        txt_r(fr - 1.5, top + 5.3, val10, &self.amount);
        txt(fx, top + 12.5, cap, "IBAN PRIMATELJA");
        self.rect(&area, fx - 1.5, top + 15.1, fr, top + 20.5, light);
        txt(fx, top + 15.9, val9, self.hub3.iban.trim());
        txt(fx, top + 23.0, cap, "MODEL");
        txt(fx + 18.0, top + 23.0, cap, "POZIV NA BROJ");
        self.rect(&area, fx - 1.5, top + 25.6, fx + 14.0, top + 31.0, light);
        self.rect(&area, fx + 16.5, top + 25.6, fr, top + 31.0, light);
        txt(fx, top + 26.4, val9, &format!("HR{}", self.hub3.model));
        txt(fx + 18.0, top + 26.4, val9, &self.hub3.reference());
        txt(fx, top + 33.5, cap, "OPIS PLAĆANJA");
        txt(fx, top + 36.8, val8, &self.hub3.description);
        txt(fx, bot - 7.5, cap, "POTPIS PLATITELJA");
        area.draw_line(
            vec![Position::new(fx, bot - 2.5), Position::new(fr, bot - 2.5)],
            light,
        );

        // Talon (receipt stub).
        let tx = talon + 3.0;
        let tr = w - 3.0;
        txt(tx, top + 2.0, cap, "IZNOS");
        txt_r(tr, top + 2.0, cap, "EUR");
        txt_r(tr, top + 5.3, val10, &self.amount);
        txt(tx, top + 12.5, cap, "IBAN PRIMATELJA");
        txt(tx, top + 15.9, val8, self.hub3.iban.trim());
        txt(tx, top + 23.0, cap, "MODEL I POZIV NA BROJ");
        txt(tx, top + 26.4, val8, &format!("HR{}  {}", self.hub3.model, self.hub3.reference()));
        txt(tx, top + 33.5, cap, "OPIS PLAĆANJA");
        txt(tx, top + 36.8, val8, &self.hub3.description);
        txt(tx, bot - 7.5, cap, "POTPIS PRIMATELJA");
        area.draw_line(
            vec![Position::new(tx, bot - 2.5), Position::new(tr, bot - 2.5)],
            light,
        );

        Ok(RenderResult {
            size: Size::new(area.size().width, Mm::from(self.h)),
            has_more: false,
        })
    }
}

/// Fixed-height vertical spacer in mm (Break is font-size-relative).
struct Spacer {
    h: f64,
}

impl Element for Spacer {
    fn render(
        &mut self,
        _context: &Context,
        area: genpdf::render::Area<'_>,
        _style: Style,
    ) -> Result<RenderResult, genpdf::error::Error> {
        Ok(RenderResult { size: Size::new(area.size().width, Mm::from(self.h)), has_more: false })
    }
}

fn cell(text: &str, style: Style, align: Alignment) -> PaddedElement<StyledElement<Paragraph>> {
    PaddedElement::new(
        Paragraph::new(text).aligned(align).styled(style),
        Margins::trbl(1.1, 1.2, 1.1, 1.2),
    )
}

/// Render the document to PDF bytes.
pub fn render(doc: &PdfDoc) -> AppResult<Vec<u8>> {
    let font = genpdf::fonts::from_files("static/fonts", "DocSans", None)
        .map_err(|e| AppError::Bad(format!("PDF fontovi nisu dostupni (static/fonts): {e}")))?;
    let mut pdf = genpdf::Document::new(font);
    // Skip the default ~650 KB CMYK ICC profile + XMP block (PDF/X leftovers).
    pdf.set_minimal_conformance();
    pdf.set_paper_size(genpdf::PaperSize::A4);
    pdf.set_title(doc.title.clone());
    let mut decorator = genpdf::SimplePageDecorator::new();
    decorator.set_margins(Margins::trbl(14, 14, 16, 14));
    pdf.set_page_decorator(decorator);

    // Header: issuer block left, big document title right.
    let mut header = TableLayout::new(vec![11, 9]);
    let mut issuer = LinearLayout::vertical();
    for (i, line) in doc.issuer.iter().enumerate() {
        if i == 0 {
            issuer.push(Paragraph::new(line).styled(Style::new().bold().with_font_size(14)));
            issuer.push(Break::new(0.2));
        } else {
            issuer.push(
                Paragraph::new(line).styled(Style::new().with_font_size(9).with_color(MUTED)),
            );
        }
    }
    let title = Paragraph::new(&doc.title)
        .aligned(Alignment::Right)
        .styled(Style::new().bold().with_font_size(17));
    header
        .row()
        .element(issuer)
        .element(title)
        .push()
        .map_err(|e| AppError::Bad(e.to_string()))?;
    pdf.push(header);
    pdf.push(Break::new(0.7));

    // ZTD čl. 21 small print between rules (like the classic memorandum).
    pdf.push(Rule { color: RULE_DARK });
    if !doc.legal.is_empty() {
        pdf.push(Break::new(0.1));
        for line in &doc.legal {
            pdf.push(
                Paragraph::new(line)
                    .aligned(Alignment::Center)
                    .styled(Style::new().with_font_size(7).with_color(MUTED)),
            );
        }
        pdf.push(Break::new(0.1));
        pdf.push(Rule { color: RULE_DARK });
    }
    pdf.push(Break::new(1.6));

    // Meta (dates, operator, payment) left — bill-to block right.
    let mut info = TableLayout::new(vec![1, 1]);
    let mut meta = LinearLayout::vertical();
    for (k, v) in &doc.meta {
        meta.push(
            Paragraph::default()
                .styled_string(format!("{k}:  "), Style::new().with_font_size(9).with_color(MUTED))
                .styled_string(v, Style::new().bold().with_font_size(9)),
        );
    }
    let mut party = LinearLayout::vertical();
    if !doc.party.is_empty() {
        party.push(
            Paragraph::new(doc.party_label.to_uppercase())
                .styled(Style::new().with_font_size(8).with_color(MUTED)),
        );
        party.push(Break::new(0.2));
        for (i, line) in doc.party.iter().enumerate() {
            let style = if i == 0 {
                Style::new().bold().with_font_size(11)
            } else {
                Style::new().with_font_size(9)
            };
            party.push(Paragraph::new(line).styled(style));
        }
    }
    info.row()
        .element(meta)
        .element(party)
        .push()
        .map_err(|e| AppError::Bad(e.to_string()))?;
    pdf.push(info);
    pdf.push(Break::new(1.6));

    // Items table — horizontal rules only, bold header.
    if !doc.columns.is_empty() {
        let mut table = TableLayout::new(doc.columns.iter().map(|c| c.weight).collect());
        table.set_cell_decorator(RuleDecorator { num_rows: 0 });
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
        pdf.push(Break::new(0.8));
        for (i, (k, v)) in doc.totals.iter().enumerate() {
            let grand = i + 1 == doc.totals.len();
            if grand && doc.totals.len() > 1 {
                pdf.push(Break::new(0.4));
            }
            let (label, value) = if grand {
                (
                    Style::new().bold().with_font_size(12),
                    Style::new().bold().with_font_size(12),
                )
            } else {
                (
                    Style::new().with_font_size(9).with_color(MUTED),
                    Style::new().bold().with_font_size(9),
                )
            };
            pdf.push(
                Paragraph::default()
                    .styled_string(format!("{k}:  "), label)
                    .styled_string(v, value)
                    .aligned(Alignment::Right),
            );
        }
    }

    if !doc.note.is_empty() {
        pdf.push(Break::new(1.0));
        pdf.push(Paragraph::new(&doc.note).styled(Style::new().with_font_size(8).with_color(MUTED)));
    }

    if let Some(q) = &doc.qr {
        pdf.push(Break::new(1.8));
        let mut text = LinearLayout::vertical();
        if !q.caption.is_empty() {
            text.push(Paragraph::new(&q.caption).styled(Style::new().with_font_size(8).with_color(MUTED)));
            text.push(Break::new(0.3));
        }
        for (i, line) in q.lines.iter().enumerate() {
            let style = if i == 0 { Style::new().bold().with_font_size(13) } else { Style::new().with_font_size(9) };
            text.push(Paragraph::new(line).styled(style));
        }
        match QrCode::with_error_correction_level(q.data.as_bytes(), EcLevel::M) {
            Ok(code) => {
                let module = if q.module > 0.0 { q.module } else { 0.7 };
                let mut block = TableLayout::new(vec![4, 10]);
                block
                    .row()
                    .element(QrElement { code, module })
                    .element(PaddedElement::new(text, Margins::trbl(2.0, 0, 0, 2.0)))
                    .push()
                    .map_err(|e| AppError::Bad(e.to_string()))?;
                pdf.push(block);
            }
            Err(_) => pdf.push(text),
        }
    }

    // Fiscal verification: QR left, JIR/ZKI right of it.
    if let Some(f) = &doc.fiscal {
        pdf.push(Break::new(1.8));
        let mut text = LinearLayout::vertical();
        text.push(
            Paragraph::new("Provjera računa — porezna.gov.hr/rn")
                .styled(Style::new().with_font_size(8).with_color(MUTED)),
        );
        text.push(Break::new(0.3));
        if !f.jir.is_empty() {
            text.push(
                Paragraph::default()
                    .styled_string("JIR:  ", Style::new().with_font_size(8).with_color(MUTED))
                    .styled_string(&f.jir, Style::new().with_font_size(8)),
            );
        }
        if !f.zki.is_empty() {
            text.push(
                Paragraph::default()
                    .styled_string("ZKI:  ", Style::new().with_font_size(8).with_color(MUTED))
                    .styled_string(&f.zki, Style::new().with_font_size(8)),
            );
        }
        match QrCode::with_error_correction_level(f.qr_url.as_bytes(), EcLevel::M) {
            Ok(code) => {
                let mut block = TableLayout::new(vec![3, 11]);
                block
                    .row()
                    .element(QrElement { code, module: 0.55 })
                    .element(PaddedElement::new(text, Margins::trbl(2.0, 0, 0, 2.0)))
                    .push()
                    .map_err(|e| AppError::Bad(e.to_string()))?;
                pdf.push(block);
            }
            Err(_) => pdf.push(text),
        }
    }

    // HUB3A payment slip — skipped silently if the content cannot be encoded
    // (the invoice itself must still render).
    if let Some(slip) = &doc.payment {
        if let Ok(barcode) = slip.hub3.barcode() {
            pdf.push(Break::new(2.5));
            pdf.push(SlipElement {
                hub3: slip.hub3.clone(),
                amount: slip.amount.clone(),
                barcode,
                top: 4.0,
                h: SLIP_H,
            });
        }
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

/// One table of a report page: caption, columns, body rows, optional
/// bold total row, and the text shown instead of an empty body.
pub struct ReportTable {
    pub caption: String,
    pub columns: Vec<Col>,
    pub rows: Vec<Vec<String>>,
    pub total: Vec<String>,
    pub empty: String,
}

/// One report section (a company): starts on a fresh page, header block
/// left + title/subtitle right, then tables and small-print notes.
pub struct ReportSection {
    pub issuer: Vec<String>,
    pub title: String,
    pub subtitle: String,
    pub tables: Vec<ReportTable>,
    pub notes: Vec<String>,
}

/// Render a multi-section A4 report (mjesečni izvještaj za knjigovođu).
pub fn render_report(doc_title: &str, sections: &[ReportSection]) -> AppResult<Vec<u8>> {
    let font = genpdf::fonts::from_files("static/fonts", "DocSans", None)
        .map_err(|e| AppError::Bad(format!("PDF fontovi nisu dostupni (static/fonts): {e}")))?;
    let mut pdf = genpdf::Document::new(font);
    pdf.set_minimal_conformance();
    pdf.set_paper_size(genpdf::PaperSize::A4);
    pdf.set_title(doc_title);
    let mut decorator = genpdf::SimplePageDecorator::new();
    decorator.set_margins(Margins::trbl(14, 12, 16, 12));
    pdf.set_page_decorator(decorator);
    let err = |e: genpdf::error::Error| AppError::Bad(e.to_string());

    for (si, s) in sections.iter().enumerate() {
        if si > 0 {
            pdf.push(genpdf::elements::PageBreak::new());
        }
        let mut header = TableLayout::new(vec![11, 9]);
        let mut issuer = LinearLayout::vertical();
        for (i, line) in s.issuer.iter().enumerate() {
            if i == 0 {
                issuer.push(Paragraph::new(line).styled(Style::new().bold().with_font_size(14)));
                issuer.push(Break::new(0.2));
            } else {
                issuer.push(Paragraph::new(line).styled(Style::new().with_font_size(9).with_color(MUTED)));
            }
        }
        let mut title = LinearLayout::vertical();
        title.push(
            Paragraph::new(&s.title).aligned(Alignment::Right).styled(Style::new().bold().with_font_size(17)),
        );
        if !s.subtitle.is_empty() {
            title.push(
                Paragraph::new(&s.subtitle)
                    .aligned(Alignment::Right)
                    .styled(Style::new().with_font_size(9).with_color(MUTED)),
            );
        }
        header.row().element(issuer).element(title).push().map_err(err)?;
        pdf.push(header);
        pdf.push(Break::new(0.5));
        pdf.push(Rule { color: RULE_DARK });
        pdf.push(Break::new(1.0));

        for t in &s.tables {
            pdf.push(Paragraph::new(&t.caption).styled(Style::new().bold().with_font_size(11)));
            pdf.push(Break::new(0.4));
            if t.rows.is_empty() {
                pdf.push(Paragraph::new(&t.empty).styled(Style::new().with_font_size(9).with_color(MUTED)));
                pdf.push(Break::new(1.4));
                continue;
            }
            let mut table = TableLayout::new(t.columns.iter().map(|c| c.weight).collect());
            table.set_cell_decorator(RuleDecorator { num_rows: 0 });
            let mut row = table.row();
            for c in &t.columns {
                let align = if c.right { Alignment::Right } else { Alignment::Left };
                row = row.element(cell(c.header, Style::new().bold().with_font_size(7), align));
            }
            row.push().map_err(err)?;
            let body_rows = t.rows.iter().map(|r| (r, false)).chain(
                (!t.total.is_empty()).then_some((&t.total, true)),
            );
            for (r, bold) in body_rows {
                let mut row = table.row();
                for (i, v) in r.iter().enumerate() {
                    let align = if t.columns.get(i).map(|c| c.right).unwrap_or(false) {
                        Alignment::Right
                    } else {
                        Alignment::Left
                    };
                    let style = if bold { Style::new().bold().with_font_size(8) } else { Style::new().with_font_size(8) };
                    row = row.element(cell(v, style, align));
                }
                row.push().map_err(err)?;
            }
            pdf.push(table);
            pdf.push(Break::new(1.4));
        }

        if !s.notes.is_empty() {
            pdf.push(Break::new(0.4));
            for n in &s.notes {
                pdf.push(Paragraph::new(n).styled(Style::new().with_font_size(7).with_color(MUTED)));
            }
        }
    }

    let mut out = Vec::new();
    pdf.render(&mut out).map_err(|e| AppError::Bad(format!("PDF render: {e}")))?;
    Ok(out)
}

/// Standalone HUB3A slip on an A4 page: the slip sits in the bottom third,
/// with the dashed cut line at exactly 99 mm from the paper's bottom edge —
/// one cut yields a classic 1/3-A4 (210 × 99 mm) uplatnica.
pub fn render_slip(title: &str, slip: &PaymentSlip) -> AppResult<Vec<u8>> {
    let barcode =
        slip.hub3.barcode().map_err(|e| AppError::Bad(format!("HUB3 barkod: {e}")))?;
    let font = genpdf::fonts::from_files("static/fonts", "DocSans", None)
        .map_err(|e| AppError::Bad(format!("PDF fontovi nisu dostupni (static/fonts): {e}")))?;
    let mut pdf = genpdf::Document::new(font);
    pdf.set_minimal_conformance();
    pdf.set_paper_size(genpdf::PaperSize::A4);
    pdf.set_title(title);
    let mut decorator = genpdf::SimplePageDecorator::new();
    decorator.set_margins(Margins::trbl(14, 14, 16, 14));
    pdf.set_page_decorator(decorator);

    // A4 is 297 mm: 14 mm top margin + 184 mm spacer puts the cut line
    // (the slip element's y=0) at 198 mm — leaving exactly 99 mm below.
    pdf.push(Spacer { h: 184.0 });
    pdf.push(SlipElement {
        hub3: slip.hub3.clone(),
        amount: slip.amount.clone(),
        barcode,
        // Center the 59 mm frame in the 99 mm strip: ~21 mm below the cut.
        top: 21.0,
        h: 81.0,
    });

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
