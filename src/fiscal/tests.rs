use super::*;
use openssl::asn1::Asn1Time;
use openssl::hash::MessageDigest;
use openssl::pkey::PKey;
use openssl::rsa::Rsa;
use openssl::sign::Verifier;
use openssl::x509::{X509Builder, X509NameBuilder};
use rust_decimal_macros::dec;

fn test_context() -> FiscalContext {
    let rsa = Rsa::generate(2048).unwrap();
    let key = PKey::from_rsa(rsa).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", "TEST 12345678901").unwrap();
    name.append_entry_by_text("O", "Nimbus Test").unwrap();
    name.append_entry_by_text("C", "HR").unwrap();
    let name = name.build();
    let mut cert = X509Builder::new().unwrap();
    cert.set_version(2).unwrap();
    cert.set_subject_name(&name).unwrap();
    cert.set_issuer_name(&name).unwrap();
    cert.set_pubkey(&key).unwrap();
    cert.set_not_before(&Asn1Time::days_from_now(0).unwrap()).unwrap();
    cert.set_not_after(&Asn1Time::days_from_now(365).unwrap()).unwrap();
    cert.sign(&key, MessageDigest::sha256()).unwrap();
    FiscalContext {
        company_oib: "12345678901".into(),
        vat_liable: true,
        env: "test".into(),
        key,
        cert: cert.build(),
    }
}

fn test_invoice() -> FiscalInvoice {
    FiscalInvoice {
        issued_at: chrono::DateTime::parse_from_rfc3339("2026-07-15T12:30:05+02:00")
            .unwrap()
            .with_timezone(&chrono::Utc),
        number: 17,
        premises_code: "POSL1".into(),
        device_code: 2,
        total: dec!(125.50),
        vat_lines: vec![(dec!(25.00), dec!(100.40), dec!(25.10))],
        payment: PaymentMethod::Cash,
        operator_oib: "98765432109".into(),
        late_delivery: false,
    }
}

