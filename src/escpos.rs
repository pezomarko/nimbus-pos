//! ESC/POS byte-stream generation for thermal receipt printers.
//!
//! Targets the de-facto Epson ESC/POS command set, which covers Epson TM
//! series, Star (in ESC/POS emulation), Citizen, Bixolon and the generic
//! 58/80mm printers (Xprinter, Rongta, MUNBYN, POS-58/80…). No OS drivers are
//! involved: the bytes go to the printer over raw TCP (port 9100), WebUSB, or
//! Android's RawBT app for Bluetooth devices. The same document builder also
//! emits StarPRNT (Star line mode) for CloudPRNT printers, which poll the
//! server themselves (`handlers::cloudprnt`).
//!
//! Croatian text is encoded as CP852 (ESC t 18); printers without Latin-2
//! support can be configured to `ascii`, which transliterates č→c, š→s, …

const ESC: u8 = 0x1b;
const GS: u8 = 0x1d;

/// Command dialect: classic Epson ESC/POS, or Star's StarPRNT (Star line
/// mode) — the format CloudPRNT printers (TSP100IV/TSP143IV, mC-Print…)
/// accept as `application/vnd.star.starprnt`.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Dialect {
    #[default]
    EscPos,
    StarPrnt,
}

#[derive(Clone)]
pub struct PrinterCfg {
    pub mode: String, // browser | network | webusb | rawbt | cloudprnt
    pub addr: Option<String>, // host[:port] (network) or printer MAC (cloudprnt)
    pub width: usize,
    pub ascii_only: bool,
    pub cut: bool,
    pub drawer: bool,
    pub dialect: Dialect,
}

impl Default for PrinterCfg {
    fn default() -> Self {
        Self {
            mode: "browser".into(),
            addr: None,
            width: 48,
            ascii_only: false,
            cut: true,
            drawer: false,
            dialect: Dialect::EscPos,
        }
    }
}

/// Incremental ESC/POS / StarPRNT document builder.
pub struct Doc {
    buf: Vec<u8>,
    width: usize,
    ascii_only: bool,
    dialect: Dialect,
}

impl Doc {
    pub fn new(cfg: &PrinterCfg) -> Self {
        let mut d = Doc {
            buf: Vec::with_capacity(2048),
            width: cfg.width,
            ascii_only: cfg.ascii_only,
            dialect: cfg.dialect,
        };
        d.buf.extend([ESC, b'@']); // initialize
        match d.dialect {
            Dialect::EscPos => {
                if !d.ascii_only {
                    d.buf.extend([ESC, b't', 18]); // codepage: PC852 (Latin-2)
                }
            }
            Dialect::StarPrnt => {
                d.buf.push(0x18); // CAN: clear print buffer
                if !d.ascii_only {
                    d.buf.extend([ESC, GS, b't', 0x80]); // character encoding: UTF-8
                }
            }
        }
        d
    }

    pub fn align(&mut self, a: Align) -> &mut Self {
        match self.dialect {
            Dialect::EscPos => self.buf.extend([ESC, b'a', a as u8]),
            Dialect::StarPrnt => self.buf.extend([ESC, GS, b'a', a as u8]),
        }
        self
    }

    pub fn bold(&mut self, on: bool) -> &mut Self {
        match self.dialect {
            Dialect::EscPos => self.buf.extend([ESC, b'E', on as u8]),
            Dialect::StarPrnt => self.buf.extend([ESC, if on { b'E' } else { b'F' }]),
        }
        self
    }

    /// Character size: 0 = normal, 0x11 = double width+height, 0x01 = double height.
    pub fn size(&mut self, n: u8) -> &mut Self {
        match self.dialect {
            Dialect::EscPos => self.buf.extend([GS, b'!', n]),
            // ESC i n1 n2: zero-based height/width magnification.
            Dialect::StarPrnt => self.buf.extend([ESC, b'i', n & 0x0f, (n >> 4) & 0x0f]),
        }
        self
    }

    pub fn text(&mut self, s: &str) -> &mut Self {
        let encoded = encode(s, self.ascii_only, self.dialect);
        self.buf.extend(encoded);
        self
    }

    pub fn line(&mut self, s: &str) -> &mut Self {
        self.text(s);
        self.buf.push(b'\n');
        self
    }

