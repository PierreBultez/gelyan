//! Encrypted SMTP transport based on `lettre` (P1.3a).
//!
//! - STARTTLS (default, port 587) or implicit TLS (465) are the only modes accepted outside
//!   loopback; plain text is rejected unless the host is `127.0.0.1` / `::1` / `localhost`
//!   (loopback capture tests).
//! - Credentials come from the encrypted scoped secrets (`core_mail.smtp_username` /
//!   `smtp_password`) resolved at `message.scope` — never from the message itself.
//! - The stable `message.message_id` is sent verbatim as the `Message-ID` header so an
//!   uncertain handoff can be reconciled or resent with deduplication instead of duplication.
//! - Typed attachments (sealed Factur-X PDFs) become real MIME `multipart/mixed` parts.
//! - Errors are classified transient / permanent / uncertain; a timeout after dispatch is
//!   UNCERTAIN (the server may already have accepted the message).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use gelyan_ext::{
    ConfigResolver, EmailAttachment, EmailMessage, EmailSendReceipt, EmailTransport,
    EmailTransportError,
};
use gelyan_types::GelyanError;
use lettre::message::{Attachment, Mailbox, MultiPart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use super::settings::{
    CONFIG_MAIL_SMTP_HOST, CONFIG_MAIL_SMTP_PASSWORD, CONFIG_MAIL_SMTP_PORT,
    CONFIG_MAIL_SMTP_SECURITY, CONFIG_MAIL_SMTP_TIMEOUT_SECONDS, CONFIG_MAIL_SMTP_USERNAME,
    MAIL_MODULE_ID, SmtpSecurity, is_loopback_host,
};

/// `lettre`-based encrypted SMTP [`EmailTransport`]. Registered under code `"smtp"`.
pub struct SmtpEmailTransport {
    resolver: Arc<dyn ConfigResolver>,
}

impl SmtpEmailTransport {
    #[must_use]
    pub fn new(resolver: Arc<dyn ConfigResolver>) -> Self {
        Self { resolver }
    }

    async fn resolve(
        &self,
        message: &EmailMessage,
    ) -> Result<super::settings::SmtpSettings, GelyanError> {
        let scope = message.scope;
        let host = self
            .resolver
            .get_value(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_HOST)
            .await?
            .and_then(|v| v.as_str().map(str::to_owned))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| GelyanError::Validation {
                code: "invalid_mail_config".to_owned(),
                message: "mail smtp_host is not configured".to_owned(),
                fields: Default::default(),
            })?;
        let port = self
            .resolver
            .get_value(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_PORT)
            .await?
            .and_then(|v| v.as_i64())
            .unwrap_or(587)
            .clamp(1, 65_535);
        let security_raw = self
            .resolver
            .get_value(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_SECURITY)
            .await?
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "starttls".to_owned());
        let security =
            SmtpSecurity::parse(&security_raw).ok_or_else(|| GelyanError::Validation {
                code: "invalid_mail_config".to_owned(),
                message: format!("mail smtp_security '{security_raw}' is invalid"),
                fields: Default::default(),
            })?;
        if security == SmtpSecurity::None && !is_loopback_host(&host) {
            return Err(GelyanError::Validation {
                code: "invalid_mail_config".to_owned(),
                message: "smtp_security 'none' is only allowed for loopback hosts".to_owned(),
                fields: Default::default(),
            });
        }
        let timeout_seconds = self
            .resolver
            .get_value(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_TIMEOUT_SECONDS)
            .await?
            .and_then(|v| v.as_u64())
            .unwrap_or(30)
            .clamp(5, 600);
        let username = self
            .resolver
            .get_secret(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_USERNAME)
            .await?
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let password = self
            .resolver
            .get_secret(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_PASSWORD)
            .await?;
        Ok(super::settings::SmtpSettings {
            host,
            port: u16::try_from(port).unwrap_or(587),
            security,
            timeout_seconds,
            username,
            password,
        })
    }
}

