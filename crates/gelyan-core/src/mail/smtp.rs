//! Encrypted SMTP transport based on `lettre` (P1.3a).
//!
//! - **One coherent relay profile per attempt.** [`SmtpEmailTransport::resolve_route`] reads
//!   the `core_mail` values of the Store -> Channel -> Global chain in ONE query, picks the
//!   most specific scope that defines `smtp_host`, and takes port, security, timeout AND the
//!   credentials from that SAME scope only. A shop that overrides only the host therefore
//!   never inherits the credentials of another relay, and a rotation can never mix two
//!   versions. The non-secret relay identity is persisted by the caller before the handoff,
//!   and the handoff uses exactly the resolved profile carried by the route.
//! - **Encryption.** STARTTLS (default) or implicit TLS. Plain text is accepted only towards a
//!   literal loopback IP address (`parse_loopback_ip`), and the connection is opened to that
//!   parsed IP — never to a resolved host name.
//! - **Outcome classification.** The SMTP dialogue is driven phase by phase. Before the
//!   message content is written, any failure means the message was NOT accepted (transient,
//!   or permanent for explicit 5yz replies, TLS and authentication refusals). Once the
//!   content has been written, only an explicit 4yz/5yz reply establishes non-acceptance;
//!   every other failure (I/O error, unreadable reply, timeout) is UNCERTAIN.
//! - **Diagnostics.** Errors carry fixed machine codes and the numeric reply code only —
//!   never relay free text, which can echo addresses, credentials or message content.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use gelyan_ext::{
    EmailAttachment, EmailMessage, EmailRoute, EmailSendReceipt, EmailTransport,
    EmailTransportError,
};
use gelyan_types::{GelyanError, Scope};
use lettre::Message;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::{Credentials, DEFAULT_MECHANISMS};
use lettre::transport::smtp::client::{AsyncSmtpConnection, TlsParameters};
use lettre::transport::smtp::commands::{Data, Mail, Rcpt};
use lettre::transport::smtp::extension::{ClientId, Extension, MailBodyParameter, MailParameter};

use super::settings::{
    CONFIG_MAIL_SMTP_HOST, CONFIG_MAIL_SMTP_PASSWORD, CONFIG_MAIL_SMTP_PORT,
    CONFIG_MAIL_SMTP_SECURITY, CONFIG_MAIL_SMTP_TIMEOUT_SECONDS, CONFIG_MAIL_SMTP_USERNAME,
    MAIL_MODULE_ID, MAX_SMTP_TIMEOUT_SECONDS, SmtpSecurity, parse_loopback_ip,
};
use crate::config::{ConfigService, ScopedConfigRow};