#[test]
fn zki_is_32_hex_and_deterministic() {
    let ctx = test_context();
    let inv = test_invoice();
    let z1 = compute_zki(&ctx, &inv).unwrap();
    let z2 = compute_zki(&ctx, &inv).unwrap();
    assert_eq!(z1, z2);
    assert_eq!(z1.len(), 32);
    assert!(z1.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
}

#[test]
fn zki_input_uses_spec_formats() {
    // The signed plaintext must be oib + "dd.MM.yyyy HH:mm:ss" + broj + posl + uredjaj + "0.00" total.
    let ctx = test_context();
    let inv = test_invoice();
    let expected_input = "1234567890115.07.2026 12:30:0517POSL12125.50";
    // Reproduce the pipeline manually and compare against compute_zki.
    let mut signer = openssl::sign::Signer::new(MessageDigest::sha256(), &ctx.key).unwrap();
    signer.update(expected_input.as_bytes()).unwrap();
    let sig = signer.sign_to_vec().unwrap();
    let md5 = openssl::hash::hash(MessageDigest::md5(), &sig).unwrap();
    let expected: String = md5.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(compute_zki(&ctx, &inv).unwrap(), expected);
}

#[test]
fn amounts_format_with_two_decimals_dot() {
    assert_eq!(fmt_amount(dec!(125.5)), "125.50");
    assert_eq!(fmt_amount(dec!(0)), "0.00");
    assert_eq!(fmt_amount(dec!(1234.567)), "1234.57");
}

#[test]
fn signed_xml_verifies_and_has_expected_shape() {
    let ctx = test_context();
    let inv = test_invoice();
    let zki = compute_zki(&ctx, &inv).unwrap();
    let msg_id = uuid::Uuid::new_v4();
    let unsigned = build_racun_zahtjev(&ctx, &inv, &zki, &msg_id);
    assert!(unsigned.starts_with(&format!("<tns:RacunZahtjev xmlns:tns=\"{NS_F73}\" Id=\"RacunZahtjev\">")));
    assert!(unsigned.contains("<tns:OznSlijed>N</tns:OznSlijed>"));
    assert!(unsigned.contains("<tns:BrOznRac>17</tns:BrOznRac>"));
    assert!(unsigned.contains("<tns:OznPosPr>POSL1</tns:OznPosPr>"));
    assert!(unsigned.contains("<tns:OznNapUr>2</tns:OznNapUr>"));
    assert!(unsigned.contains("<tns:IznosUkupno>125.50</tns:IznosUkupno>"));
    assert!(unsigned.contains("<tns:NacinPlac>G</tns:NacinPlac>"));
    assert!(unsigned.contains("<tns:NakDost>false</tns:NakDost>"));
    assert!(unsigned.contains("<tns:Pdv><tns:Porez><tns:Stopa>25.00</tns:Stopa><tns:Osnovica>100.40</tns:Osnovica><tns:Iznos>25.10</tns:Iznos></tns:Porez></tns:Pdv>"));

    let signed = xmldsig::sign_enveloped(&unsigned, "RacunZahtjev", &ctx.key, &ctx.cert).unwrap();
    assert!(signed.contains("<Signature xmlns=\"http://www.w3.org/2000/09/xmldsig#\">"));
    assert!(signed.ends_with("</Signature></tns:RacunZahtjev>"));

    // 1. DigestValue must be SHA-256 of the unsigned element (enveloped transform
    //    removes Signature, restoring exactly the unsigned octets).
    let digest = openssl::hash::hash(MessageDigest::sha256(), unsigned.as_bytes()).unwrap();
    use base64::Engine;
    let expected_digest = base64::engine::general_purpose::STANDARD.encode(&digest);
    assert!(signed.contains(&format!("<DigestValue>{expected_digest}</DigestValue>")));

    // 2. SignatureValue must verify against the canonical SignedInfo with the cert's public key.
    let si_start = signed.find("<SignedInfo").unwrap();
    let si_end = signed.find("</SignedInfo>").unwrap() + "</SignedInfo>".len();
    let signed_info = &signed[si_start..si_end];
    let sv_start = signed.find("<SignatureValue>").unwrap() + "<SignatureValue>".len();
    let sv_end = signed.find("</SignatureValue>").unwrap();
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(&signed[sv_start..sv_end])
        .unwrap();
    let mut verifier = Verifier::new(MessageDigest::sha256(), &ctx.key).unwrap();
    verifier.update(signed_info.as_bytes()).unwrap();
    assert!(verifier.verify(&sig_bytes).unwrap(), "SignedInfo signature must verify");
}

#[test]
fn tip_goes_out_as_its_own_message_not_inside_the_receipt() {
    let ctx = test_context();
    let inv = test_invoice();
    let zki = compute_zki(&ctx, &inv).unwrap();
    let msg_id = uuid::Uuid::new_v4();
    // The receipt message never carries a tip (spec §2.3: separate method).
    let racun = build_racun_zahtjev(&ctx, &inv, &zki, &msg_id);
    assert!(!racun.contains("Napojnica"));
    assert!(racun.contains("<tns:IznosUkupno>125.50</tns:IznosUkupno>"));

    let tip = FiscalTip { amount: dec!(2.00), method: PaymentMethod::Card };
    let xml = build_napojnica_zahtjev(&ctx, &inv, &zki, &tip, &msg_id);
    assert!(xml.starts_with(&format!("<tns:NapojnicaZahtjev xmlns:tns=\"{NS_F73}\" Id=\"NapojnicaZahtjev\">")));
    // Same receipt data as the fiscalized receipt (CIS compares: s010).
    assert!(xml.contains("<tns:BrOznRac>17</tns:BrOznRac>"));
    assert!(xml.contains("<tns:IznosUkupno>125.50</tns:IznosUkupno>"));
    assert!(xml.contains(&format!("<tns:ZastKod>{zki}</tns:ZastKod>")));
    // The tip element sits after NakDost, at the end of Racun, and the
    // total is untouched by it.
    assert!(xml.contains(
        "</tns:NakDost><tns:Napojnica><tns:iznosNapojnice>2.00</tns:iznosNapojnice>\
<tns:nacinPlacanjaNapojnice>K</tns:nacinPlacanjaNapojnice></tns:Napojnica></tns:Racun>"
    ));
    // Signs like the receipt message (enveloped, referenced by Id).
    let signed = xmldsig::sign_enveloped(&xml, "NapojnicaZahtjev", &ctx.key, &ctx.cert).unwrap();
    assert!(signed.contains("<Reference URI=\"#NapojnicaZahtjev\">"));
    assert!(signed.ends_with("</Signature></tns:NapojnicaZahtjev>"));
}

#[test]
fn tip_window_is_two_calendar_days() {
    assert!(tip_window_open(Utc::now()));
    assert!(tip_window_open(Utc::now() - chrono::Duration::hours(47)));
    assert!(!tip_window_open(Utc::now() - chrono::Duration::days(3)));
}

#[test]
fn qr_url_prefers_jir_and_uses_cents() {
    let at = chrono::DateTime::parse_from_rfc3339("2026-07-15T12:30:05+02:00")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert_eq!(
        qr_url(Some("abc-123"), "zki000", at, dec!(125.50)),
        "https://porezna.gov.hr/rn?jir=abc-123&datv=20260715_1230&izn=12550"
    );
    assert_eq!(
        qr_url(None, "zki000", at, dec!(7.00)),
        "https://porezna.gov.hr/rn?zki=zki000&datv=20260715_1230&izn=700"
    );
}

#[test]
fn vat_split_backcomputes_from_gross() {
    let (net, vat) = crate::domain::vat_split(dec!(125.00), dec!(25));
    assert_eq!(net, dec!(100.00));
    assert_eq!(vat, dec!(25.00));
    let (net, vat) = crate::domain::vat_split(dec!(100.00), dec!(13));
    assert_eq!(net, dec!(88.50));
    assert_eq!(vat, dec!(11.50));
}

#[test]
fn eur_formats_croatian_style() {
    assert_eq!(crate::domain::eur(dec!(1234.5)), "1.234,50");
    assert_eq!(crate::domain::eur(dec!(0)), "0,00");
    assert_eq!(crate::domain::eur(dec!(-12.3)), "-12,30");
}
