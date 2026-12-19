//! Scoped mail settings resolution (`core_mail` module of `config_values`).
//!
//! Sender, reply address, language, transport and trusted link origin are resolved per scope
//! (`Store -> Channel -> Global -> schema default`) at dispatch time. SMTP relay settings are
//! NOT resolved here: the SMTP transport resolves one coherent relay profile (host, port,
//! security, timeout and the credentials of that SAME scope) from a single snapshot when it
//! builds the route of an attempt (`super::smtp`).

use std::collections::BTreeMap;
use std::net::IpAddr;

use gelyan_ext::ConfigResolver;
use gelyan_types::{GelyanError, Scope};
use sqlx::PgPool;
use uuid::Uuid;

pub const MAIL_MODULE_ID: &str = "core_mail";

pub const CONFIG_MAIL_SENDER_NAME: &str = "sender_name";
pub const CONFIG_MAIL_SENDER_EMAIL: &str = "sender_email";
pub const CONFIG_MAIL_REPLY_TO: &str = "reply_to";
pub const CONFIG_MAIL_LOCALE: &str = "locale";
pub const CONFIG_MAIL_TRANSPORT: &str = "transport";
pub const CONFIG_MAIL_LINKS_BASE_URL: &str = "links_base_url";
pub const CONFIG_MAIL_SMTP_HOST: &str = "smtp_host";
pub const CONFIG_MAIL_SMTP_PORT: &str = "smtp_port";
pub const CONFIG_MAIL_SMTP_SECURITY: &str = "smtp_security";
pub const CONFIG_MAIL_SMTP_TIMEOUT_SECONDS: &str = "smtp_timeout_seconds";
pub const CONFIG_MAIL_SMTP_USERNAME: &str = "smtp_username";
pub const CONFIG_MAIL_SMTP_PASSWORD: &str = "smtp_password";

/// The only message language whose templates are complete in P1.3a.
pub const MAIL_LOCALE_FR: &str = "fr-FR";

/// Upper bound of a single SMTP handoff (kept well below the 300 s worker lease).
pub const MAX_SMTP_TIMEOUT_SECONDS: u64 = 120;

/// SMTP encryption mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpSecurity {
    /// STARTTLS upgrade on the submission port (587 by default) — encrypted, default.
    StartTls,
    /// Implicit TLS (SMTPS, 465 by default) — encrypted.
    Tls,
    /// Plain text — accepted ONLY for a literal loopback IP address (local capture tests).
    None,
}

impl SmtpSecurity {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StartTls => "starttls",
            Self::Tls => "tls",
            Self::None => "none",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "starttls" => Self::StartTls,
            "tls" => Self::Tls,
            "none" => Self::None,
            _ => return None,
        })
    }
}

/// Effective mail settings for one scope (no SMTP secret ever lives here).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailSettings {
    pub sender_name: String,
    pub sender_email: String,
    pub reply_to: Option<String>,
    /// Always [`MAIL_LOCALE_FR`] in P1.3a.
    pub locale: String,
    pub transport: String,
    /// Trusted storefront origin (`scheme://host[:port]`, validated by a URL parser).
    pub links_base_url: String,
}

impl MailSettings {
    /// `"Name <email>"` header value for the From field.
    #[must_use]
    pub fn from_header(&self) -> String {
        let name: String = self
            .sender_name
            .chars()
            .filter(|c| !c.is_control() && !matches!(c, '"' | '<' | '>'))
            .collect();
        format!("\"{}\" <{}>", name.trim(), self.sender_email)
    }
}

/// Strict-ish email validation for configured addresses (single address, no display name).
#[must_use]
pub fn is_valid_email(raw: &str) -> bool {
    let raw = raw.trim();
    if raw.len() > 254 || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((local, domain)) = raw.split_once('@') else {
        return false;
    };
    if domain.contains('@') {
        return false;
    }
    if local.is_empty()
        || local.len() > 64
        || local.starts_with('.')
        || local.ends_with('.')
        || !local.split('.').all(|atom| {
            !atom.is_empty()
                && atom.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(
                            b,
                            b'!' | b'#'
                                | b'$'
                                | b'%'
                                | b'&'
                                | b'\''
                                | b'*'
                                | b'+'
                                | b'/'
                                | b'='
                                | b'?'
                                | b'^'
                                | b'_'
                                | b'`'
                                | b'{'
                                | b'|'
                                | b'}'
                                | b'~'
                                | b'-'
                        )
                })
        })
    {
        return false;
    }
    if domain.is_empty()
        || domain.len() > 255
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || !domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return false;
    }
    true
}