    /// Left/right pair padded to the full line width; the left part is
    /// truncated when both won't fit.
    pub fn kv(&mut self, left: &str, right: &str) -> &mut Self {
        let lw = left.chars().count();
        let rw = right.chars().count();
        if lw + rw + 1 <= self.width {
            let pad = self.width - lw - rw;
            let s = format!("{left}{}{right}", " ".repeat(pad));
            self.line(&s)
        } else {
            let keep = self.width.saturating_sub(rw + 2).max(1);
            let left_cut: String = left.chars().take(keep).collect();
            let pad = self.width - left_cut.chars().count() - rw;
            let s = format!("{left_cut}{}{right}", " ".repeat(pad));
            self.line(&s)
        }
    }

    pub fn rule(&mut self) -> &mut Self {
        let s = "-".repeat(self.width);
        self.line(&s)
    }

    pub fn feed(&mut self, n: u8) -> &mut Self {
        match self.dialect {
            Dialect::EscPos => self.buf.extend([ESC, b'd', n]),
            Dialect::StarPrnt => self.buf.extend(std::iter::repeat(b'\n').take(n as usize)),
        }
        self
    }

    /// Partial cut — ignored by printers without a cutter.
    pub fn cut(&mut self) -> &mut Self {
        match self.dialect {
            Dialect::EscPos => self.buf.extend([GS, b'V', 66, 0]),
            // ESC d 3: feed to the cutting position, then partial cut.
            Dialect::StarPrnt => self.buf.extend([ESC, b'd', 3]),
        }
        self
    }

    /// Kick cash drawer on pin 2 (standard RJ11 drawer cable).
    pub fn drawer(&mut self) -> &mut Self {
        self.buf.extend(drawer_kick(self.dialect));
        self
    }

    /// Native QR code — model 2, ECC M. All modern receipt printers render
    /// this on-device; no bitmap fallback needed for fiscal QR sizes.
    pub fn qr(&mut self, data: &str, module_size: u8) -> &mut Self {
        let bytes = data.as_bytes();
        match self.dialect {
            Dialect::EscPos => {
                let len = bytes.len() + 3;
                let (pl, ph) = ((len & 0xff) as u8, (len >> 8) as u8);
                self.buf.extend([GS, b'(', b'k', 4, 0, 49, 65, 50, 0]); // model 2
                self.buf.extend([GS, b'(', b'k', 3, 0, 49, 67, module_size]);
                self.buf.extend([GS, b'(', b'k', 3, 0, 49, 69, 49]); // ECC M
                self.buf.extend([GS, b'(', b'k', pl, ph, 49, 80, 48]);
                self.buf.extend(bytes);
                self.buf.extend([GS, b'(', b'k', 3, 0, 49, 81, 48]); // print
            }
            Dialect::StarPrnt => {
                let (pl, ph) = ((bytes.len() & 0xff) as u8, (bytes.len() >> 8) as u8);
                self.buf.extend([ESC, GS, b'y', b'S', b'0', 2]); // model 2
                self.buf.extend([ESC, GS, b'y', b'S', b'1', 1]); // ECC M
                self.buf.extend([ESC, GS, b'y', b'S', b'2', module_size]);
                self.buf.extend([ESC, GS, b'y', b'D', b'1', 0, pl, ph]);
                self.buf.extend(bytes);
                self.buf.extend([ESC, GS, b'y', b'P']); // print
            }
        }
        self
    }

    /// Code128 (code set B) with the human-readable text below — ESC/POS only;
    /// CloudPRNT/StarPRNT printers fall back to the QR alone.
    pub fn barcode128(&mut self, data: &str) -> &mut Self {
        if self.dialect != Dialect::EscPos {
            return self;
        }
        let payload: Vec<u8> = b"{B"
            .iter()
            .copied()
            .chain(data.bytes().filter(|b| b.is_ascii_graphic()))
            .collect();
        if payload.len() > 2 && payload.len() < 200 {
            self.buf.extend([GS, b'h', 60]); // height in dots
            self.buf.extend([GS, b'w', 2]); // module width
            self.buf.extend([GS, b'H', 2]); // HRI below the bars
            self.buf.extend([GS, b'k', 73, payload.len() as u8]);
            self.buf.extend(payload);
            self.buf.push(b'\n');
        }
        self
    }

    pub fn finish(mut self, cfg: &PrinterCfg) -> Vec<u8> {
        self.feed(4);
        if cfg.cut {
            self.cut();
        }
        self.buf
    }
}

#[derive(Clone, Copy)]
pub enum Align {
    Left = 0,
    Center = 1,
    Right = 2,
}