/// Resolved SMTP relay profile (credentials included; never serialized, never printed).
#[derive(Clone, PartialEq, Eq)]
pub struct SmtpProfile {
    /// Scope the whole profile (host AND credentials) was read from.
    pub scope: Scope,
    pub host: String,
    pub port: u16,
    pub security: SmtpSecurity,
    pub timeout_seconds: u64,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for SmtpProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpProfile")
            .field("scope", &self.scope)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("security", &self.security)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("username", &self.username.as_ref().map(|_| "<redacted>"))
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl SmtpProfile {
    /// Non-secret relay identity persisted before the handoff.
    #[must_use]
    pub fn relay_id(&self) -> String {
        let scope = match self.scope {
            Scope::Global => "global".to_owned(),
            Scope::Channel(id) => format!("channel:{id}"),
            Scope::Store(id) => format!("store:{id}"),
        };
        format!(
            "smtp:{scope}:{}:{}:{}",
            self.host.to_ascii_lowercase(),
            self.port,
            self.security.as_str()
        )
    }
}

/// Source of coherent SMTP profiles (the scoped configuration in production, a fixed profile
/// in loopback tests).
#[async_trait]
pub trait SmtpProfileSource: Send + Sync {
    async fn smtp_profile(&self, scope: Scope) -> Result<SmtpProfile, GelyanError>;
}

fn config_error() -> GelyanError {
    GelyanError::Validation {
        code: "invalid_mail_config".to_owned(),
        message: "the SMTP relay profile is incomplete or invalid".to_owned(),
        fields: Default::default(),
    }
}

/// Pick the profile from one snapshot of the scope chain (see module docs).
pub fn profile_from_snapshot(rows: &[ScopedConfigRow]) -> Result<SmtpProfile, GelyanError> {
    let host_scope = [ScopeRank::Store, ScopeRank::Channel, ScopeRank::Global]
        .into_iter()
        .find_map(|rank| {
            rows.iter().find(|r| {
                rank.matches(r.scope)
                    && r.path == CONFIG_MAIL_SMTP_HOST
                    && r.value
                        .as_ref()
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| !s.trim().is_empty())
            })
        })
        .map(|r| r.scope)
        .ok_or_else(config_error)?;
    let at = |path: &str| {
        rows.iter()
            .find(|r| r.scope == host_scope && r.path == path)
    };
    let host = at(CONFIG_MAIL_SMTP_HOST)
        .and_then(|r| r.value.as_ref())
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_owned())
        .ok_or_else(config_error)?;
    if host
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '/')
    {
        return Err(config_error());
    }
    let port = at(CONFIG_MAIL_SMTP_PORT)
        .and_then(|r| r.value.as_ref())
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(587);
    let port = u16::try_from(port)
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(config_error)?;
    let security = match at(CONFIG_MAIL_SMTP_SECURITY)
        .and_then(|r| r.value.as_ref())
        .and_then(|v| v.as_str())
    {
        Some(raw) => SmtpSecurity::parse(raw).ok_or_else(config_error)?,
        None => SmtpSecurity::StartTls,
    };
    if security == SmtpSecurity::None && parse_loopback_ip(&host).is_none() {
        return Err(GelyanError::Validation {
            code: "invalid_mail_config".to_owned(),
            message: "smtp_security 'none' (plain text) requires a literal loopback IP address"
                .to_owned(),
            fields: Default::default(),
        });
    }
    let timeout_seconds = at(CONFIG_MAIL_SMTP_TIMEOUT_SECONDS)
        .and_then(|r| r.value.as_ref())
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(30)
        .clamp(5, MAX_SMTP_TIMEOUT_SECONDS);
    let username = at(CONFIG_MAIL_SMTP_USERNAME)
        .and_then(|r| r.secret.clone())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let password = at(CONFIG_MAIL_SMTP_PASSWORD).and_then(|r| r.secret.clone());
    if username.is_some() != password.is_some() {
        return Err(config_error());
    }
    Ok(SmtpProfile {
        scope: host_scope,
        host,
        port,
        security,
        timeout_seconds,
        username,
        password,
    })
}

#[derive(Clone, Copy)]
enum ScopeRank {
    Store,
    Channel,
    Global,
}

impl ScopeRank {
    fn matches(self, scope: Scope) -> bool {
        matches!(
            (self, scope),
            (Self::Store, Scope::Store(_))
                | (Self::Channel, Scope::Channel(_))
                | (Self::Global, Scope::Global)
        )
    }
}

#[async_trait]
impl SmtpProfileSource for ConfigService {
    async fn smtp_profile(&self, scope: Scope) -> Result<SmtpProfile, GelyanError> {
        let Scope::Store(store_id) = scope else {
            return Err(config_error());
        };
        let rows = self.module_scope_snapshot(store_id, MAIL_MODULE_ID).await?;
        profile_from_snapshot(&rows)
    }
}

/// `lettre`-based encrypted SMTP [`EmailTransport`]. Registered under code `"smtp"`.
pub struct SmtpEmailTransport {
    profiles: Arc<dyn SmtpProfileSource>,
    loopback_only: bool,
}

impl SmtpEmailTransport {
    #[must_use]
    pub fn new(profiles: Arc<dyn SmtpProfileSource>) -> Self {
        Self {
            profiles,
            loopback_only: false,
        }
    }

