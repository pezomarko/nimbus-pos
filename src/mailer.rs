//! Slanje računa e-mailom (A4 PDF u privitku).
//!
//! Same SMTP shape as studiomarcela-rs: authenticated STARTTLS submission on
//! port 587 through the hosting relay. Unlike the website's fire-and-forget
//! notification emails, invoice sends are awaited so the operator sees the
//! relay's verdict (npr. "552 Mailbox full") right in the UI.

use std::time::Duration;

use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use crate::config::Config;

/// Pooled transport, built once at startup; None while SMTP is unconfigured.
pub fn transport(config: &Config) -> Option<AsyncSmtpTransport<Tokio1Executor>> {
    if config.smtp_host.is_empty() || config.smtp_from.is_empty() {
        return None;
    }
    match AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&config.smtp_host) {
        Ok(builder) => Some(
            builder
                .port(config.smtp_port)
                .credentials(Credentials::new(
                    config.smtp_username.clone(),
                    config.smtp_password.clone(),
                ))
                .timeout(Some(Duration::from_secs(20)))
                .build(),
        ),
        Err(e) => {
            tracing::warn!(error = %e, "failed to build SMTP transport");
            None
        }
    }
}

pub struct InvoiceEmail {
    pub to: String,
    /// Issuing legal entity — used as the From display name and signature.
    pub company: String,
    /// Identification footer (ZTD čl. 21): "Company · address, city · OIB: …".
    pub footer: String,
    pub number: String,
    /// Formatted total, e.g. "123,45".
    pub total: String,
    pub pdf_name: String,
    pub pdf: Vec<u8>,
}

/// Any document with a PDF attachment (račun, poklon bon, obračun…).
pub struct DocumentEmail {
    pub to: String,
    pub company: String,
    pub footer: String,
    pub subject: String,
    /// First sentence after "Poštovani," — plain text, HTML-escaped for the HTML part.
    pub intro: String,
    /// Small-print line under the intro ("" = none).
    pub note: String,
    pub pdf_name: String,
    pub pdf: Vec<u8>,
    /// Complete HTML part to use instead of the generic template (None = generic).
    pub html: Option<String>,
}

/// Awaited send. Ok carries the relay's acceptance line; Err its rejection,
/// translated where recognizable (full inbox, unknown address, …) with the
/// raw SMTP text preserved so the operator can act on it.
pub async fn send_invoice(
    mailer: &AsyncSmtpTransport<Tokio1Executor>,
    from_addr: &str,
    mail: InvoiceEmail,
) -> Result<String, String> {
    send_document(
        mailer,
        from_addr,
        DocumentEmail {
            to: mail.to,
            subject: format!("Račun {} — {}", mail.number, mail.company),
            intro: format!("u privitku Vam dostavljamo račun {} na iznos {} €.", mail.number, mail.total),
            note: "Račun je izdan elektronički i vrijedi bez pečata i potpisa.".into(),
            company: mail.company,
            footer: mail.footer,
            pdf_name: mail.pdf_name,
            pdf: mail.pdf,
            html: None,
        },
    )
    .await
}

pub async fn send_document(
    mailer: &AsyncSmtpTransport<Tokio1Executor>,
    from_addr: &str,
    mail: DocumentEmail,
) -> Result<String, String> {
    let from = Mailbox::new(
        Some(mail.company.clone()),
        from_addr
            .parse::<Address>()
            .map_err(|e| format!("SMTP_FROM adresa nije ispravna: {e}"))?,
    );
    let to: Mailbox = mail
        .to
        .parse()
        .map_err(|_| "E-mail adresa primatelja nije ispravna.".to_string())?;

    let plain = format!(
        "Poštovani,\n\n{intro}\n\n{note}\n\nS poštovanjem,\n{company}\n\n--\n{footer}\n",
        intro = mail.intro,
        note = mail.note,
        company = mail.company,
        footer = mail.footer,
    );
    let e = escape_html;
    let html = mail.html.clone().unwrap_or_else(|| format!(
        concat!(
            "<!DOCTYPE html><html><head><meta charset=\"UTF-8\"></head>",
            "<body style=\"margin:0;padding:24px 16px;font-family:'Segoe UI',Arial,sans-serif;font-size:15px;line-height:1.5;color:#333;\">",
            "<p>Poštovani,</p>",
            "<p>{intro}</p>",
            "<p style=\"color:#777;font-size:13px;\">{note}</p>",
            "<p>S poštovanjem,<br><strong>{company}</strong></p>",
            "<p style=\"color:#999;font-size:12px;border-top:1px solid #ddd;padding-top:8px;margin-top:24px;\">{footer}</p>",
            "</body></html>"
        ),
        intro = e(&mail.intro),
        note = e(&mail.note),
        company = e(&mail.company),
        footer = e(&mail.footer),
    ));

    let message = Message::builder()
        .from(from)
        .to(to)
        .subject(mail.subject)
        .multipart(
            MultiPart::mixed()
                .multipart(
                    MultiPart::alternative()
                        .singlepart(SinglePart::builder().header(ContentType::TEXT_PLAIN).body(plain))
                        .singlepart(SinglePart::builder().header(ContentType::TEXT_HTML).body(html)),
                )
                .singlepart(
                    Attachment::new(mail.pdf_name)
                        .body(mail.pdf, ContentType::parse("application/pdf").unwrap()),
                ),
        )
        .map_err(|e| format!("Sastavljanje poruke nije uspjelo: {e}"))?;

    match mailer.send(message).await {
        Ok(resp) => Ok(format!(
            "{} {}",
            resp.code(),
            resp.message().collect::<Vec<_>>().join(" ")
        )),
        Err(e) => {
            let raw = e.to_string();
            Err(match friendly_hint(&raw) {
                Some(hint) => format!("{hint} — odgovor poslužitelja: {raw}"),
                None => raw,
            })
        }
    }
}

/// Croatian hint for the SMTP rejections operators actually hit.
fn friendly_hint(raw: &str) -> Option<&'static str> {
    let l = raw.to_ascii_lowercase();
    if l.contains("mailbox full") || l.contains("quota") || l.contains("5.2.2") {
        Some("Sandučić primatelja je pun")
    } else if l.contains("does not exist") || l.contains("no such user")
        || l.contains("unknown") || l.contains("5.1.1")
    {
        Some("E-mail adresa primatelja ne postoji")
    } else if l.contains("timed out") || l.contains("connection") || l.contains("dns") {
        Some("SMTP poslužitelj nije dostupan")
    } else if l.contains("authentication") || l.contains("535") {
        Some("SMTP prijava odbijena (provjerite SMTP_USERNAME/SMTP_PASSWORD)")
    } else {
        None
    }
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