/// Map text to the printer's encoding: CP852 for ESC/POS, native UTF-8 for
/// StarPRNT, or 7-bit ASCII transliteration for printers without Latin-2.
/// Anything unmappable degrades to a transliterated/`?` byte rather than
/// shifting the whole print job.
fn encode(s: &str, ascii_only: bool, dialect: Dialect) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c as u8);
            continue;
        }
        if ascii_only {
            out.extend(translit(c).bytes());
            continue;
        }
        match dialect {
            Dialect::StarPrnt => {
                let mut b = [0u8; 4];
                out.extend(c.encode_utf8(&mut b).bytes());
            }
            Dialect::EscPos => match cp852(c) {
                Some(b) => out.push(b),
                None => out.extend(translit(c).bytes()),
            },
        }
    }
    out
}

/// Drawer-1 kick sequence (pin 2, standard RJ11 drawer cable).
pub fn drawer_kick(dialect: Dialect) -> &'static [u8] {
    match dialect {
        Dialect::EscPos => &[ESC, b'p', 0, 25, 250],
        // ESC BEL n1 n2 sets the drive pulse width, BEL fires drawer 1.
        Dialect::StarPrnt => &[ESC, 0x07, 10, 10, 0x07],
    }
}

fn cp852(c: char) -> Option<u8> {
    Some(match c {
        'č' => 0x9f, 'Č' => 0xac,
        'ć' => 0x86, 'Ć' => 0x8f,
        'ž' => 0xa7, 'Ž' => 0xa6,
        'š' => 0xe7, 'Š' => 0xe6,
        'đ' => 0xd0, 'Đ' => 0xd1,
        'ä' => 0x84, 'Ä' => 0x8e, 'ö' => 0x94, 'Ö' => 0x99, 'ü' => 0x81, 'Ü' => 0x9a,
        'é' => 0x82, 'É' => 0x90, 'á' => 0xa0, 'í' => 0xa1, 'ó' => 0xa2, 'ú' => 0xa3,
        '§' => 0xf5, '×' => 0x9e,
        _ => return None,
    })
}

fn translit(c: char) -> &'static str {
    match c {
        'č' | 'ć' => "c",
        'Č' | 'Ć' => "C",
        'ž' => "z",
        'Ž' => "Z",
        'š' => "s",
        'Š' => "S",
        'đ' => "dj",
        'Đ' => "Dj",
        '€' => "EUR",
        '×' => "x",
        '−' | '–' | '—' => "-",
        '·' => "*",
        _ => "?",
    }
}

// ---------- receipt ----------