/// Plain-text SMTP is only allowed towards a LITERAL loopback IP address: the value must
/// parse as an IP (`127.0.0.0/8`, `::1`, optionally bracketed) and `is_loopback()` must hold.
/// Host NAMES (`localhost`, `127.evil.example`, …) are refused because DNS could resolve them
/// anywhere. The returned address is the one the transport connects to.
#[must_use]
pub fn parse_loopback_ip(host: &str) -> Option<IpAddr> {
    let raw = host.trim();
    let raw = raw
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(raw);
    let ip: IpAddr = raw.parse().ok()?;
    ip.is_loopback().then_some(ip)
}

/// Validate a trusted link origin with a URL parser and return its ASCII serialization
/// (`https://shop.example` / `http://127.0.0.1:4200`).
///
/// Accepted: `https://host[:port]` with an optional `/`, or `http://` towards a loopback IP or
/// `localhost` (local development). Refused: other schemes, credentials, paths, queries,
/// fragments and hosts that are not domains or IP addresses.
pub fn parse_trusted_origin(raw: &str) -> Result<String, GelyanError> {
    let invalid = |why: &str| {
        validation(format!(
            "mail link origin '{}' is invalid: {why}",
            raw.trim()
        ))
    };
    let url = url::Url::parse(raw.trim()).map_err(|_| invalid("not an absolute URL"))?;
    let host = url.host().ok_or_else(|| invalid("missing host"))?;
    let loopback = match &host {
        url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    };
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err(invalid("https is required outside loopback development")),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("credentials are not allowed"));
    }
    if !(url.path().is_empty() || url.path() == "/") || url.query().is_some() {
        return Err(invalid("an origin cannot carry a path or a query"));
    }
    if url.fragment().is_some() {
        return Err(invalid("an origin cannot carry a fragment"));
    }
    Ok(url.origin().ascii_serialization())
}

/// Build a link on the trusted origin and verify, with the URL parser, that the result stays
/// on that exact origin.
pub fn trusted_link(origin: &str, path: &str) -> Result<String, GelyanError> {
    let base = url::Url::parse(origin)
        .map_err(|_| validation("mail link origin is not a valid URL".to_owned()))?;
    let link = base
        .join(path)
        .map_err(|_| validation("mail link path is invalid".to_owned()))?;
    if link.origin() != base.origin() {
        return Err(validation(
            "mail link would leave the trusted storefront origin".to_owned(),
        ));
    }
    Ok(link.into())
}

