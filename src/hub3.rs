//! HUB3 / HUB3A 2D barcode payment message (HUB "Uputa za izradu 2D barkoda
//! na nalozima za plaćanje"): LF-separated fields, fixed order, restricted
//! charset, UTF-8 byte-length limits. Encoded into PDF417 with error
//! correction level 4 and binary (byte) compaction per the spec.

/// One payment order; all strings already human-readable (the builder
/// sanitizes charset and truncates to the field limits).
#[derive(Clone)]
pub struct Hub3 {
    pub amount_cents: i64,
    /// Payer: name, address, city — max 30/27/27 bytes.
    pub payer: [String; 3],
    /// Receiver: name, address, city — max 25/25/27 bytes.
    pub receiver: [String; 3],
    pub iban: String,
    /// Two digits, e.g. "00"; rendered as "HR00".
    pub model: String,
    /// Poziv na broj, max 22.
    pub reference: String,
    /// Šifra namjene (4 chars) or empty.
    pub purpose: String,
    /// Opis plaćanja, max 35.
    pub description: String,
}

/// Charset allowed by the HUB3 spec. Croatian diacritics are allowed (and
/// count as their UTF-8 byte length); everything else becomes a space.
fn sanitize(s: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' => c,
            ' ' | ',' | '.' | ':' | '-' | '+' | '?' | '\'' | '/' | '(' | ')' => c,
            'Š' | 'Đ' | 'Č' | 'Ć' | 'Ž' | 'š' | 'đ' | 'č' | 'ć' | 'ž' => c,
            '&' => '+',
            _ => ' ',
        };
        if out.len() + c.len_utf8() > max_bytes {
            break;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// Poziv na broj (model HR00): digit groups joined by dashes — letters and
/// other separators collapse ("1457/DUB/4" → "1457-4").
fn sanitize_reference(s: &str, max_bytes: usize) -> String {
    let mut out = s
        .split(|c: char| !c.is_ascii_digit())
        .filter(|seg| !seg.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    out.truncate(max_bytes);
    out.trim_matches('-').to_string()
}

/// Public helper: the poziv na broj (model HR00) a document number becomes
/// ("PB-2/2026" → "2-2026"), so it can be printed next to the barcode.
pub fn reference_hr00(number: &str) -> String {
    sanitize_reference(number, 22)
}

impl Hub3 {
    /// The exact byte content of the PDF417 barcode.
    pub fn barcode_text(&self) -> String {
        format!(
            "HRVHUB30\nEUR\n{:015}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\nHR{}\n{}\n{}\n{}\n",
            self.amount_cents,
            sanitize(&self.payer[0], 30),
            sanitize(&self.payer[1], 27),
            sanitize(&self.payer[2], 27),
            sanitize(&self.receiver[0], 25),
            sanitize(&self.receiver[1], 25),
            sanitize(&self.receiver[2], 27),
            self.iban.trim(),
            self.model,
            sanitize_reference(&self.reference, 22),
            self.purpose.trim(),
            sanitize(&self.description, 35),
        )
    }

    /// Encoded PDF417 symbol (EC level 4, 9 data columns — the usual HUB3A
    /// geometry, ~2:1 wider than tall at 3-module row height).
    pub fn barcode(&self) -> Result<crate::pdf417::Pdf417, String> {
        crate::pdf417::encode(self.barcode_text().as_bytes(), 4, 9)
    }

    /// Poziv na broj exactly as it appears in the barcode.
    pub fn reference(&self) -> String {
        sanitize_reference(&self.reference, 22)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Hub3 {
        Hub3 {
            amount_cents: 12345,
            payer: ["Pero Perić".into(), "Ilica 1".into(), "10000 Zagreb".into()],
            receiver: ["Firma d.o.o.".into(), "Trg 2".into(), "10000 Zagreb".into()],
            iban: "HR5223600001102119448".into(),
            model: "00".into(),
            reference: "846-4-1".into(),
            purpose: String::new(),
            description: "Račun 846/4/1".into(),
        }
    }

    #[test]
    fn message_layout() {
        let text = sample().barcode_text();
        let fields: Vec<&str> = text.split('\n').collect();
        assert_eq!(fields[0], "HRVHUB30");
        assert_eq!(fields[1], "EUR");
        assert_eq!(fields[2], "000000000012345");
        assert_eq!(fields[3], "Pero Perić");
        assert_eq!(fields[9], "HR5223600001102119448");
        assert_eq!(fields[10], "HR00");
        assert_eq!(fields[11], "846-4-1");
        assert_eq!(fields[12], "");
        assert_eq!(fields[13], "Račun 846/4/1");
        assert_eq!(fields.len(), 15); // trailing LF
        assert_eq!(fields[14], "");
    }

    #[test]
    fn sanitizer_limits() {
        assert_eq!(sanitize("A*B\"C", 30), "A B C");
        assert_eq!(sanitize("Žžžžž", 4), "Žž"); // 2 bytes each
        assert_eq!(sanitize_reference("1457/DUB/4", 22), "1457-4");
        let h = sample();
        assert!(h.barcode().is_ok());
    }
}