/// Render the fiscal receipt as an ESC/POS stream from the same data the HTML
/// receipt uses (`handlers::invoices::Receipt`).
pub fn receipt_bytes(r: &crate::handlers::invoices::Receipt, cfg: &PrinterCfg) -> Vec<u8> {
    let mut d = Doc::new(cfg);
    d.align(Align::Center)
        .bold(true)
        .line(&r.company)
        .bold(false)
        .line(&r.company_addr)
        .line(&format!("OIB: {}", r.company_oib))
        .line(&r.office);
    if !r.office_addr.is_empty() {
        d.line(&r.office_addr);
    }
    d.align(Align::Left).rule();
    d.bold(true).line(&format!("Racun br: {}", r.display_number)).bold(false);
    d.line(&r.issued);
    d.line(&format!("Operater: {} - {}", r.operator, r.payment));
    if !r.customer_name.is_empty() {
        d.rule();
        d.bold(true).line(&format!("Kupac: {}", r.customer_name)).bold(false);
        if !r.customer_addr.is_empty() {
            d.line(&r.customer_addr);
        }
        if !r.customer_oib.is_empty() {
            d.line(&format!("OIB: {}", r.customer_oib));
        }
        if !r.customer_card.is_empty() {
            d.line(&format!("Kartica: {}", r.customer_card));
        }
    }
    d.rule();
    if !r.deposit_note.is_empty() {
        d.bold(true).line(&r.deposit_note).bold(false).rule();
    }
    for (name, qty, price, total) in &r.items {
        d.line(name);
        d.kv(&format!("  {qty} x {price}"), total);
    }
    d.rule();
    if r.has_discount {
        d.kv("Medjuzbroj", &format!("{} EUR", r.subtotal));
        d.kv("Popust", &format!("-{} EUR", r.discount));
    }
    d.kv_big("UKUPNO", &format!("{} EUR", r.total));
    if !r.voucher_lines.is_empty() {
        for (label, amount, rest) in &r.voucher_lines {
            d.kv(label, &format!("{amount} EUR"));
            d.kv("  preostalo na bonu", &format!("{rest} EUR"));
        }
        if !r.rest_amount.is_empty() {
            d.kv(&r.rest_label, &format!("{} EUR", r.rest_amount));
        }
    }
    if !r.tip.is_empty() {
        // Shorter label on 58 mm paper so the amount is never clipped.
        let label = if cfg.width < 42 { "Napojnica (izvan rn)" } else { "Napojnica (nije u racunu)" };
        d.kv(label, &format!("{} EUR", r.tip));
        // What the terminal / the drawer actually takes: receipt + tip.
        d.bold(true).kv(&r.charge_label, &format!("{} EUR", r.charge)).bold(false);
    }
    if !r.tendered.is_empty() {
        d.kv("Uplaceno", &format!("{} EUR", r.tendered));
        d.kv("Povrat", &format!("{} EUR", r.change));
    }
    if r.vat_liable {
        for (rate, base, amount) in &r.vat_lines {
            d.kv(&format!("Osnovica {rate}"), base);
            d.kv(&format!("PDV {rate}"), amount);
        }
    } else {
        d.line("Porezni obveznik nije u sustavu PDV-a.");
    }
    d.rule();
    if !r.zki.is_empty() {
        d.line(&format!("ZKI: {}", r.zki));
    }
    // The JIR label prints even while the value is pending (offline
    // fiscalization): the customer sees the slot the JIR belongs into.
    if !r.zki.is_empty() || !r.jir.is_empty() {
        d.line(&format!("JIR: {}", r.jir));
    }
    if !r.qr_data.is_empty() {
        d.align(Align::Center).qr(&r.qr_data, 5).align(Align::Left);
    }
    d.align(Align::Center).line("Hvala na kupnji!").align(Align::Left);
    with_drawer_kick(d.finish(cfg), cfg)
}

/// Prefix the job with the drawer-kick sequence when the register is
/// configured to open the drawer on print (the kick goes first so the drawer
/// pops while the paper is still coming out).
fn with_drawer_kick(mut bytes: Vec<u8>, cfg: &PrinterCfg) -> Vec<u8> {
    if cfg.drawer {
        let seq = drawer_kick(cfg.dialect);
        let mut kick = Vec::with_capacity(bytes.len() + seq.len());
        kick.extend(seq);
        kick.extend(bytes.drain(..));
        bytes = kick;
    }
    bytes
}

/// A job that only kicks the drawer — for testing the drawer cable from the
/// printer page, independent of the "open drawer on print" setting.
pub fn drawer_only_bytes(cfg: &PrinterCfg) -> Vec<u8> {
    let mut v = vec![ESC, b'@'];
    v.extend(drawer_kick(cfg.dialect));
    v
}

impl Doc {
    /// kv() at double character size: the effective line width halves.
    /// When the pair does not fit the halved line (58 mm paper = 32 columns,
    /// so 16 at double width) it falls back to double height only, so
    /// "UKUPNO 1.234,56 EUR" never gets clipped to "UKUP".
    fn kv_big(&mut self, left: &str, right: &str) -> &mut Self {
        let full = self.width;
        let needed = left.chars().count() + right.chars().count() + 1;
        if needed <= full / 2 {
            self.size(0x11);
            self.width = full / 2;
        } else {
            self.size(0x01);
        }
        self.kv(left, right);
        self.width = full;
        self.size(0);
        self
    }
}

// ---------- printer test slip ----------

/// The "Testni ispis" slip: exercises everything a real receipt uses —
/// Croatian characters, line width, bold / double size, QR, cut and drawer —
/// and prints the settings it was produced with, so a wrong width or
/// codepage is diagnosable from the paper alone.
pub struct TestSlip {
    pub company: String,
    pub office: String,
    pub register: String,
    pub date: String,
    pub operator: String,
    /// Delivery path as printed, ASCII-safe ("mrezni 192.168.1.50:9100").
    pub mode_label: String,
    pub qr_data: String,
}