    /// Local rehearsals reuse a database whose relay may be real: only a literal loopback address
    /// is then accepted, whatever the stored settings say.
    #[must_use]
    pub fn loopback_only(mut self, loopback_only: bool) -> Self {
        self.loopback_only = loopback_only;
        self
    }
}

#[async_trait]
impl EmailTransport for SmtpEmailTransport {
    fn code(&self) -> &'static str {
        "smtp"
    }

    async fn resolve_route(&self, scope: Scope) -> Result<EmailRoute, EmailTransportError> {
        let profile = self
            .profiles
            .smtp_profile(scope)
            .await
            .map_err(|err| match err {
                GelyanError::Validation { .. } | GelyanError::NotFound { .. } => {
                    EmailTransportError::permanent("config_invalid")
                }
                _ => EmailTransportError::transient("config_unavailable"),
            })?;
        if self.loopback_only && parse_loopback_ip(&profile.host).is_none() {
            return Err(EmailTransportError::permanent("relay_not_local"));
        }
        Ok(EmailRoute::with_private(
            profile.relay_id(),
            Arc::new(profile),
        ))
    }

    async fn send(
        &self,
        route: &EmailRoute,
        message: &EmailMessage,
    ) -> Result<EmailSendReceipt, EmailTransportError> {
        let profile = route
            .private::<SmtpProfile>()
            .filter(|p| p.relay_id() == route.relay_id())
            .ok_or(EmailTransportError::permanent("route_mismatch"))?;
        let email = build_mime(message)?;
        send_with_profile(profile, &email).await
    }
}

/// Build the MIME message (multipart/alternative text+HTML, multipart/mixed with typed
/// attachments). An attachment type that lettre refuses is an error, never replaced.
fn build_mime(message: &EmailMessage) -> Result<Message, EmailTransportError> {
    let from: Mailbox = message
        .from
        .parse()
        .map_err(|_| EmailTransportError::permanent("invalid_sender"))?;
    let to: Mailbox = message
        .to
        .parse()
        .map_err(|_| EmailTransportError::permanent("invalid_recipient"))?;
    let mut builder = Message::builder()
        .from(from)
        .to(to)
        .subject(&message.subject)
        .message_id(Some(message.message_id.clone()));
    if let Some(reply_to) = &message.reply_to {
        let reply_to: Mailbox = reply_to
            .parse()
            .map_err(|_| EmailTransportError::permanent("invalid_reply_to"))?;
        builder = builder.reply_to(reply_to);
    }
    let mut alternative =
        MultiPart::alternative().singlepart(SinglePart::plain(message.text_body.clone()));
    if let Some(html) = &message.html_body {
        alternative = alternative.singlepart(SinglePart::html(html.clone()));
    }
    let result = if message.attachments.is_empty() {
        builder.multipart(alternative)
    } else {
        let mut mixed = MultiPart::mixed().multipart(alternative);
        for att in &message.attachments {
            mixed = mixed.singlepart(attachment_part(att)?);
        }
        builder.multipart(mixed)
    };
    result.map_err(|_| EmailTransportError::permanent("invalid_message"))
}

fn attachment_part(att: &EmailAttachment) -> Result<SinglePart, EmailTransportError> {
    let raw = att.content_type().as_str();
    let header = if raw.starts_with("text/") {
        format!("{raw}; charset=utf-8")
    } else {
        raw.to_owned()
    };
    let content_type = lettre::message::header::ContentType::parse(&header)
        .map_err(|_| EmailTransportError::permanent("invalid_attachment_type"))?;
    Ok(Attachment::new(att.filename().to_owned()).body(att.bytes().to_vec(), content_type))
}

fn reply_code(err: &lettre::transport::smtp::Error) -> Option<u16> {
    err.status().and_then(|c| c.to_string().parse::<u16>().ok())
}