/// Save-time validation of the merged effective `core_mail` values (called by
/// `ConfigService::update_values` before commit). The same parsers run again at delivery time,
/// which stays authoritative (per-scope SMTP profile); this only refuses obviously unsafe or
/// unusable values early, with the offending field named for the Admin form.
pub fn validate_saved_mail_config(
    values: &BTreeMap<String, serde_json::Value>,
) -> Result<(), GelyanError> {
    let text = |path: &str| {
        values
            .get(path)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut refuse = |path: &str, why: &str| {
        fields
            .entry(format!("{MAIL_MODULE_ID}.{path}"))
            .or_default()
            .push(why.to_owned());
    };
    for path in [CONFIG_MAIL_SENDER_EMAIL, CONFIG_MAIL_REPLY_TO] {
        if let Some(address) = text(path)
            && !is_valid_email(address)
        {
            refuse(path, "must be a single valid email address");
        }
    }
    if let Some(origin) = text(CONFIG_MAIL_LINKS_BASE_URL)
        && parse_trusted_origin(origin).is_err()
    {
        refuse(
            CONFIG_MAIL_LINKS_BASE_URL,
            "must be an https:// origin without credentials, path, query or fragment",
        );
    }
    if text(CONFIG_MAIL_SMTP_SECURITY).and_then(SmtpSecurity::parse) == Some(SmtpSecurity::None) {
        match text(CONFIG_MAIL_SMTP_HOST) {
            Some(host) if parse_loopback_ip(host).is_some() => {}
            _ => refuse(
                CONFIG_MAIL_SMTP_HOST,
                "unencrypted SMTP is only allowed towards a literal loopback IP address (127.0.0.1 or ::1)",
            ),
        }
    }
    if fields.is_empty() {
        Ok(())
    } else {
        Err(GelyanError::Validation {
            code: "invalid_mail_config".to_owned(),
            message: "mail settings are invalid; nothing was saved".to_owned(),
            fields,
        })
    }
}

fn validation(message: impl Into<String>) -> GelyanError {
    GelyanError::Validation {
        code: "invalid_mail_config".to_owned(),
        message: message.into(),
        fields: BTreeMap::new(),
    }
}

/// Resolve the effective [`MailSettings`] for `scope`, falling back to the store's
/// `name` / `base_url` for the sender display name and the trusted link origin.
pub async fn resolve_mail_settings(
    pool: &PgPool,
    resolver: &dyn ConfigResolver,
    scope: Scope,
    demo_mode: bool,
) -> Result<MailSettings, GelyanError> {
    let sender_email_raw = str_field(resolver, scope, CONFIG_MAIL_SENDER_EMAIL, None).await?;
    let sender_email_cfg = sender_email_raw
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(sender_email) = &sender_email_cfg
        && !is_valid_email(sender_email)
    {
        return Err(validation("mail sender_email is not a valid email address"));
    }

    let reply_to = str_field(resolver, scope, CONFIG_MAIL_REPLY_TO, None).await?;
    let reply_to = reply_to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(reply_to) = &reply_to
        && !is_valid_email(reply_to)
    {
        return Err(validation("mail reply_to is not a valid email address"));
    }

    let locale = str_field(resolver, scope, CONFIG_MAIL_LOCALE, Some(MAIL_LOCALE_FR))
        .await?
        .unwrap_or_else(|| MAIL_LOCALE_FR.to_owned());
    if locale != MAIL_LOCALE_FR {
        return Err(validation(
            "mail locale must be fr-FR: it is the only language with complete templates",
        ));
    }

    // Demo mode: the capture transport is selected BEFORE any SMTP configuration is even
    // read — no SMTP connection can be opened and no credential can override this.
    let transport = if demo_mode {
        "capture".to_owned()
    } else {
        str_field(resolver, scope, CONFIG_MAIL_TRANSPORT, Some("smtp"))
            .await?
            .unwrap_or_else(|| "smtp".to_owned())
    };

    let store = match scope {
        Scope::Store(store_id) => Some(store_id),
        _ => store_id_of_scope(pool, scope).await?,
    };
    let (store_name, store_base_url) = match store {
        Some(store_id) => {
            let row = sqlx::query!("SELECT name, base_url FROM stores WHERE id = $1", store_id,)
                .fetch_optional(pool)
                .await
                .map_err(db_err)?;
            match row {
                Some(r) => (r.name, r.base_url),
                None => (String::new(), String::new()),
            }
        }
        None => (String::new(), String::new()),
    };

    let sender_name = str_field(resolver, scope, CONFIG_MAIL_SENDER_NAME, None)
        .await?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| store_name.clone());
    let sender_name = if sender_name.trim().is_empty() {
        "Boutique".to_owned()
    } else {
        sender_name
    };

    // An override is parsed and refused when invalid (never silently replaced).
    let links_base_url = match str_field(resolver, scope, CONFIG_MAIL_LINKS_BASE_URL, None)
        .await?
        .filter(|s| !s.trim().is_empty())
    {
        Some(raw) => parse_trusted_origin(&raw)?,
        None => parse_trusted_origin(&store_base_url)?,
    };

    // Demo mode never blocks on a missing sender: a synthetic address derived from the
    // trusted storefront origin is used, and only the capture transport can ever carry it.
    let sender_email = match sender_email_cfg {
        Some(sender_email) => sender_email,
        None if demo_mode => {
            let host = url::Url::parse(&links_base_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .filter(|h| h.contains('.') && h.parse::<IpAddr>().is_err())
                .unwrap_or_else(|| "demo.gelyan.local".to_owned());
            format!("no-reply@{host}")
        }
        None => return Err(validation("mail sender_email is not configured")),
    };

    Ok(MailSettings {
        sender_name,
        sender_email,
        reply_to,
        locale,
        transport,
        links_base_url,
    })
}

async fn str_field(
    resolver: &dyn ConfigResolver,
    scope: Scope,
    path: &str,
    def: Option<&str>,
) -> Result<Option<String>, GelyanError> {
    Ok(resolver
        .get_value(scope, MAIL_MODULE_ID, path)
        .await?
        .and_then(|v| v.as_str().map(str::to_owned))
        .or_else(|| def.map(str::to_owned)))
}

async fn store_id_of_scope(pool: &PgPool, scope: Scope) -> Result<Option<Uuid>, GelyanError> {
    match scope {
        Scope::Store(id) => Ok(Some(id)),
        Scope::Channel(channel_id) => {
            let id: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM stores WHERE channel_id = $1 ORDER BY is_default DESC, code ASC LIMIT 1",
            )
            .bind(channel_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
            id.map(Some).ok_or_else(|| GelyanError::NotFound {
                resource: format!("no store for channel {channel_id}"),
            })
        }
        Scope::Global => Ok(None),
    }
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "mail settings database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_mail_config_refuses_unsafe_values_with_field_errors() {
        let map = |pairs: &[(&str, &str)]| -> BTreeMap<String, serde_json::Value> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), serde_json::json!(v)))
                .collect()
        };
        assert!(
            validate_saved_mail_config(&map(&[
                (CONFIG_MAIL_SENDER_EMAIL, "boutique@kopang.example"),
                (
                    CONFIG_MAIL_LINKS_BASE_URL,
                    "https://boutique.kopang.example"
                ),
                (CONFIG_MAIL_SMTP_SECURITY, "starttls"),
                (CONFIG_MAIL_SMTP_HOST, "smtp.kopang.example"),
            ]))
            .is_ok()
        );
        assert!(
            validate_saved_mail_config(&map(&[
                (CONFIG_MAIL_SMTP_SECURITY, "none"),
                (CONFIG_MAIL_SMTP_HOST, "127.0.0.1"),
            ]))
            .is_ok()
        );
        let Err(GelyanError::Validation { code, fields, .. }) =
            validate_saved_mail_config(&map(&[
                (CONFIG_MAIL_SENDER_EMAIL, "pas une adresse"),
                (
                    CONFIG_MAIL_LINKS_BASE_URL,
                    "https://boutique.example/chemin?x=1",
                ),
                (CONFIG_MAIL_SMTP_SECURITY, "none"),
                (CONFIG_MAIL_SMTP_HOST, "localhost.attacker.example"),
            ]))
        else {
            panic!("expected a validation error");
        };
        assert_eq!(code, "invalid_mail_config");
        assert_eq!(
            fields.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "core_mail.links_base_url",
                "core_mail.sender_email",
                "core_mail.smtp_host"
            ]
        );
    }

    #[test]
    fn email_validation_accepts_and_rejects() {
        assert!(is_valid_email("no-reply@kopang.example"));
        assert!(is_valid_email("a.b+tag@sub.domain.fr"));
        assert!(!is_valid_email("plain"));
        assert!(!is_valid_email("@domain.fr"));
        assert!(!is_valid_email("a@"));
        assert!(!is_valid_email("a b@domain.fr"));
        assert!(!is_valid_email("a@domain"));
        assert!(!is_valid_email("Name <a@domain.fr>"));
    }

    #[test]
    fn plain_smtp_only_accepts_literal_loopback_ips() {
        assert_eq!(
            parse_loopback_ip("127.0.0.1"),
            Some("127.0.0.1".parse().unwrap())
        );
        assert!(parse_loopback_ip("127.0.0.53").is_some());
        assert!(parse_loopback_ip("::1").is_some());
        assert!(parse_loopback_ip("[::1]").is_some());
        // Host NAMES are refused, whatever they look like: DNS decides where they go.
        assert_eq!(parse_loopback_ip("localhost"), None);
        assert_eq!(parse_loopback_ip("127.0.0.1.nip.io"), None);
        assert_eq!(parse_loopback_ip("127.evil.example"), None);
        assert_eq!(parse_loopback_ip("smtp.example.fr"), None);
        assert_eq!(parse_loopback_ip("192.168.1.10"), None);
        assert_eq!(parse_loopback_ip("0.0.0.0"), None);
    }

    #[test]
    fn trusted_origin_is_parsed_not_prefix_matched() {
        assert_eq!(
            parse_trusted_origin("https://shop.example/").unwrap(),
            "https://shop.example"
        );
        assert_eq!(
            parse_trusted_origin("http://127.0.0.1:4200").unwrap(),
            "http://127.0.0.1:4200"
        );
        for bad in [
            "https://user:pass@shop.example",
            "https://shop.example/redirect?to=evil",
            "https://shop.example#x",
            "http://shop.example",
            "javascript:alert(1)",
            "https://",
            "ftp://shop.example",
            "https://shop.example/path",
        ] {
            assert!(parse_trusted_origin(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn trusted_links_never_leave_the_origin() {
        assert_eq!(
            trusted_link("https://shop.example", "/retractation").unwrap(),
            "https://shop.example/retractation"
        );
        assert!(trusted_link("https://shop.example", "//evil.example/x").is_err());
        assert!(trusted_link("https://shop.example", "https://evil.example/").is_err());
    }
}