pub fn test_slip_bytes(t: &TestSlip, cfg: &PrinterCfg) -> Vec<u8> {
    let mut d = Doc::new(cfg);
    // Labels stay ASCII so the slip is readable even when the codepage is
    // wrong; the dedicated lines below are the diacritics test.
    d.align(Align::Center).size(0x11).bold(true).line("TEST PISACA").bold(false).size(0);
    d.line(&t.company)
        .line(&format!("{} - {}", t.office, t.register))
        .line(&t.date)
        .align(Align::Left)
        .rule();
    d.kv("Nacin ispisa", &t.mode_label);
    d.kv(
        "Sirina",
        &format!("{} zn. ({} mm)", cfg.width, if cfg.width >= 42 { 80 } else { 58 }),
    );
    d.kv("Znakovi", if cfg.ascii_only { "ASCII (c s z)" } else { "CP852 (c c z s dj)" });
    d.kv("Rez papira", if cfg.cut { "da" } else { "ne" });
    d.kv("Ladica uz ispis", if cfg.drawer { "da" } else { "ne" });
    d.rule();
    d.line("Hrvatski znakovi:");
    d.line("  čćžšđ ČĆŽŠĐ");
    d.line("  Šišanje, četka, đon, žlica");
    d.rule();
    // Column ruler: a wrong printer_width shows up as a wrapped or clipped
    // line, and the count printed under it says what the app assumes.
    let ruler: String = (1..=cfg.width)
        .map(|i| char::from_digit((i % 10) as u32, 10).unwrap_or('?'))
        .collect();
    d.line(&ruler);
    d.line(&format!("^ {} znakova u retku", cfg.width));
    d.rule();
    d.bold(true).line("Podebljano").bold(false);
    d.size(0x01).line("Dvostruka visina").size(0);
    d.kv_big("UKUPNO", "12,34 EUR");
    d.rule();
    if !t.qr_data.is_empty() {
        d.align(Align::Center).qr(&t.qr_data, 5).align(Align::Left);
    }
    d.line(&format!("Ispisao: {}", t.operator));
    d.align(Align::Center)
        .line("Ako je ovo citljivo,")
        .line("pisac je ispravno postavljen.")
        .align(Align::Left);
    with_drawer_kick(d.finish(cfg), cfg)
}

// ---------- generic business document (otpremnica, primka, …) ----------

/// A thermal rendering of any business document: title + header lines,
/// key/value meta, item lines and totals. Shared by the stock documents
/// and the order printout.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub struct SimpleDoc {
    pub title: String,               // "OTPREMNICA OTP-3/2026"
    pub header: Vec<String>,         // issuer block, centered
    pub meta: Vec<(String, String)>, // ("Prima", "Salon Centar")
    /// name, left detail ("2 x 12,50"), right value ("25,00") — value may be "".
    pub items: Vec<(String, String, String)>,
    pub totals: Vec<(String, String)>,
    pub footer: String,
}

pub fn simple_doc_bytes(sd: &SimpleDoc, cfg: &PrinterCfg) -> Vec<u8> {
    simple_doc_bytes_ext(sd, cfg, true)
}

/// `cut = false` ends the document with a short feed and no cut, so the
/// next document printed in the same job stays on the same slip.
pub fn simple_doc_bytes_ext(sd: &SimpleDoc, cfg: &PrinterCfg, cut: bool) -> Vec<u8> {
    let mut d = Doc::new(cfg);
    d.align(Align::Center).bold(true);
    d.line(&sd.title);
    d.bold(false);
    for h in &sd.header {
        d.line(h);
    }
    d.align(Align::Left).rule();
    for (k, v) in &sd.meta {
        d.kv(k, v);
    }
    if !sd.meta.is_empty() {
        d.rule();
    }
    for (name, detail, value) in &sd.items {
        d.line(name);
        if !detail.is_empty() || !value.is_empty() {
            d.kv(&format!("  {detail}"), value);
        }
    }
    d.rule();
    for (k, v) in &sd.totals {
        d.bold(true);
        d.kv(k, v);
        d.bold(false);
    }
    if !sd.footer.is_empty() {
        d.rule();
        d.line(&sd.footer);
    }
    if cut {
        d.finish(cfg)
    } else {
        d.feed(2);
        d.buf
    }
}