#[async_trait]
impl EmailTransport for SmtpEmailTransport {
    fn code(&self) -> &'static str {
        "smtp"
    }

    async fn send(&self, message: &EmailMessage) -> Result<EmailSendReceipt, EmailTransportError> {
        let settings = self.resolve(message).await.map_err(|err| {
            // Configuration problems are permanent: retrying will not fix them.
            EmailTransportError::permanent(scrub(&err.to_string(), message))
        })?;

        let from: Mailbox = message
            .from
            .parse()
            .map_err(|_| EmailTransportError::permanent("invalid From header"))?;
        let to: Mailbox = message
            .to
            .parse()
            .map_err(|_| EmailTransportError::permanent("invalid To header"))?;

        let mut builder = Message::builder()
            .from(from)
            .to(to)
            .subject(&message.subject);
        if let Some(reply_to) = &message.reply_to {
            let reply_to: Mailbox = reply_to
                .parse()
                .map_err(|_| EmailTransportError::permanent("invalid Reply-To header"))?;
            builder = builder.reply_to(reply_to);
        }
        // Stable logical id: identical on any redelivery of the same intent.
        builder = builder.message_id(Some(message.message_id.clone()));

        let body = if message.attachments.is_empty() {
            match &message.html_body {
                Some(html) => builder
                    .multipart(MultiPart::alternative_plain_html(
                        message.text_body.clone(),
                        html.clone(),
                    ))
                    .map_err(|err| {
                        EmailTransportError::permanent(format!("invalid alternative body: {err}"))
                    })?,
                None => builder.body(message.text_body.clone()).map_err(|err| {
                    EmailTransportError::permanent(format!("invalid message body: {err}"))
                })?,
            }
        } else {
            let mut alternative = MultiPart::alternative().singlepart(
                lettre::message::SinglePart::plain(message.text_body.clone()),
            );
            if let Some(html) = &message.html_body {
                alternative =
                    alternative.singlepart(lettre::message::SinglePart::html(html.clone()));
            }
            let mut mixed = MultiPart::mixed().multipart(alternative);
            for att in &message.attachments {
                mixed = mixed.singlepart(attachment_part(att));
            }
            builder.multipart(mixed).map_err(|err| {
                EmailTransportError::permanent(format!("invalid multipart body: {err}"))
            })?
        };

        let tls_params = TlsParameters::new(settings.host.clone())
            .map_err(|err| EmailTransportError::permanent(format!("TLS parameters: {err}")))?;
        let mut transport_builder =
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(settings.host.clone())
                .port(settings.port);
        transport_builder = match settings.security {
            SmtpSecurity::StartTls => transport_builder.tls(Tls::Required(tls_params)),
            SmtpSecurity::Tls => transport_builder.tls(Tls::Wrapper(tls_params)),
            SmtpSecurity::None => transport_builder.tls(Tls::None),
        };
        if let (Some(username), Some(password)) = (&settings.username, &settings.password) {
            transport_builder =
                transport_builder.credentials(Credentials::new(username.clone(), password.clone()));
        }
        let mailer = transport_builder.build();

        // Bound the whole handoff: a timeout after dispatch may mean the server accepted.
        let timeout = Duration::from_secs(settings.timeout_seconds);
        let send_result = tokio::time::timeout(timeout, mailer.send(body)).await;
        match send_result {
            Err(_elapsed) => Err(EmailTransportError::uncertain(format!(
                "SMTP handoff exceeded {}s timeout; the server may already have accepted the message",
                settings.timeout_seconds
            ))),
            Ok(Ok(_response)) => Ok(EmailSendReceipt {
                provider_message_id: None,
            }),
            Ok(Err(err)) => Err(classify(&err, message)),
        }
    }
}

fn attachment_part(att: &EmailAttachment) -> lettre::message::SinglePart {
    let content_type = lettre::message::header::ContentType::parse(&att.content_type)
        .unwrap_or_else(|_| {
            lettre::message::header::ContentType::parse("application/pdf")
                .unwrap_or(lettre::message::header::ContentType::TEXT_PLAIN)
        });
    Attachment::new(att.filename.clone()).body(att.bytes.clone(), content_type)
}

/// Classify a lettre SMTP error into the sanitized transport error categories.
fn classify(err: &lettre::transport::smtp::Error, message: &EmailMessage) -> EmailTransportError {
    let detail = scrub(&err.to_string(), message);
    if err.is_timeout() {
        // Timed out mid-dialogue: the DATA command may already have been accepted.
        EmailTransportError::uncertain(detail)
    } else if err.is_permanent() || err.is_client() || err.is_tls() {
        EmailTransportError::permanent(detail)
    } else {
        // 4yz transient replies, connection refused/reset before DATA, …: safe to retry.
        EmailTransportError::transient(detail)
    }
}

/// Remove anything that could leak the recipient address or credentials from an error string
/// before it is persisted as `last_error`.
#[must_use]
pub fn scrub(raw: &str, message: &EmailMessage) -> String {
    let mut out = raw.to_owned();
    for secret in [message.to.as_str(), message.from.as_str()] {
        if !secret.is_empty() {
            out = out.replace(secret, "[recipient]");
        }
    }
    out.chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gelyan_types::Scope;

    fn msg() -> EmailMessage {
        EmailMessage {
            scope: Scope::Global,
            from: "Boutique <no-reply@kopang.example>".to_owned(),
            reply_to: None,
            to: "lea@example.invalid".to_owned(),
            subject: "Test".to_owned(),
            text_body: "Bonjour".to_owned(),
            html_body: None,
            attachments: Vec::new(),
            message_id: "<order-confirmation-123@kopang.example>".to_owned(),
        }
    }

    #[test]
    fn scrub_removes_recipient_from_error_text() {
        let m = msg();
        let raw = format!("recipient {} refused: 550 no such user", m.to);
        let cleaned = scrub(&raw, &m);
        assert!(!cleaned.contains("lea@example.invalid"));
        assert!(cleaned.contains("[recipient]"));
    }
}