/// A failure BEFORE the message content was written: the message cannot have been accepted.
fn before_content(
    err: &lettre::transport::smtp::Error,
    network_code: &'static str,
) -> EmailTransportError {
    let with_code = |e: EmailTransportError| match reply_code(err) {
        Some(code) => e.with_reply_code(code),
        None => e,
    };
    if err.is_permanent() {
        with_code(EmailTransportError::permanent("smtp_rejected"))
    } else if err.is_transient() {
        with_code(EmailTransportError::transient("smtp_rejected"))
    } else if err.is_tls() {
        EmailTransportError::permanent("smtp_tls_failed")
    } else if err.is_client() {
        EmailTransportError::permanent("smtp_client_error")
    } else {
        EmailTransportError::transient(network_code)
    }
}

/// A failure AFTER the message content was written: only an explicit reply establishes
/// non-acceptance; anything else leaves the acceptance unknown.
fn after_content(err: &lettre::transport::smtp::Error) -> EmailTransportError {
    let with_code = |e: EmailTransportError| match reply_code(err) {
        Some(code) => e.with_reply_code(code),
        None => e,
    };
    if err.is_permanent() {
        with_code(EmailTransportError::permanent("smtp_rejected"))
    } else if err.is_transient() {
        with_code(EmailTransportError::transient("smtp_rejected"))
    } else {
        EmailTransportError::uncertain("smtp_outcome_unknown")
    }
}

