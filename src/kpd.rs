//! KPD 2025 (Klasifikacija proizvoda po djelatnostima) auto-mapping.
//!
//! Fiskalizacija 2.0 rule HR-BR-25: every eRačun line MUST carry a 6-digit
//! KPD code (UBL `ItemClassificationCode listID="CG"`). Users won't classify
//! hundreds of articles by hand, so this module maps product names to codes
//! with an ordered keyword rule table curated for the businesses on this
//! system (hair/beauty salons, vehicle service, IT services, cosmetics
//! retail/wholesale).
//!
//! KPD 2025 is derived from CPA 2.2 and RENUMBERS old CPA 2008/2.1 groups —
//! hairdressing moved 96.02 → 96.21, vehicle repair 45.20 → 95.31. Codes
//! below were verified against the published KPD 2025 list; when adding
//! rules, look codes up (e.g. kpd.informacija.hr), don't guess from CPA.
//!
//! Matching is diacritic- and case-insensitive ("ŠIŠANJE" matches "sisanje").
//! Rule order matters: first hit wins, so specific rules (vehicle A/C
//! "klima") must precede broad ones (hair "boja" — "PUNJENJE KLIME SA BOJOM"
//! is a tyre-shop service, not a dye job).

use sqlx::PgPool;
use std::sync::LazyLock;

/// Last-resort code for ad-hoc lines nothing matched: "Ostale raznovrsne
/// usluge, d. n.". Custom POS lines are near-always services here.
pub const FALLBACK_SERVICE: &str = "96.99.09";

/// The complete KPD 2025 leaf list — all 3,359 six-digit codes valid on an
/// eRačun line — embedded at build time as (code, name, normalized name).
/// Regenerate data/kpd2025.json from the DZS list when the classification
/// is revised (snapshot source: kpd.informacija.hr/kpdData.js).
static LIST: LazyLock<Vec<(String, String, String)>> = LazyLock::new(|| {
    let raw: Vec<(String, String)> =
        serde_json::from_str(include_str!("../data/kpd2025.json")).expect("kpd2025.json");
    raw.into_iter()
        .map(|(code, name)| {
            let norm = normalize(&name);
            (code, name, norm)
        })
        .collect()
});

/// Official name of a KPD code, if it exists in the current list.
pub fn name_of(code: &str) -> Option<&'static str> {
    let list: &'static Vec<(String, String, String)> = &LIST;
    list.iter().find(|(c, _, _)| c == code).map(|(_, n, _)| n.as_str())
}

/// Search the full list. Digit queries prefix-match the code ("96.2" →
/// hairdressing group); text queries must contain every term, diacritic-
/// and case-insensitive ("kozmeticki tret" finds "Kozmetički tretmani…").
pub fn search(query: &str, limit: usize) -> Vec<(&'static str, &'static str)> {
    let list: &'static Vec<(String, String, String)> = &LIST;
    let q = normalize(query);
    let q = q.trim();
    if q.is_empty() {
        return Vec::new();
    }
    if q.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return list
            .iter()
            .filter(|(code, _, _)| code.starts_with(q))
            .take(limit)
            .map(|(code, name, _)| (code.as_str(), name.as_str()))
            .collect();
    }
    let terms: Vec<&str> = q.split_whitespace().collect();
    list.iter()
        .filter(|(_, _, norm)| terms.iter().all(|t| norm.contains(t)))
        .take(limit)
        .map(|(code, name, _)| (code.as_str(), name.as_str()))
        .collect()
}

/// Lowercase + fold Croatian diacritics so keywords can be plain ASCII.
fn normalize(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| match c {
            'č' | 'ć' => 'c',
            'š' => 's',
            'ž' => 'z',
            'đ' => 'd',
            _ => c,
        })
        .collect()
}

/// (any-of keywords, KPD 2025 code); checked top to bottom, first hit wins.
type Rules = &'static [(&'static [&'static str], &'static str)];