/// Potvrda o napojnici: a short slip tying a tip to its receipt (printed
/// when the tip is recorded after the sale; the terminal slip is stapled to it).
pub fn tip_slip_bytes(t: &crate::handlers::invoices::TipSlip, cfg: &PrinterCfg) -> Vec<u8> {
    let status = match t.state.as_str() {
        "ok" => "Prijavljena Poreznoj upravi.",
        "pending" => "Prijava Poreznoj upravi u tijeku.",
        "error" => "Prijava Poreznoj upravi se ponavlja.",
        _ => "",
    };
    let sd = SimpleDoc {
        title: "POTVRDA O NAPOJNICI".into(),
        header: vec![t.company.clone(), t.company_addr.clone(), format!("OIB: {}", t.company_oib), t.office.clone()],
        meta: vec![
            ("Uz racun br".into(), t.display_number.clone()),
            ("Racun izdan".into(), t.issued.clone()),
            ("Napojnica primljena".into(), t.recorded.clone()),
            ("Operater".into(), t.operator.clone()),
            ("Nacin placanja".into(), t.method.to_string()),
        ],
        items: vec![],
        totals: vec![("NAPOJNICA".into(), format!("{} EUR", t.tip))],
        footer: format!(
            "Napojnica nije dio racuna i ne ulazi u promet.{}{}",
            if status.is_empty() { String::new() } else { format!(" {status}") },
            if t.jir.is_empty() { String::new() } else { format!(" JIR racuna: {}", t.jir) }
        ),
    };
    simple_doc_bytes(&sd, cfg)
}

// ---------- register (cash drawer) report ----------

pub struct RegisterReport {
    pub company: String,
    pub office: String,
    pub register: String,
    pub date: String,
    pub operator: String,
    pub by_payment: Vec<(String, String, i64)>, // label, amount, count
    pub total: String,
    pub invoice_count: i64,
    /// Napojnice today, per payment method (outside the utržak).
    pub tips: Vec<(String, String)>,
    pub movements: Vec<(String, String, String)>, // time, kind, amount
    pub cash: String,
}

pub fn register_report_bytes(r: &RegisterReport, cfg: &PrinterCfg) -> Vec<u8> {
    let mut d = Doc::new(cfg);
    d.align(Align::Center)
        .bold(true)
        .line("PROMET BLAGAJNE")
        .bold(false)
        .line(&r.company)
        .line(&format!("{} - {}", r.office, r.register))
        .line(&r.date)
        .align(Align::Left)
        .rule();
    d.line(&format!("Ispisao: {}", r.operator));
    d.rule();
    d.bold(true).line("Promet po nacinu placanja").bold(false);
    for (label, amount, count) in &r.by_payment {
        d.kv(&format!("{label} ({count})"), &format!("{amount} EUR"));
    }
    d.rule();
    d.kv_big("UKUPNO", &format!("{} EUR", r.total));
    d.kv("Broj racuna", &r.invoice_count.to_string());
    if !r.tips.is_empty() {
        d.rule();
        d.bold(true).line("Napojnice (izvan utrska)").bold(false);
        for (label, amount) in &r.tips {
            d.kv(label, &format!("{amount} EUR"));
        }
    }
    d.rule();
    if !r.movements.is_empty() {
        d.bold(true).line("Blagajnicki dnevnik (danas)").bold(false);
        for (time, kind, amount) in &r.movements {
            d.kv(&format!("{time} {kind}"), &format!("{amount} EUR"));
        }
        d.rule();
    }
    d.size(0x01).kv("Gotovina u blagajni", &format!("{} EUR", r.cash));
    d.size(0);
    d.finish(cfg)
}

// ---------- poklon bon ----------

/// The voucher itself (the bearer document the customer keeps).
pub struct VoucherSlip {
    pub issuer: Vec<String>,   // company name, address, OIB
    pub number: String,        // PB-17/2026
    pub amount: String,        // "50,00"
    pub label: String,         // optional ("Hair Filler tretman")
    pub code_fmt: String,      // SM-A7K3-9Q2X-M
    pub code_raw: String,      // canonical, for the barcode
    pub qr_data: String,       // verification URL
    pub recipient: String,
    pub message: String,
    pub valid_until: String,   // "26.08.2027."
    pub valid_in: String,      // "Vrijedi u svim salonima Studio Marcela"
    pub terms: Vec<String>,
}

