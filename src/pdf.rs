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
    /// Logo image (PNG/JPEG path) top-left; the issuer block then moves
    /// under the title on the right, like the classic wshp invoice.
    pub logo: Option<String>,
    /// Compact payment block pinned to the page bottom: PDF417 HUB3 code +
    /// "Molimo da ukupni iznos uplatite na IBAN …" line (transfer invoices).
    /// Ignored when `payment` (the full slip) is set.
    pub payment_barcode: Option<PaymentSlip>,
}

/// Pixel width of an image file (header only), for dpi-based sizing.
fn image_width_px(path: &str) -> Option<u32> {
    image::image_dimensions(path).ok().map(|(w, _)| w)
}

/// Logo file for a company, if one is shipped in static/logos/<oib>.png.
pub fn company_logo(oib: &str) -> Option<String> {
    let path = format!("static/logos/{}.png", oib.trim());
    std::path::Path::new(&path).is_file().then_some(path)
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

/// HUB 3A payment slip ("Nalog za nacionalna plaćanja") drawn after the
/// official form: orange frame, character cells for amount / IBAN / model,
/// payer and receiver boxes on the left, the receipt stub (potvrda) on the
/// right and the PDF417 2D code bottom-left. Geometry is kept in the form's
/// own pixel grid (906 × 380 for a 210 mm wide form) and scaled to the
/// available width, so proportions match the printed original.
struct SlipElement {
    hub3: crate::hub3::Hub3,
    amount: String,
    barcode: crate::pdf417::Pdf417,
    /// Form top in mm below the cut line (the element's y=0).
    top: f64,
    /// Total element height in mm.
    h: f64,
}

/// Total slip height in mm when embedded at the bottom of a document
/// (cut line + form at A4 content width ≈ 76 mm + slack).
const SLIP_H: f64 = 82.0;
/// The form grid: width and height in form pixels.
const FORM_W: f64 = 906.0;
const FORM_H: f64 = 380.0;

const ORANGE: Color = Color::Rgb(232, 96, 52);
const ORANGE_FILL: Color = Color::Rgb(252, 226, 214);
const INK: Color = Color::Rgb(20, 20, 20);

/// Drawing helpers on a scaled form grid.
struct Grid<'a, 'b> {
    area: &'a genpdf::render::Area<'b>,
    fc: &'a genpdf::fonts::FontCache,
    s: f64,
    top: f64,
}

impl Grid<'_, '_> {
    fn x(&self, px: f64) -> f64 {
        px * self.s
    }
    fn y(&self, px: f64) -> f64 {
        self.top + px * self.s
    }
    fn line(&self, x0: f64, y0: f64, x1: f64, y1: f64, color: Color) {
        self.area.draw_line(
            vec![Position::new(self.x(x0), self.y(y0)), Position::new(self.x(x1), self.y(y1))],
            Style::new().with_color(color),
        );
    }
    fn rect(&self, x0: f64, y0: f64, x1: f64, y1: f64, color: Color) {
        let st = Style::new().with_color(color);
        self.area.draw_line(
            vec![
                Position::new(self.x(x0), self.y(y0)),
                Position::new(self.x(x1), self.y(y0)),
                Position::new(self.x(x1), self.y(y1)),
                Position::new(self.x(x0), self.y(y1)),
                Position::new(self.x(x0), self.y(y0)),
            ],
            st,
        );
    }
    /// Solid-looking fill from dense 1 pt horizontal strokes.
    fn fill(&self, x0: f64, y0: f64, x1: f64, y1: f64, color: Color) {
        let st = Style::new().with_color(color);
        let (ya, yb) = (self.y(y0) + 0.2, self.y(y1) - 0.2);
        let mut y = ya;
        while y <= yb {
            self.area.draw_line(vec![Position::new(self.x(x0) + 0.2, y), Position::new(self.x(x1) - 0.2, y)], st);
            y += 0.3;
        }
    }
    fn dashed_v(&self, x: f64, y0: f64, y1: f64, color: Color) {
        let st = Style::new().with_color(color);
        let (xm, mut y, yb) = (self.x(x), self.y(y0), self.y(y1));
        while y < yb {
            let end = (y + 1.6).min(yb);
            self.area.draw_line(vec![Position::new(xm, y), Position::new(xm, end)], st);
            y += 2.8;
        }
    }
    fn dashed_h(&self, x0: f64, x1: f64, y: f64, color: Color) {
        let st = Style::new().with_color(color);
        let (ym, mut x, xb) = (self.y(y), self.x(x0), self.x(x1));
        while x < xb {
            let end = (x + 1.6).min(xb);
            self.area.draw_line(vec![Position::new(x, ym), Position::new(end, ym)], st);
            x += 2.8;
        }
    }
    fn text(&self, x: f64, y: f64, style: Style, s: &str) {
        let _ = self.area.print_str(self.fc, Position::new(self.x(x), self.y(y)), style, s);
    }
    fn text_r(&self, x_right: f64, y: f64, style: Style, s: &str) {
        let w: f64 = style.str_width(self.fc, s).into();
        let _ = self.area.print_str(self.fc, Position::new(self.x(x_right) - w, self.y(y)), style, s);
    }
    /// A row of `n` character cells; `value` is written one glyph per cell,
    /// right-aligned when `right` (amounts), else left-aligned.
    fn cells(&self, x0: f64, y0: f64, x1: f64, y1: f64, n: usize, value: &str, right: bool, style: Style) {
        let cw = (x1 - x0) / n as f64;
        self.rect(x0, y0, x1, y1, ORANGE);
        for i in 1..n {
            self.line(x0 + cw * i as f64, y0, x0 + cw * i as f64, y1, ORANGE);
        }
        let chars: Vec<char> = value.chars().collect();
        let offset = if right { n.saturating_sub(chars.len()) } else { 0 };
        // print_str's y is the line top; the baseline sits ≈1.05 × font size
        // below it and cap height is ≈0.72 × — centre the caps in the cell.
        let font_mm: f64 = style.font_size() as f64 * 0.3528;
        let ty = (self.y(y0) + self.y(y1)) / 2.0 - font_mm * 0.69;
        for (i, ch) in chars.iter().take(n).enumerate() {
            let s = ch.to_string();
            let w: f64 = style.str_width(self.fc, &s).into();
            let cx = self.x(x0 + cw * (offset + i) as f64 + cw / 2.0) - w / 2.0;
            let _ = self.area.print_str(self.fc, Position::new(cx, ty), style, &s);
        }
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
        let g = Grid { area: &area, fc: &context.font_cache, s: w / FORM_W, top: self.top };
        let lab = Style::new().with_font_size(6).with_color(ORANGE);
        let lab_b = Style::new().bold().with_font_size(6).with_color(ORANGE);
        let title = Style::new().bold().with_font_size(11).with_color(ORANGE);
        let val = Style::new().with_font_size(8).with_color(INK);
        let val_b = Style::new().bold().with_font_size(8).with_color(INK);
        let cell = Style::new().bold().with_font_size(9).with_color(INK);
        let tiny = Style::new().with_font_size(5).with_color(ORANGE);

        // Cut line above the form.
        g.dashed_h(0.0, FORM_W, -self.top / g.s, Color::Rgb(150, 150, 150));

        // Frames.
        g.text_r(630.0, 2.0, title, "NALOG ZA NACIONALNA PLAĆANJA");
        g.rect(24.0, 26.0, 630.0, 362.0, ORANGE);
        g.rect(645.0, 26.0, 878.0, 362.0, ORANGE);
        g.dashed_v(637.5, 0.0, FORM_H, Color::Rgb(150, 150, 150));

        // Fills first (strokes go on top).
        g.fill(218.0, 50.0, 630.0, 80.0, ORANGE_FILL);
        g.fill(218.0, 110.0, 630.0, 140.0, ORANGE_FILL);
        g.fill(645.0, 26.0, 878.0, 48.0, ORANGE_FILL);

        // Main grid.
        g.line(24.0, 110.0, 630.0, 110.0, ORANGE);
        g.line(24.0, 238.0, 630.0, 238.0, ORANGE);
        g.line(218.0, 26.0, 218.0, 238.0, ORANGE);
        for y in [50.0, 80.0, 140.0, 172.0, 210.0] {
            g.line(218.0, y, 630.0, y, ORANGE);
        }
        g.line(275.0, 238.0, 275.0, 362.0, ORANGE);
        g.line(455.0, 238.0, 455.0, 362.0, ORANGE);

        // Payer / receiver.
        g.text(28.0, 30.0, lab_b, "PLATITELJ (naziv/ime i adresa):");
        for (i, line) in self.hub3.payer.iter().enumerate() {
            g.text(30.0, 44.0 + 15.0 * i as f64, val, line);
        }
        g.text(28.0, 114.0, lab_b, "PRIMATELJ (naziv/ime i adresa):");
        for (i, line) in self.hub3.receiver.iter().enumerate() {
            g.text(30.0, 128.0 + 15.0 * i as f64, val, line);
        }

        // Row 1: hitno / valuta / iznos.
        g.text(222.0, 31.0, lab, "Hitno:");
        g.rect(252.0, 31.0, 265.0, 44.0, ORANGE);
        g.text(272.0, 27.0, lab, "Valuta");
        g.text(272.0, 36.0, lab, "plaćanja:");
        g.cells(312.0, 31.0, 354.0, 45.0, 3, "EUR", false, cell);
        g.text(372.0, 31.0, lab, "Iznos:");
        let digits: String = self.amount.chars().filter(|c| *c != ',' && *c != '.').collect();
        g.cells(410.0, 31.0, 625.0, 45.0, 15, &digits, true, cell);
        // Decimal divider: doubled line before the last two cells.
        let dec_x = 410.0 + (625.0 - 410.0) / 15.0 * 13.0;
        g.line(dec_x - 1.2, 31.0, dec_x - 1.2, 45.0, ORANGE);

        // Row 2/3: payer account (left blank).
        g.text(222.0, 53.0, lab, "IBAN ili broj računa");
        g.text(222.0, 62.0, lab, "platitelja:");
        g.cells(328.0, 58.0, 625.0, 74.0, 21, "", false, cell);
        g.text(222.0, 81.0, lab, "Model:");
        g.cells(222.0, 92.0, 298.0, 106.0, 4, "", false, cell);
        g.text(308.0, 81.0, lab, "Poziv na broj platitelja:");
        g.rect(308.0, 92.0, 625.0, 106.0, ORANGE);

        // Row 4/5: receiver account, model + poziv na broj.
        g.text(222.0, 113.0, lab, "IBAN ili broj računa");
        g.text(222.0, 122.0, lab, "primatelja:");
        g.cells(328.0, 118.0, 625.0, 134.0, 21, self.hub3.iban.trim(), false, cell);
        g.text(222.0, 141.0, lab, "Model:");
        g.cells(222.0, 152.0, 298.0, 168.0, 4, &format!("HR{}", self.hub3.model), false, cell);
        g.text(308.0, 141.0, lab, "Poziv na broj primatelja:");
        g.rect(308.0, 152.0, 625.0, 168.0, ORANGE);
        g.text(312.0, 153.0, val_b, &self.hub3.reference());

        // Row 6: šifra namjene + opis plaćanja.
        g.text(222.0, 173.0, lab, "Šifra namjene:");
        g.cells(222.0, 184.0, 298.0, 198.0, 4, &self.hub3.purpose, false, cell);
        g.text(308.0, 178.0, lab, "Opis");
        g.text(308.0, 187.0, lab, "plaćanja:");
        g.rect(352.0, 176.0, 625.0, 208.0, ORANGE);
        g.text(356.0, 184.0, val, &self.hub3.description);

        // Row 7: datum izvršenja (blank).
        g.text(222.0, 211.0, lab, "Datum izvršenja:");
        g.cells(222.0, 223.0, 298.0, 236.0, 8, "", false, cell);

        // Bottom band: 2D code, stamp, signature.
        g.text(279.0, 241.0, lab, "Pečat korisnika PU");
        g.text(459.0, 241.0, lab, "Potpis korisnika PU");
        g.text(27.0, 349.0, tiny, "Obr. HUB 3A");
        let bc_x = g.x(33.0);
        let bc_y = g.y(246.0);
        let bc_w = g.x(240.0);
        let bc_h = g.y(350.0) - bc_y;
        draw_pdf417(&area, &self.barcode, bc_x, bc_y, bc_w, bc_h);

        // Potvrda (receipt stub).
        g.text(649.0, 30.0, lab_b, "Valuta i iznos:");
        g.text_r(872.0, 28.0, val_b, &format!("EUR {}", self.amount));
        g.rect(649.0, 55.0, 874.0, 85.0, ORANGE);
        g.text(652.0, 56.0, lab, "IBAN (račun) platitelja ili Platitelj:");
        g.text(652.0, 68.0, val, &self.hub3.payer[0]);
        g.rect(649.0, 90.0, 874.0, 110.0, ORANGE);
        g.text(652.0, 93.0, lab, "Model i poziv na broj platitelja:");
        g.rect(649.0, 115.0, 874.0, 142.0, ORANGE);
        g.text(652.0, 116.0, lab, "IBAN (račun) primatelja:");
        g.text(652.0, 126.0, val_b, self.hub3.iban.trim());
        g.rect(649.0, 148.0, 874.0, 176.0, ORANGE);
        g.text(652.0, 149.0, lab, "Model i poziv na broj primatelja:");
        g.text(652.0, 160.0, val_b, &format!("HR{}  {}", self.hub3.model, self.hub3.reference()));
        g.rect(649.0, 181.0, 874.0, 238.0, ORANGE);
        g.text(652.0, 182.0, lab, "Opis plaćanja:");
        g.text(652.0, 193.0, val, &self.hub3.description);
        g.text(652.0, 205.0, val, &self.hub3.receiver[0]);
        g.line(645.0, 238.0, 878.0, 238.0, ORANGE);
        g.text(649.0, 241.0, lab, "Ovjera");

        Ok(RenderResult {
            size: Size::new(area.size().width, Mm::from(self.h)),
            has_more: false,
        })
    }
}

/// PDF417 symbol as vector strokes inside the box (x, y, w, h in mm of the
/// area): module width capped at 0.27 mm, rows 3 modules tall, each row
/// covered by overlapping scanlines so there are no hairline gaps.
fn draw_pdf417(
    area: &genpdf::render::Area<'_>,
    barcode: &crate::pdf417::Pdf417,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) {
    let module = (w / barcode.width as f64).min(0.27);
    let row_h = (module * 3.0).min(h / barcode.matrix.len().max(1) as f64);
    let scans = (row_h / 0.3).ceil().max(2.0) as usize;
    let black = Style::new().with_color(Color::Rgb(0, 0, 0));
    for (r, row) in barcode.matrix.iter().enumerate() {
        let y0 = y + r as f64 * row_h;
        for sc in 0..scans {
            let yy = y0 + (sc as f64 + 0.5) * row_h / scans as f64;
            let mut i = 0;
            while i < row.len() {
                if row[i] {
                    let start = i;
                    while i < row.len() && row[i] {
                        i += 1;
                    }
                    area.draw_line(
                        vec![
                            Position::new(x + start as f64 * module, yy),
                            Position::new(x + i as f64 * module, yy),
                        ],
                        black,
                    );
                } else {
                    i += 1;
                }
            }
        }
    }
}

/// Compact payment block pinned to the bottom of the page (the wshp
/// layout): PDF417 HUB3 code bottom-left and one instruction line under it.
/// Consumes the rest of the page; moves to a fresh page when it does not fit.
struct BottomBarcode {
    barcode: crate::pdf417::Pdf417,
    line: String,
}

/// Height of the bottom barcode block in mm (code + caption).
const BARCODE_BLOCK_H: f64 = 30.0;

impl Element for BottomBarcode {
    fn render(
        &mut self,
        context: &Context,
        area: genpdf::render::Area<'_>,
        _style: Style,
    ) -> Result<RenderResult, genpdf::error::Error> {
        let avail: f64 = area.size().height.into();
        if avail < BARCODE_BLOCK_H {
            return Ok(RenderResult { size: Size::new(0, 0), has_more: true });
        }
        let top = avail - BARCODE_BLOCK_H;
        // Code: 58 mm wide, 22 mm tall box (3:1 module aspect keeps it scannable).
        draw_pdf417(&area, &self.barcode, 0.0, top, 58.0, 22.0);
        let style = Style::new().with_font_size(8);
        let _ = area.print_str(&context.font_cache, Position::new(0, top + 24.5), style, &self.line);
        Ok(RenderResult { size: Size::new(area.size().width, Mm::from(avail)), has_more: false })
    }
}

/// Keeps a short block (the totals) on one page: when less than `min_h` mm
/// is left it defers to the next page instead of splitting across two.
struct KeepTogether {
    inner: LinearLayout,
    min_h: f64,
    started: bool,
}

impl Element for KeepTogether {
    fn render(
        &mut self,
        context: &Context,
        area: genpdf::render::Area<'_>,
        style: Style,
    ) -> Result<RenderResult, genpdf::error::Error> {
        if !self.started && area.size().height < Mm::from(self.min_h) {
            return Ok(RenderResult { size: Size::new(0, 0), has_more: true });
        }
        self.started = true;
        self.inner.render(context, area, style)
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
    // Continuation pages (long item lists) get a one-line running header so
    // a loose second sheet still says which document it belongs to.
    let running = doc.title.clone();
    decorator.set_header(move |page| {
        let mut h = LinearLayout::vertical();
        if page > 1 {
            h.push(
                Paragraph::new(format!("{running} — nastavak, stranica {page}"))
                    .aligned(Alignment::Right)
                    .styled(Style::new().with_font_size(8).with_color(MUTED)),
            );
            h.push(Break::new(0.8));
        }
        h
    });
    pdf.set_page_decorator(decorator);

    // Header. With a logo: logo left, big title + issuer block right-aligned
    // under it (the classic wshp invoice). Without: issuer left, title right.
    let logo = doc
        .logo
        .as_deref()
        .and_then(|p| genpdf::elements::Image::from_path(p).ok())
        .map(|img| {
            // ~42 mm wide regardless of pixel size; dpi = px / (42 mm / 25.4).
            let w_px = image_width_px(doc.logo.as_deref().unwrap_or("")).unwrap_or(600) as f64;
            img.with_dpi(w_px / 42.0 * 25.4).with_alignment(Alignment::Left)
        });
    let mut header = TableLayout::new(if logo.is_some() { vec![7, 13] } else { vec![11, 9] });
    let mut issuer = LinearLayout::vertical();
    let right = logo.is_some();
    let align = if right { Alignment::Right } else { Alignment::Left };
    if right {
        issuer.push(
            Paragraph::new(&doc.title)
                .aligned(Alignment::Right)
                .styled(Style::new().bold().with_font_size(20)),
        );
        issuer.push(Break::new(0.5));
    }
    for (i, line) in doc.issuer.iter().enumerate() {
        if i == 0 {
            let size = if right { 11 } else { 14 };
            issuer.push(Paragraph::new(line).aligned(align).styled(Style::new().bold().with_font_size(size)));
            if !right {
                issuer.push(Break::new(0.2));
            }
        } else {
            let style = if right {
                Style::new().with_font_size(9)
            } else {
                Style::new().with_font_size(9).with_color(MUTED)
            };
            issuer.push(Paragraph::new(line).aligned(align).styled(style));
        }
    }
    let mut row = header.row();
    match logo {
        Some(img) => {
            row = row.element(img).element(issuer);
        }
        None => {
            let title = Paragraph::new(&doc.title)
                .aligned(Alignment::Right)
                .styled(Style::new().bold().with_font_size(17));
            row = row.element(issuer).element(title);
        }
    }
    row.push().map_err(|e| AppError::Bad(e.to_string()))?;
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
        let mut block = LinearLayout::vertical();
        block.push(Break::new(0.8));
        for (i, (k, v)) in doc.totals.iter().enumerate() {
            let grand = i + 1 == doc.totals.len();
            if grand && doc.totals.len() > 1 {
                block.push(Break::new(0.4));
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
            block.push(
                Paragraph::default()
                    .styled_string(format!("{k}:  "), label)
                    .styled_string(v, value)
                    .aligned(Alignment::Right),
            );
        }
        // ≈4.5 mm per 9 pt row + the larger grand total and breaks.
        let min_h = 4.5 * doc.totals.len() as f64 + 10.0;
        pdf.push(KeepTogether { inner: block, min_h, started: false });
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
                top: 5.0,
                h: SLIP_H,
            });
        }
    } else if let Some(slip) = &doc.payment_barcode {
        if let Ok(barcode) = slip.hub3.barcode() {
            pdf.push(Break::new(1.0));
            pdf.push(BottomBarcode {
                barcode,
                line: format!(
                    "Molimo da ukupni iznos uplatite na IBAN: {}  ·  Model: HR{}  ·  Poziv na broj: {}",
                    slip.hub3.iban.trim(),
                    slip.hub3.model,
                    slip.hub3.reference()
                ),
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
    render_report_sized(doc_title, sections, false)
}

/// Same report on landscape A4 (wide tables such as šihterice).
pub fn render_report_landscape(doc_title: &str, sections: &[ReportSection]) -> AppResult<Vec<u8>> {
    render_report_sized(doc_title, sections, true)
}

fn render_report_sized(doc_title: &str, sections: &[ReportSection], landscape: bool) -> AppResult<Vec<u8>> {
    let font = genpdf::fonts::from_files("static/fonts", "DocSans", None)
        .map_err(|e| AppError::Bad(format!("PDF fontovi nisu dostupni (static/fonts): {e}")))?;
    let mut pdf = genpdf::Document::new(font);
    pdf.set_minimal_conformance();
    if landscape {
        pdf.set_paper_size(Size::new(297, 210));
    } else {
        pdf.set_paper_size(genpdf::PaperSize::A4);
    }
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
        // Center the ~76 mm form in the 99 mm strip: ~11 mm below the cut.
        top: 11.0,
        h: 90.0,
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


// ---------- gift voucher (poklon bon) as a branded card ----------
//
// Mirrors the site's `.gv` card (studiomarcela.hr/shop): near-black card with a
// double gold frame, letter-spaced brand kicker, italic "Poklon bon", the amount in
// large Cormorant, a white QR panel with the code under it. Fonts: BrandSerif /
// BrandSans = subsets of Cormorant Garamond / Montserrat (static/fonts/README).

const CARD_H: f64 = 104.0;
const CARD_BG: Color = Color::Rgb(11, 11, 11);
const GOLD: Color = Color::Rgb(201, 168, 76);
const GOLD_DIM: Color = Color::Rgb(104, 88, 44);
const CARD_WHITE: Color = Color::Rgb(250, 248, 242);
const CARD_MUTED: Color = Color::Rgb(168, 168, 168);

/// Everything printed on a gift voucher PDF.
pub struct GiftCard {
    /// Brand shown on the card ("Studio Marcela").
    pub brand: String,
    /// "100 €" / "12,50 €".
    pub amount: String,
    /// "SM-EKM8-DSGY-7".
    pub code_fmt: String,
    /// "PB-3/2026".
    pub number: String,
    /// "28.09.2027."
    pub valid_until: String,
    pub recipient: String,
    pub message: String,
    /// Encoded in the QR and printed as the check link.
    pub verify_url: String,
    /// "Kako iskoristiti" bullets (already worded).
    pub how_to: Vec<String>,
    /// Small print under the card.
    pub terms: Vec<String>,
    /// Issuer line(s): company, address, OIB.
    pub issuer: Vec<String>,
    /// "Ovo nije račun…" paragraph.
    pub not_invoice: String,
}

struct CardElement {
    card: GiftCard,
    serif: genpdf::fonts::FontFamily<genpdf::fonts::Font>,
    sans: genpdf::fonts::FontFamily<genpdf::fonts::Font>,
    qr: Option<QrCode>,
}

impl CardElement {
    /// Greedy word wrap by measured width, at most `max_lines` (last one gets an ellipsis).
    fn wrap(fc: &genpdf::fonts::FontCache, style: Style, text: &str, max_w: f64, max_lines: usize) -> Vec<String> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut lines: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut used = 0;
        for (i, word) in words.iter().enumerate() {
            let probe = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            let w: f64 = style.str_width(fc, &probe).into();
            if w <= max_w || cur.is_empty() {
                cur = probe;
                used = i + 1;
            } else {
                lines.push(std::mem::take(&mut cur));
                if lines.len() == max_lines {
                    break;
                }
                cur = word.to_string();
                used = i + 1;
            }
        }
        if !cur.is_empty() && lines.len() < max_lines {
            lines.push(cur);
        }
        if used < words.len() {
            if let Some(last) = lines.last_mut() {
                last.push('…');
            }
        }
        lines
    }

    /// Letter-spaced uppercase kicker (genpdf has no tracking).
    fn spaced(s: &str) -> String {
        let mut out = String::new();
        for (i, ch) in s.to_uppercase().chars().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            if ch == ' ' {
                out.push(' ');
            }
            out.push(ch);
        }
        out
    }
}

impl Element for CardElement {
    fn render(
        &mut self,
        context: &Context,
        area: genpdf::render::Area<'_>,
        _style: Style,
    ) -> Result<RenderResult, genpdf::error::Error> {
        let w: f64 = area.size().width.into();
        if area.size().height < Mm::from(CARD_H) {
            return Ok(RenderResult { size: Size::new(0, 0), has_more: true });
        }
        let fc = &context.font_cache;
        let line = |x0: f64, y0: f64, x1: f64, y1: f64, c: Color| {
            area.draw_line(vec![Position::new(x0, y0), Position::new(x1, y1)], Style::new().with_color(c));
        };
        let rect = |x0: f64, y0: f64, x1: f64, y1: f64, c: Color| {
            area.draw_line(
                vec![
                    Position::new(x0, y0),
                    Position::new(x1, y0),
                    Position::new(x1, y1),
                    Position::new(x0, y1),
                    Position::new(x0, y0),
                ],
                Style::new().with_color(c),
            );
        };
        // Solid fill from dense 1 pt strokes (genpdf exposes no filled shapes).
        let fill = |x0: f64, y0: f64, x1: f64, y1: f64, c: Color| {
            let mut y = y0 + 0.15;
            while y <= y1 - 0.1 {
                line(x0, y, x1, y, c);
                y += 0.28;
            }
        };
        let text = |x: f64, y: f64, st: Style, s: &str| {
            let _ = area.print_str(fc, Position::new(x, y), st, s);
        };
        let width = |st: Style, s: &str| -> f64 { st.str_width(fc, s).into() };

        // Card body + double frame.
        fill(0.0, 0.0, w, CARD_H, CARD_BG);
        rect(0.0, 0.0, w, CARD_H, GOLD);
        rect(3.0, 3.0, w - 3.0, CARD_H - 3.0, GOLD_DIM);

        // QR panel (right): white square, code under it.
        let panel = 44.0;
        let (px, py) = (w - 13.0 - panel, 12.0);
        fill(px, py, px + panel, py + panel, CARD_WHITE);
        if let Some(code) = &self.qr {
            let n = code.width();
            let module = (panel - 6.0) / n as f64;
            let (ox, oy) = (px + 3.0, py + 3.0);
            let black = Style::new().with_color(Color::Rgb(0, 0, 0));
            let colors = code.to_colors();
            for row in 0..n {
                let y0 = oy + row as f64 * module;
                let mut x = 0;
                while x < n {
                    if colors[row * n + x] == QrColor::Dark {
                        let start = x;
                        while x < n && colors[row * n + x] == QrColor::Dark {
                            x += 1;
                        }
                        let (x1, x2) = (ox + start as f64 * module, ox + x as f64 * module);
                        // Solid fill: 1 pt scanlines every 0.25 mm until the row
                        // is covered (modules here are ~1.3 mm, so three strokes
                        // would leave white gaps between rows).
                        let mut y = y0 + 0.17;
                        while y < y0 + module {
                            area.draw_line(vec![Position::new(x1, y), Position::new(x2, y)], black);
                            y += 0.25;
                        }
                    } else {
                        x += 1;
                    }
                }
            }
        }
        let code_st = Style::new().with_font_family(self.sans).bold().with_font_size(12).with_color(GOLD);
        let cw = width(code_st, &self.card.code_fmt);
        text(px + (panel - cw) / 2.0, py + panel + 4.5, code_st, &self.card.code_fmt);
        let num_st = Style::new().with_font_family(self.sans).with_font_size(7).with_color(CARD_MUTED);
        let nw = width(num_st, &self.card.number);
        text(px + (panel - nw) / 2.0, py + panel + 11.5, num_st, &self.card.number);

        // Left column.
        let x0 = 12.0;
        let col_w = px - 10.0 - x0;
        let kicker = Style::new().with_font_family(self.sans).bold().with_font_size(8).with_color(GOLD);
        text(x0, 13.0, kicker, &Self::spaced(&self.card.brand));
        let title = Style::new().with_font_family(self.serif).italic().with_font_size(30).with_color(CARD_WHITE);
        text(x0 - 0.5, 22.0, title, "Poklon bon");
        let amount = Style::new().with_font_family(self.serif).bold().with_font_size(50).with_color(CARD_WHITE);
        text(x0 - 1.0, 37.0, amount, &self.card.amount);

        let mut y = 63.0;
        if !self.card.recipient.trim().is_empty() {
            let st = Style::new().with_font_family(self.serif).italic().with_font_size(15).with_color(GOLD);
            text(x0, y, st, &format!("Za {}", self.card.recipient.trim()));
            y += 8.0;
        }
        if !self.card.message.trim().is_empty() {
            let st = Style::new().with_font_family(self.serif).italic().with_font_size(12).with_color(CARD_WHITE);
            let max_lines = if self.card.recipient.trim().is_empty() { 3 } else { 2 };
            for l in Self::wrap(fc, st, &format!("„{}“", self.card.message.trim()), col_w, max_lines) {
                text(x0, y, st, &l);
                y += 5.6;
            }
        }

        // Bottom line: validity · everywhere · everything.
        let foot = Style::new().with_font_family(self.sans).with_font_size(7).with_color(GOLD);
        let foot_s = format!(
            "{}   ·   {}   ·   {}",
            Self::spaced(&format!("Vrijedi do {}", self.card.valid_until)),
            Self::spaced(&format!("Svi saloni {}", self.card.brand)),
            Self::spaced("Sve usluge i proizvodi")
        );
        line(x0, CARD_H - 14.5, px - 10.0, CARD_H - 14.5, GOLD_DIM);
        text(x0, CARD_H - 11.0, foot, &foot_s);

        Ok(RenderResult { size: Size::new(Mm::from(w), Mm::from(CARD_H)), has_more: false })
    }
}

/// Render a gift voucher: the card on top, "how to use" + small print below.
pub fn render_gift_card(card: GiftCard) -> AppResult<Vec<u8>> {
    let load = |name: &str| {
        genpdf::fonts::from_files("static/fonts", name, None)
            .map_err(|e| AppError::Bad(format!("PDF fontovi nisu dostupni (static/fonts/{name}): {e}")))
    };
    let mut pdf = genpdf::Document::new(load("DocSans")?);
    let serif = pdf.add_font_family(load("BrandSerif")?);
    let sans = pdf.add_font_family(load("BrandSans")?);
    pdf.set_minimal_conformance();
    pdf.set_paper_size(genpdf::PaperSize::A4);
    pdf.set_title(format!("Poklon bon {} — {}", card.number, card.brand));
    let mut decorator = genpdf::SimplePageDecorator::new();
    decorator.set_margins(Margins::trbl(16, 14, 16, 14));
    pdf.set_page_decorator(decorator);

    let qr = QrCode::with_error_correction_level(card.verify_url.as_bytes(), EcLevel::M).ok();
    let (how_to, terms, issuer, not_invoice, verify_url) = (
        card.how_to.clone(),
        card.terms.clone(),
        card.issuer.clone(),
        card.not_invoice.clone(),
        card.verify_url.clone(),
    );
    pdf.push(CardElement { card, serif, sans, qr });

    let h2 = Style::new().with_font_family(serif).with_font_size(17).with_color(Color::Rgb(20, 20, 20));
    let body = Style::new().with_font_family(sans).with_font_size(9).with_color(Color::Rgb(40, 40, 40));
    let small = Style::new().with_font_family(sans).with_font_size(8).with_color(MUTED);
    pdf.push(Spacer { h: 9.0 });
    pdf.push(Paragraph::new("Kako iskoristiti bon").styled(h2));
    pdf.push(Spacer { h: 2.5 });
    for (i, l) in how_to.iter().enumerate() {
        pdf.push(Paragraph::new(format!("{}.  {}", i + 1, l)).styled(body));
        pdf.push(Spacer { h: 1.2 });
    }
    pdf.push(Spacer { h: 2.0 });
    pdf.push(
        Paragraph::default()
            .styled_string("Provjera stanja i valjanosti:  ", small)
            .styled_string(&verify_url, Style::new().with_font_family(sans).with_font_size(8).with_color(Color::Rgb(120, 96, 34))),
    );
    pdf.push(Spacer { h: 7.0 });
    pdf.push(Rule { color: RULE_LIGHT });
    pdf.push(Spacer { h: 3.0 });
    pdf.push(Paragraph::new(terms.join(" ")).styled(small));
    pdf.push(Spacer { h: 2.5 });
    pdf.push(Paragraph::new(not_invoice).styled(small));
    pdf.push(Spacer { h: 2.5 });
    for l in issuer {
        pdf.push(Paragraph::new(l).styled(small));
    }

    let mut out = Vec::new();
    pdf.render(&mut out).map_err(|e| AppError::Bad(format!("PDF: {e}")))?;
    Ok(out)
}

#[cfg(test)]
mod gift_card_tests {
    use super::*;

    /// Writes target/gift-card-sample.pdf for a visual check (pdftoppm).
    #[test]
    fn renders_sample_card() {
        let bytes = render_gift_card(GiftCard {
            brand: "Studio Marcela".into(),
            amount: "100 €".into(),
            code_fmt: "SM-EKM8-DSGY-7".into(),
            number: "PB-3/2026".into(),
            valid_until: "28.09.2027.".into(),
            recipient: "Anu".into(),
            message: "Sretan rođendan! Uživaj u svom danu ljepote u salonu koji najviše voliš.".into(),
            verify_url: "https://studiomarcela.hr/bon/SM-EKM8-DSGY-7".into(),
            how_to: vec![
                "Na blagajni bilo kojeg salona Studio Marcela pokažite kod ili QR s ovog bona — s mobitela je dovoljno.".into(),
                "Bon vrijedi za sve usluge i proizvode i može se iskoristiti u više navrata; ostatak ostaje na bonu.".into(),
                "Stanje i valjanost bona provjerite na studiomarcela.hr/bon/SM-EKM8-DSGY-7.".into(),
            ],
            terms: vec!["Vrijedi u svim salonima Studio Marcela.".into(), "Vrijedi 12 mj. od kupnje za sve usluge i proizvode.".into(), "Nije zamjenjiv za gotovinu. Glasi na donositelja — čuvajte ga kao novac.".into()],
            issuer: vec!["Izdavatelj: Studio Marcela d.o.o., Ilica 49, 10000 Zagreb, OIB 47523637355".into()],
            not_invoice: "Ovo nije račun u smislu Zakona o PDV-u: PDV se obračunava i račun izdaje pri korištenju bona.".into(),
        })
        .expect("render");
        assert!(bytes.len() > 10_000);
        let _ = std::fs::write("target/gift-card-sample.pdf", &bytes);
    }
}

#[cfg(test)]
mod invoice_layout_tests {
    use super::*;

    fn slip(total: &str, num: &str) -> PaymentSlip {
        PaymentSlip {
            hub3: crate::hub3::Hub3 {
                amount_cents: 350000,
                payer: ["Sweet&Simple d.o.o.".into(), "Ulica 1".into(), "10000 Zagreb".into()],
                receiver: ["Nimbus Development".into(), "Put Grbića Ograda 5".into(), "23233 Privlaka".into()],
                iban: "HR2623600001103089625".into(),
                model: "00".into(),
                reference: num.into(),
                purpose: String::new(),
                description: format!("Račun {num}"),
            },
            amount: format!("={total}"),
        }
    }

    fn cols(net: bool) -> Vec<Col> {
        vec![
            Col { header: "R.br.", weight: 2, right: false },
            Col { header: "Naziv", weight: 11, right: false },
            Col { header: "Kol.", weight: 3, right: true },
            Col { header: if net { "Cijena bez PDV" } else { "Cijena" }, weight: 4, right: true },
            Col { header: if net { "Vrijednost bez PDV" } else { "Vrijednost" }, weight: 4, right: true },
            Col { header: "Popust", weight: 3, right: true },
            Col { header: if net { "Iznos bez PDV" } else { "Iznos" }, weight: 4, right: true },
        ]
    }

    /// Writes target/invoice-sample-*.pdf for a visual check (pdftoppm).
    #[test]
    fn renders_sample_invoices() {
        let legal = vec![
            "Trgovački sud u Zagrebu · MBS: 080718302 · Uprava: Jadranka Pezo, direktor".to_string(),
            "Temeljni kapital: 20.000,00 kn (2.654,46 €) · IBAN: HR5223600001102119448 (Zagrebačka banka d.d., Zagreb)".to_string(),
        ];
        // 1. wshp-style B2B faktura, VAT company, net lines.
        let rows: Vec<Vec<String>> = (1..=6)
            .map(|i| vec![format!("{i}."), format!("Silky Color {i} 100ml"), "126 kom".into(), "6,32".into(), "796,32".into(), "60%".into(), "318,53".into()])
            .collect();
        let doc = PdfDoc {
            title: "Račun broj 3-2026-1".into(),
            logo: company_logo("47523637355"),
            issuer: vec!["Studio Marcela d.o.o.".into(), "Ilica 49, 10000 Zagreb".into(), "OIB: 47523637355   Tel: 092 1826 736".into()],
            legal: legal.clone(),
            meta: vec![
                ("Datum izdavanja".into(), "05.08.2026. 18:50".into()),
                ("Način plaćanja".into(), "Transakcijski račun".into()),
                ("Račun izdao".into(), "Jadranka Pezo".into()),
                ("Datum isporuke".into(), "05.08.2026.".into()),
                ("Datum dospijeća".into(), "04.09.2026.".into()),
            ],
            party_label: "Kupac".into(),
            party: vec!["Professional Studio Marcela d.o.o.".into(), "Hvarska 10, 10000 Zagreb".into(), "OIB: 69629133809".into()],
            columns: cols(true),
            rows,
            totals: vec![("Ukupno bez PDV-a".into(), "426,46 €".into()), ("PDV 25%".into(), "106,62 €".into()), ("Ukupno".into(), "533,08 €".into())],
            payment_barcode: Some(slip("533,08", "3-2026-1")),
            ..Default::default()
        };
        let bytes = render(&doc).expect("render");
        std::fs::write("target/invoice-sample-b2b.pdf", &bytes).unwrap();

        // 2. Long POS invoice (gross lines → net columns), fiscal block; 70 rows,
        //    or ROWS=n to probe pagination (totals must never split).
        let rows: Vec<Vec<String>> = (1..=std::env::var("ROWS").ok().and_then(|v| v.parse().ok()).unwrap_or(70))
            .map(|i| vec![format!("{i}."), format!("Šišanje žensko s pranjem i fenom — dulja kosa varijanta {i}"), "1 kom".into(), "28,00".into(), "28,00".into(), "0%".into(), "28,00".into()])
            .collect();
        let doc = PdfDoc {
            title: "Račun broj 1234/ILI/4".into(),
            logo: company_logo("47523637355"),
            issuer: vec!["Studio Marcela d.o.o.".into(), "Ilica 49, 10000 Zagreb".into(), "OIB: 47523637355   Tel: 092 1826 736".into()],
            legal,
            meta: vec![
                ("Datum izdavanja".into(), "06.10.2026. 10:12".into()),
                ("Način plaćanja".into(), "Kartica".into()),
                ("Račun izdao".into(), "Ana Anić".into()),
                ("Datum isporuke".into(), "06.10.2026.".into()),
            ],
            party_label: "Kupac".into(),
            party: vec!["Iva Ivić".into()],
            columns: cols(true),
            rows,
            totals: vec![("Ukupno bez PDV-a".into(), "1.960,00 €".into()), ("PDV 25%".into(), "490,00 €".into()), ("Ukupno".into(), "2.450,00 €".into())],
            fiscal: Some(FiscalBlock { jir: "1b2c3d4e-5f60-7182-93a4-b5c6d7e8f901".into(), zki: "a1b2c3d4e5f60718293a4b5c6d7e8f90".into(), qr_url: "https://porezna.gov.hr/rn?jir=1b2c3d4e-5f60-7182-93a4-b5c6d7e8f901&datv=20261006_1012&izn=245000".into() }),
            ..Default::default()
        };
        let bytes = render(&doc).expect("render");
        std::fs::write("target/invoice-sample-long.pdf", &bytes).unwrap();

        // 3. Non-VAT obrt (Nimbus): plain columns, note, barcode.
        let doc = PdfDoc {
            title: "Račun broj 6-2026-1".into(),
            logo: company_logo("69870660591"),
            issuer: vec!["Nimbus Development, vl. Marko Pezo".into(), "Put Grbića Ograda 5, 23233 Privlaka".into(), "OIB: 69870660591   Tel: 092 1826 736".into()],
            legal: vec!["Upravni odjel za gospodarstvo i turizam, Zadar · MBS: 98661418".into(), "IBAN: HR2623600001103089625 (Zagrebačka banka d.d., Zagreb)".into()],
            meta: vec![
                ("Datum izdavanja".into(), "07.09.2026. 08:10".into()),
                ("Način plaćanja".into(), "Transakcijski račun".into()),
                ("Račun izdao".into(), "Marko Pezo".into()),
                ("Datum isporuke".into(), "07.09.2026.".into()),
                ("Datum dospijeća".into(), "07.10.2026.".into()),
            ],
            party_label: "Kupac".into(),
            party: vec!["Sweet&Simple d.o.o.".into(), "Ulica 1, 10000 Zagreb".into(), "OIB: 12345678901".into()],
            columns: cols(false),
            rows: vec![vec!["1.".into(), "Rad na projektu Kybermart (1h)".into(), "100 kom".into(), "35,00".into(), "3.500,00".into(), "0%".into(), "3.500,00".into()]],
            totals: vec![("Ukupno".into(), "3.500,00 €".into())],
            note: "Obveznik nije u sustavu PDV-a, PDV nije obračunat temeljem čl. 90. st. 2. Zakona o PDV-u. ".into(),
            payment_barcode: Some(slip("3.500,00", "6-2026-1")),
            ..Default::default()
        };
        let bytes = render(&doc).expect("render");
        std::fs::write("target/invoice-sample-nimbus.pdf", &bytes).unwrap();
    }
}