/// Services. Vehicle rules precede salon rules (keyword overlap), gendered
/// hair rules precede the generic hair bucket.
const SERVICE_RULES: Rules = &[
    // Vehicle service (KPD 95.31, ex-CPA 45.20)
    (&["senzor", "dijagnoz", "kompjuter test", "elektricn"], "95.31.12"),
    (&["teretn"], "95.31.21"),
    (&["pneumatik", "kotac", "naplat", "balans", "vulkaniz", "guma"], "95.31.13"),
    (&["klim", "vozil", "automehani", "kompresij", "auspuh", "kocnic", "servis"], "95.31.11"),
    // Beauty (96.22) before hair: "BOJANJE OBRVA" is a brow, not a hair, job
    (&["trepavic", "obrv", "nausnic", "make up", "makeup", "make-up", "sminka", "manikur", "pedikur", "depilacij", "nokt"], "96.22.01"),
    // On-location work (wedding hair at the venue etc.)
    (&["na terenu", "kod kuce"], "96.21.13"),
    // Hairdressing, men/boys
    (&["musko", "muskarc", "fade", "masinic", "brijanj", "fazon"], "96.21.12"),
    // Hairdressing, women/girls — the salon's big bucket. Keywords are
    // STEMS: Croatian declension means "šišanje/šišanja", "boja/boje/bojom"
    // — match the invariant prefix, not the nominative.
    (
        &[
            "sisanj", "frizur", "frizer", "feniranj", "fen ", "boj", "pramen", "preljev",
            "izrast", "kosa", "kose", "kosu", "vlasist", "tretman", "maska", "pakung",
            "ampul", "pletenic", "ekstenzij", "trajna", "kovrc", "pranje", "susenje",
            "tanjenje", "rascesljavan", "nadoplata", "silky", "eslabondexx", "btx",
            "ph-c5", "rixos", "paket", "popust", "stajling", "pegl", "figar",
        ],
        "96.21.11",
    ),
    // Delivery-fee lines (courier, other)
    (&["dostav"], "53.20.09"),
    // Nimbus lines: IT development, advertising, consulting
    (&["softver", "aplikacij", "programir", "projekt", "translation", "razvoj"], "62.10.11"),
    (&["promidzb", "reklam", "marketing", "oglasavanj", "prom."], "73.11.01"),
    (&["savjetovanj"], "70.20.30"),
];

/// Goods. Hair cosmetics dominate; IT rules catch dev items mis-flagged as
/// goods ("Rad na projektu … (1h)").
const GOODS_RULES: Rules = &[
    (&["softver", "aplikacij", "programir", "projekt", "translation", "razvoj"], "62.10.11"),
    // Shampoos, hair lacquers, perm/straightening preparations
    (&["sampon", "shampoo", "lak za kosu", "ondulat", "fixing", "ravnanje"], "20.42.16"),
    // Make-up preparations (lips/eyes)
    (&["make up", "makeup", "make-up", "sminka", "ruz "], "20.42.12"),
    // Other lotions & preparations for hair: dyes, developers, bleach,
    // masks, balms, serums, oils, styling (stems — see SERVICE_RULES)
    (
        &[
            "color", "boj", "hidrogen", "izbjelji", "bleach", "dust", "maska", "mask",
            "balm", "balzam", "serum", "ulje", "oil", "losion", "lotion", "emulzij",
            "pjena", "gel", "sjaj", "vosak", "wax", "paste", "pasta", "fluid", "phial",
            "ampul", "krema", "sprej", "spray", "kondicioner", "conditioning", "bath",
            "treatment", "tretman", "rescue", "njega", "kosu", "kose", "kosa", "web",
        ],
        "20.42.17",
    ),
    (&["dostav"], "53.20.09"),
    // Anything else cosmetic-ish sold in a salon
    (&["silky", "kozmeti"], "20.42.15"),
];

fn find(rules: Rules, normalized: &str) -> Option<&'static str> {
    rules
        .iter()
        .find(|(kws, _)| kws.iter().any(|kw| normalized.contains(kw)))
        .map(|(_, code)| *code)
}

/// Suggest a KPD 2025 code for a product name. The `is_service` flag picks
/// the primary rule table; the other table is consulted as a fallback so
/// mis-flagged articles still classify.
pub fn suggest(name: &str, is_service: bool) -> Option<&'static str> {
    let n = normalize(name);
    let (primary, secondary) = if is_service {
        (SERVICE_RULES, GOODS_RULES)
    } else {
        (GOODS_RULES, SERVICE_RULES)
    };
    find(primary, &n).or_else(|| find(secondary, &n))
}