pub fn voucher_bytes(v: &VoucherSlip, cfg: &PrinterCfg) -> Vec<u8> {
    let mut d = Doc::new(cfg);
    d.align(Align::Center);
    for (i, line) in v.issuer.iter().enumerate() {
        if i == 0 {
            d.bold(true).line(line).bold(false);
        } else {
            d.line(line);
        }
    }
    d.rule();
    d.size(0x11).bold(true).line("POKLON BON").bold(false).size(0);
    if !v.label.is_empty() {
        d.line(&v.label);
    }
    d.feed(1);
    d.size(0x11).bold(true).line(&format!("{} EUR", v.amount)).bold(false).size(0);
    d.feed(1);
    d.align(Align::Left).rule();
    if !v.recipient.is_empty() {
        d.kv("Za", &v.recipient);
    }
    if !v.message.is_empty() {
        d.line(&v.message);
    }
    d.kv("Broj bona", &v.number);
    d.kv("Vrijedi do", &v.valid_until);
    d.rule();
    d.align(Align::Center);
    d.size(0x01).bold(true).line(&v.code_fmt).bold(false).size(0);
    d.barcode128(&v.code_raw);
    if !v.qr_data.is_empty() {
        d.qr(&v.qr_data, 6);
    }
    d.line(&v.valid_in);
    d.align(Align::Left).rule();
    for t in &v.terms {
        d.line(t);
    }
    d.finish(cfg)
}

// ---------- web shop pickup slip ----------

/// "Rezervacija web narudžbe": printed in the pickup salon the moment the
/// shop registers a paid order (or its cancellation), so the goods are packed
/// before the customer walks in. The order code doubles as the pickup token
/// (it is in the customer's confirmation e-mail); the QR opens the order in
/// the POS so "Preuzeto" is one scan away.
pub struct WebOrderSlip {
    pub office: String,
    pub order_ref: String,
    pub created: String, // "22.09.2026. 10:15"
    pub customer: String,
    pub phone: String,
    pub note: String,
    /// qty, name, in stock at this office
    pub lines: Vec<(i64, String, bool)>,
    pub total: String, // "45,00"
    pub transfer_needed: bool,
    pub cancelled: bool,
    pub qr_data: String,
}

pub fn web_order_slip_bytes(w: &WebOrderSlip, cfg: &PrinterCfg) -> Vec<u8> {
    let mut d = Doc::new(cfg);
    d.align(Align::Center).bold(true).line("STUDIO MARCELA").bold(false).line(&w.office).rule();
    if w.cancelled {
        d.size(0x11).bold(true).line("OTKAZANA").line("WEB NARUDŽBA").bold(false).size(0);
    } else {
        d.size(0x11).bold(true).line("REZERVACIJA").line("WEB NARUDŽBE").bold(false).size(0);
    }
    d.feed(1);
    d.size(0x11).bold(true).line(&w.order_ref).bold(false).size(0);
    d.feed(1);
    d.align(Align::Left).rule();
    d.kv("Kupac", &w.customer);
    if !w.phone.is_empty() {
        d.kv("Mobitel", &w.phone);
    }
    d.kv("Naručeno", &w.created);
    if !w.note.is_empty() {
        d.line("Napomena kupca:");
        d.line(&format!("  {}", w.note));
    }
    d.rule();
    for (qty, name, at_office) in &w.lines {
        d.bold(true).line(&format!("{qty} x {name}")).bold(false);
        if !at_office {
            d.line("    ! NIJE NA ZALIHI OVDJE - prijenos");
        }
    }
    d.rule();
    d.kv_big("Plaćeno online", &format!("{} EUR", w.total));
    d.rule();
    if w.cancelled {
        d.bold(true).line("Narudžba je otkazana.").bold(false);
        d.line("Ako je roba već pripremljena,");
        d.line("vrati je na policu.");
    } else {
        if w.transfer_needed {
            d.bold(true).line("PRIJENOS: dio robe nije ovdje.").bold(false);
            d.line("Naruči prijenos iz drugog salona");
            d.line("i javi kupcu kad stigne.");
        } else {
            d.bold(true).line("Pripremi i odloži za kupca.").bold(false);
        }
        d.feed(1);
        d.line("Predaja uz KOD NARUDŽBE iz");
        d.line("potvrde (e-mail / mobitel) ILI");
        d.line("osobnu iskaznicu na ime kupca.");
        d.feed(1);
        d.line("Pri predaji: POS > Web narudžbe");
        d.line("> Preuzeto (skida zalihu).");
    }
    if !w.qr_data.is_empty() {
        d.feed(1);
        d.align(Align::Center).qr(&w.qr_data, 6);
        d.line("Skeniraj = otvori narudžbu u POS-u").align(Align::Left);
    }
    d.finish(cfg)
}
