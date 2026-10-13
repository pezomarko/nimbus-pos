use rust_decimal::prelude::*;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Payment methods with their fiscalization symbol (NacinPlac).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[sqlx(type_name = "payment_method", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum PaymentMethod {
    Cash,
    Card,
    Transfer,
    Cheque,
    Other,
}

impl PaymentMethod {
    pub fn fiscal_symbol(&self) -> &'static str {
        match self {
            PaymentMethod::Cash => "G",
            PaymentMethod::Card => "K",
            PaymentMethod::Transfer => "T",
            PaymentMethod::Cheque => "C",
            PaymentMethod::Other => "O",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            PaymentMethod::Cash => "Gotovina",
            PaymentMethod::Card => "Kartica",
            PaymentMethod::Transfer => "Transakcijski račun",
            PaymentMethod::Cheque => "Ček",
            PaymentMethod::Other => "Ostalo",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "cash" => Some(Self::Cash),
            "card" => Some(Self::Card),
            "transfer" => Some(Self::Transfer),
            "cheque" => Some(Self::Cheque),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            PaymentMethod::Cash => "cash",
            PaymentMethod::Card => "card",
            PaymentMethod::Transfer => "transfer",
            PaymentMethod::Cheque => "cheque",
            PaymentMethod::Other => "other",
        }
    }
}

/// Prices are gross (VAT-inclusive). Split a gross amount into (net, vat)
/// for a given rate, HALF_UP to 2 decimals — same math as the legacy system
/// but with a per-product rate instead of a hardcoded 25%.
pub fn vat_split(gross: Decimal, rate_pct: Decimal) -> (Decimal, Decimal) {
    let divisor = Decimal::ONE + rate_pct / Decimal::from(100);
    let net = (gross / divisor).round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    (net, gross - net)
}

pub fn round2(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// Format for money display: "1.234,56" (hr-HR style).
pub fn eur(v: Decimal) -> String {
    let neg = v.is_sign_negative();
    let v = round2(v.abs());
    let s = format!("{v:.2}"); // 1234.56
    let (int, frac) = s.split_once('.').unwrap_or((&s, "00"));
    let mut grouped = String::new();
    let digits: Vec<char> = int.chars().collect();
    for (i, c) in digits.iter().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(*c);
    }
    format!("{}{},{}", if neg { "-" } else { "" }, grouped, frac)
}

/// One line of a POS cart, round-tripped through the HTMX form (stateless server).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CartLine {
    pub product_id: i64,
    pub name: String,
    pub unit_price: Decimal,
    pub vat_rate: Decimal,
    pub qty: Decimal,
    pub is_service: bool,
    /// Predujam (deposit) being taken: a temporary line (negative id) that
    /// checkout turns into a `deposits` row bound to the cart's customer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deposit: bool,
}

impl CartLine {
    pub fn line_total(&self) -> Decimal {
        round2(self.unit_price * self.qty)
    }
}

/// Serialize the cart into the hidden form field (JSON, compact).
pub fn encode_cart(lines: &[CartLine]) -> String {
    serde_json::to_string(lines).unwrap_or_else(|_| "[]".into())
}

pub fn decode_cart(raw: &str) -> Vec<CartLine> {
    serde_json::from_str(raw).unwrap_or_default()
}