/// Startup backfill: classify every product still lacking a KPD code.
/// Only touches empty values, so manual corrections always stick.
pub async fn backfill(pool: &PgPool) {
    let rows: Vec<(i64, String, bool)> =
        match sqlx::query_as("SELECT id, name, is_service FROM products WHERE kpd = ''")
            .fetch_all(pool)
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::error!(error = %e, "KPD backfill query failed");
                return;
            }
        };
    if rows.is_empty() {
        return;
    }
    let (mut filled, mut unmatched) = (0u32, Vec::new());
    for (id, name, is_service) in rows {
        match suggest(&name, is_service) {
            Some(code) => {
                if let Err(e) = sqlx::query("UPDATE products SET kpd = $2 WHERE id = $1")
                    .bind(id)
                    .bind(code)
                    .execute(pool)
                    .await
                {
                    tracing::error!(product = id, error = %e, "KPD backfill update failed");
                } else {
                    filled += 1;
                }
            }
            None => unmatched.push(name),
        }
    }
    tracing::info!(filled, unmatched = unmatched.len(), "KPD backfill done");
    for name in unmatched.iter().take(20) {
        tracing::warn!(name, "no KPD rule matched — set the code manually in the product editor");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn salon_services_map_by_gender() {
        assert_eq!(suggest("ŽENSKO ŠIŠANJE - duga", true), Some("96.21.11"));
        assert_eq!(suggest("MUŠKO ŠIŠANJE MAŠINICOM", true), Some("96.21.12"));
        assert_eq!(suggest("DJEČJE ŠIŠANJE - MUŠKO (do 10 g.)", true), Some("96.21.12"));
        assert_eq!(suggest("FEN FRIZURA - poluduga", true), Some("96.21.11"));
    }

    #[test]
    fn beauty_beats_hair_keywords() {
        assert_eq!(suggest("MODERNO BOJANJE OBRVA", true), Some("96.22.01"));
        assert_eq!(suggest("UGRADNJA TREPAVICA", true), Some("96.22.01"));
        assert_eq!(suggest("Svečani Make up", true), Some("96.22.01"));
    }

    #[test]
    fn vehicle_service_beats_hair_keywords() {
        // "SA BOJOM" must not classify a tyre-shop A/C service as hair dye
        assert_eq!(suggest("PUNJENJE KLIME SA BOJOM R-134a do 500g", true), Some("95.31.11"));
        assert_eq!(
            suggest("ZAMJENA PNEUMATIKA VOZILA (demontaža i montaža) naplatak 16\"-17\"", true),
            Some("95.31.13")
        );
        assert_eq!(suggest("UGRADNJA SENZORA", true), Some("95.31.12"));
        assert_eq!(
            suggest("POSLOVI NA ODRŽAVANJU automehanika na teretnim vozilima za 1sat", true),
            Some("95.31.21")
        );
    }

    #[test]
    fn goods_map_to_cosmetics() {
        assert_eq!(suggest("Silky Anti Yellow Shampoo 200ml", false), Some("20.42.16"));
        assert_eq!(suggest("Silky Color 7.34 100ml", false), Some("20.42.17"));
        assert_eq!(suggest("Hidrogen 20 vol. 6%", false), Some("20.42.17"));
        assert_eq!(suggest("Izbjeljivač- plavi", false), Some("20.42.17"));
        assert_eq!(suggest("Lak za kosu - čvrsti", false), Some("20.42.16"));
    }

    #[test]
    fn misflagged_items_fall_through_to_other_table() {
        // dev-hours sold as "goods"
        assert_eq!(suggest("Rad na projektu Kybermart (1h)", false), Some("62.10.11"));
        // service wording on a goods row
        assert_eq!(suggest("Make up to go", false), Some("20.42.12"));
    }

    #[test]
    fn croatian_declension_matches_via_stems() {
        assert_eq!(suggest("KLASIČNA MAKSIMALNA PROMJENA ŠIŠANJA", true), Some("96.21.11"));
        assert_eq!(suggest("NANOŠENJE VLASTITE BOJE", true), Some("96.21.11"));
        assert_eq!(suggest("Magenta Frizer To Go", true), Some("96.21.11"));
        assert_eq!(suggest("Skidač boje s lica", false), Some("20.42.17"));
    }

    #[test]
    fn perm_solutions_and_delivery() {
        assert_eq!(suggest("Ondulate 1 500ml", false), Some("20.42.16"));
        assert_eq!(suggest("troskovi dostave kom", false), Some("53.20.09"));
    }

    #[test]
    fn unknown_names_return_none() {
        assert_eq!(suggest("Poklon bon 50 €", true), None);
    }

    #[test]
    fn list_search_by_code_prefix_and_terms() {
        assert_eq!(name_of("96.21.11"), Some("Frizerske usluge za žene i djevojčice"));
        let by_code = search("96.21", 10);
        assert!(by_code.iter().any(|(c, _)| *c == "96.21.12"));
        // diacritic-insensitive term search
        let by_terms = search("kozmeticki tret", 10);
        assert!(by_terms.iter().any(|(c, _)| *c == "96.22.01"));
        assert!(search("", 10).is_empty());
    }
}
