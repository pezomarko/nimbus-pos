//! Minimal XML-DSig (enveloped, exclusive C14N, RSA-SHA256) for CIS messages.
//! RSA-SHA1 is rejected in the TEST environment since 1.7.2026 and in
//! production from 1.1.2027 (spec v2.7).
//!
//! We control the XML serialization end-to-end and always emit it in
//! canonical form (UTF-8, no self-closing tags, namespace decls first,
//! fixed attribute order), so the C14N transform is the identity and no
//! generic canonicalizer is needed. This mirrors what CIS expects for
//! the f73 schema and keeps the dependency footprint at just openssl.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use openssl::hash::{hash, MessageDigest};
use openssl::pkey::{PKey, Private};
use openssl::sign::Signer;
use openssl::x509::X509;

const DSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";

/// Sign `element_xml` (a canonically-serialized element whose root carries
/// `Id="<id>"`) and return it with the enveloped <Signature> appended as the
/// last child of the root element.
pub fn sign_enveloped(
    element_xml: &str,
    id: &str,
    key: &PKey<Private>,
    cert: &X509,
) -> Result<String, openssl::error::ErrorStack> {
    // 1. Digest of the referenced element. The enveloped-signature transform
    //    removes the Signature element — which is not yet present — so the
    //    digest input is exactly the canonical serialization we were given.
    let digest = hash(MessageDigest::sha256(), element_xml.as_bytes())?;
    let digest_b64 = B64.encode(&digest);

    // 2. SignedInfo, serialized in its exclusive-C14N form (the dsig default
    //    namespace is visibly utilized, so it appears on SignedInfo).
    let signed_info_c14n = format!(
        "<SignedInfo xmlns=\"{DSIG_NS}\">\
<CanonicalizationMethod Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"></CanonicalizationMethod>\
<SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"></SignatureMethod>\
<Reference URI=\"#{id}\">\
<Transforms>\
<Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"></Transform>\
<Transform Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"></Transform>\
</Transforms>\
<DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"></DigestMethod>\
<DigestValue>{digest_b64}</DigestValue>\
</Reference>\
</SignedInfo>"
    );

    // 3. RSA-SHA256 signature over the canonical SignedInfo.
    let mut signer = Signer::new(MessageDigest::sha256(), key)?;
    signer.update(signed_info_c14n.as_bytes())?;
    let signature_b64 = B64.encode(signer.sign_to_vec()?);

    // 4. KeyInfo: certificate + issuer/serial, as CIS expects.
    let cert_b64 = B64.encode(cert.to_der()?);
    let issuer = rfc2253_name(cert);
    let serial = cert
        .serial_number()
        .to_bn()
        .and_then(|bn| bn.to_dec_str().map(|s| s.to_string()))
        .unwrap_or_default();

    let signature_el = format!(
        "<Signature xmlns=\"{DSIG_NS}\">\
{signed_info_c14n}\
<SignatureValue>{signature_b64}</SignatureValue>\
<KeyInfo><X509Data>\
<X509Certificate>{cert_b64}</X509Certificate>\
<X509IssuerSerial>\
<X509IssuerName>{issuer}</X509IssuerName>\
<X509SerialNumber>{serial}</X509SerialNumber>\
</X509IssuerSerial>\
</X509Data></KeyInfo>\
</Signature>"
    );

    // 5. Append as last child of the root element.
    let close_tag = element_xml
        .rfind("</")
        .map(|i| element_xml[i..].to_string())
        .unwrap_or_default();
    let body = &element_xml[..element_xml.len() - close_tag.len()];
    Ok(format!("{body}{signature_el}{close_tag}"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// RFC2253-style issuer DN (most-specific first), best effort.
fn rfc2253_name(cert: &X509) -> String {
    let mut parts: Vec<String> = cert
        .issuer_name()
        .entries()
        .map(|e| {
            let key = e.object().nid().short_name().unwrap_or("OID");
            let val = e.data().as_utf8().map(|v| v.to_string()).unwrap_or_default();
            format!("{key}={val}")
        })
        .collect();
    parts.reverse();
    xml_escape(&parts.join(","))
}