/// Drive the SMTP dialogue for one message with the resolved `profile`.
pub async fn send_with_profile(
    profile: &SmtpProfile,
    email: &Message,
) -> Result<EmailSendReceipt, EmailTransportError> {
    let timeout = Duration::from_secs(profile.timeout_seconds);
    let hello = ClientId::default();
    let envelope = email.envelope().clone();
    let bytes = email.formatted();

    // ---- Phase 1 + 2: connection, TLS, authentication, envelope (nothing accepted yet) ----
    let prepared = tokio::time::timeout(timeout, async {
        let mut conn = match profile.security {
            SmtpSecurity::None => {
                let ip = parse_loopback_ip(&profile.host)
                    .ok_or(EmailTransportError::permanent("config_invalid"))?;
                AsyncSmtpConnection::connect_tokio1(
                    SocketAddr::new(ip, profile.port),
                    Some(timeout),
                    &hello,
                    None,
                    None,
                )
                .await
                .map_err(|e| before_content(&e, "smtp_connect_failed"))?
            }
            SmtpSecurity::Tls => {
                let tls = TlsParameters::new(profile.host.clone())
                    .map_err(|_| EmailTransportError::permanent("smtp_tls_failed"))?;
                AsyncSmtpConnection::connect_tokio1(
                    (profile.host.as_str(), profile.port),
                    Some(timeout),
                    &hello,
                    Some(tls),
                    None,
                )
                .await
                .map_err(|e| before_content(&e, "smtp_connect_failed"))?
            }
            SmtpSecurity::StartTls => {
                let mut conn = AsyncSmtpConnection::connect_tokio1(
                    (profile.host.as_str(), profile.port),
                    Some(timeout),
                    &hello,
                    None,
                    None,
                )
                .await
                .map_err(|e| before_content(&e, "smtp_connect_failed"))?;
                if !conn.can_starttls() {
                    conn.abort().await;
                    return Err(EmailTransportError::permanent("smtp_starttls_unavailable"));
                }
                let tls = TlsParameters::new(profile.host.clone())
                    .map_err(|_| EmailTransportError::permanent("smtp_tls_failed"))?;
                conn.starttls(tls, &hello)
                    .await
                    .map_err(|e| before_content(&e, "smtp_tls_failed"))?;
                conn
            }
        };
        if let (Some(username), Some(password)) = (&profile.username, &profile.password)
            && let Err(err) = conn
                .auth(
                    DEFAULT_MECHANISMS,
                    &Credentials::new(username.clone(), password.clone()),
                )
                .await
        {
            conn.abort().await;
            return Err(if err.is_transient() {
                EmailTransportError::transient("smtp_auth_failed")
            } else {
                EmailTransportError::permanent("smtp_auth_failed")
            });
        }
        let mut mail_params = Vec::new();
        if !bytes.is_ascii() {
            if !conn.server_info().supports_feature(Extension::EightBitMime) {
                conn.abort().await;
                return Err(EmailTransportError::permanent("smtp_8bitmime_unsupported"));
            }
            mail_params.push(MailParameter::Body(MailBodyParameter::EightBitMime));
        }
        let non_ascii_addresses = envelope
            .to()
            .iter()
            .chain(envelope.from())
            .any(|a: &lettre::Address| !AsRef::<str>::as_ref(a).is_ascii());
        if non_ascii_addresses {
            if !conn.server_info().supports_feature(Extension::SmtpUtfEight) {
                conn.abort().await;
                return Err(EmailTransportError::permanent("smtp_utf8_unsupported"));
            }
            mail_params.push(MailParameter::SmtpUtfEight);
        }
        if let Err(err) = conn
            .command(Mail::new(envelope.from().cloned(), mail_params))
            .await
        {
            conn.abort().await;
            return Err(before_content(&err, "smtp_connection_lost"));
        }
        for to in envelope.to() {
            if let Err(err) = conn.command(Rcpt::new(to.clone(), Vec::new())).await {
                conn.abort().await;
                return Err(before_content(&err, "smtp_connection_lost"));
            }
        }
        match conn.command(Data).await {
            Ok(resp) if resp.has_code(354) => Ok(conn),
            Ok(_) => {
                conn.abort().await;
                Err(EmailTransportError::transient("smtp_unexpected_reply"))
            }
            Err(err) => {
                conn.abort().await;
                Err(before_content(&err, "smtp_connection_lost"))
            }
        }
    })
    .await;
    let mut conn = match prepared {
        Err(_elapsed) => return Err(EmailTransportError::transient("smtp_timeout_before_data")),
        Ok(Err(err)) => return Err(err),
        Ok(Ok(conn)) => conn,
    };

    // ---- Phase 3: message content (acceptance becomes possible from here on) ----
    let outcome = tokio::time::timeout(timeout, conn.message(&bytes)).await;
    match outcome {
        Err(_elapsed) => Err(EmailTransportError::uncertain("smtp_timeout_after_data")),
        Ok(Err(err)) => Err(after_content(&err)),
        Ok(Ok(resp)) if resp.is_positive() && resp.code().to_string().starts_with('2') => {
            // Best-effort polite close: the message is already accepted.
            let _ = tokio::time::timeout(Duration::from_secs(5), conn.quit()).await;
            Ok(EmailSendReceipt::accepted(None))
        }
        Ok(Ok(_)) => Err(EmailTransportError::uncertain("smtp_unexpected_reply")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn row(scope: Scope, path: &str, value: serde_json::Value) -> ScopedConfigRow {
        ScopedConfigRow {
            scope,
            path: path.to_owned(),
            value: Some(value),
            secret: None,
        }
    }

    fn secret(scope: Scope, path: &str, value: &str) -> ScopedConfigRow {
        ScopedConfigRow {
            scope,
            path: path.to_owned(),
            value: None,
            secret: Some(value.to_owned()),
        }
    }

    #[test]
    fn a_store_relay_never_inherits_global_credentials() {
        let store = Scope::Store(Uuid::now_v7());
        let rows = vec![
            row(
                Scope::Global,
                CONFIG_MAIL_SMTP_HOST,
                serde_json::json!("smtp.global.example"),
            ),
            secret(Scope::Global, CONFIG_MAIL_SMTP_USERNAME, "global-user"),
            secret(Scope::Global, CONFIG_MAIL_SMTP_PASSWORD, "global-secret"),
            row(
                store,
                CONFIG_MAIL_SMTP_HOST,
                serde_json::json!("smtp.shop.example"),
            ),
        ];
        let profile = profile_from_snapshot(&rows).expect("store profile");
        assert_eq!(profile.scope, store);
        assert_eq!(profile.host, "smtp.shop.example");
        assert_eq!(profile.username, None);
        assert_eq!(profile.password, None);
        assert!(profile.relay_id().starts_with("smtp:store:"));
    }

    #[test]
    fn the_global_relay_uses_its_own_credentials_and_fields() {
        let rows = vec![
            row(
                Scope::Global,
                CONFIG_MAIL_SMTP_HOST,
                serde_json::json!("smtp.global.example"),
            ),
            row(Scope::Global, CONFIG_MAIL_SMTP_PORT, serde_json::json!(465)),
            row(
                Scope::Global,
                CONFIG_MAIL_SMTP_SECURITY,
                serde_json::json!("tls"),
            ),
            secret(Scope::Global, CONFIG_MAIL_SMTP_USERNAME, "global-user"),
            secret(Scope::Global, CONFIG_MAIL_SMTP_PASSWORD, "global-secret"),
            // A store-level port without a store-level host is NOT mixed into the profile.
            row(
                Scope::Store(Uuid::now_v7()),
                CONFIG_MAIL_SMTP_PORT,
                serde_json::json!(2525),
            ),
        ];
        let profile = profile_from_snapshot(&rows).expect("global profile");
        assert_eq!(profile.port, 465);
        assert_eq!(profile.security, SmtpSecurity::Tls);
        assert_eq!(profile.username.as_deref(), Some("global-user"));
        assert!(!format!("{profile:?}").contains("global-secret"));
    }

    #[test]
    fn plain_text_needs_a_literal_loopback_ip() {
        for host in ["localhost", "127.0.0.1.nip.io", "smtp.example.fr"] {
            let rows = vec![
                row(
                    Scope::Global,
                    CONFIG_MAIL_SMTP_HOST,
                    serde_json::json!(host),
                ),
                row(
                    Scope::Global,
                    CONFIG_MAIL_SMTP_SECURITY,
                    serde_json::json!("none"),
                ),
            ];
            assert!(
                profile_from_snapshot(&rows).is_err(),
                "{host} must be refused"
            );
        }
        let rows = vec![
            row(
                Scope::Global,
                CONFIG_MAIL_SMTP_HOST,
                serde_json::json!("127.0.0.1"),
            ),
            row(
                Scope::Global,
                CONFIG_MAIL_SMTP_SECURITY,
                serde_json::json!("none"),
            ),
        ];
        assert!(profile_from_snapshot(&rows).is_ok());
    }

    #[test]
    fn timeout_is_bounded_below_the_worker_lease() {
        let rows = vec![
            row(
                Scope::Global,
                CONFIG_MAIL_SMTP_HOST,
                serde_json::json!("smtp.example.fr"),
            ),
            row(
                Scope::Global,
                CONFIG_MAIL_SMTP_TIMEOUT_SECONDS,
                serde_json::json!(600),
            ),
        ];
        assert_eq!(
            profile_from_snapshot(&rows).unwrap().timeout_seconds,
            MAX_SMTP_TIMEOUT_SECONDS
        );
    }

    struct Relay(&'static str);

    #[async_trait]
    impl SmtpProfileSource for Relay {
        async fn smtp_profile(&self, _: Scope) -> Result<SmtpProfile, GelyanError> {
            profile_from_snapshot(&[row(
                Scope::Global,
                CONFIG_MAIL_SMTP_HOST,
                serde_json::json!(self.0),
            )])
        }
    }

    #[tokio::test]
    async fn a_local_rehearsal_refuses_a_real_relay_before_any_connection() {
        for (host, rehearsal, refused) in [
            ("smtp.example.fr", true, true),
            ("localhost", true, true),
            ("127.0.0.1", true, false),
            ("smtp.example.fr", false, false),
        ] {
            let route = SmtpEmailTransport::new(Arc::new(Relay(host)))
                .loopback_only(rehearsal)
                .resolve_route(Scope::Global)
                .await;
            assert_eq!(route.is_err(), refused, "{host}");
        }
    }
}
