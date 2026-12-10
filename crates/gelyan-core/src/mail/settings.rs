//! Scoped mail settings resolution (`core_mail` module of `config_values` + encrypted secrets).
//!
//! Sender, reply address, language, transport and credentials are resolved per scope
//! (`Store -> Channel -> Global -> schema default`) at dispatch time, so a credential rotation
//! applies to the next message without restarting the worker.

use std::collections::BTreeMap;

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
pub const CONFIG_MAIL_GUEST_TRACKING_ENABLED: &str = "guest_tracking_email_enabled";
pub const CONFIG_MAIL_PASSWORD_RESET_ENABLED: &str = "password_reset_email_enabled";

/// SMTP encryption mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpSecurity {
    /// STARTTLS upgrade on the submission port (587 by default) — encrypted, default.
    StartTls,
    /// Implicit TLS (SMTPS, 465 by default) — encrypted.
    Tls,
    /// Plain text — accepted ONLY for loopback hosts (local capture tests).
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

/// Resolved SMTP relay settings (credentials included; never serialized to the API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    pub security: SmtpSecurity,
    pub timeout_seconds: u64,
    pub username: Option<String>,
    pub password: Option<String>,
}

/// Effective mail settings for one scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailSettings {
    pub sender_name: String,
    pub sender_email: String,
    pub reply_to: Option<String>,
    pub locale: String,
    pub transport: String,
    /// Trusted storefront origin used for every link (defaults to `stores.base_url`).
    pub links_base_url: String,
    pub smtp: Option<SmtpSettings>,
    pub guest_tracking_email_enabled: bool,
    pub password_reset_email_enabled: bool,
}

impl MailSettings {
    /// `"Name <email>"` header value for the From field.
    #[must_use]
    pub fn from_header(&self) -> String {
        format!("{} <{}>", self.sender_name, self.sender_email)
    }
}

/// Strict-ish email validation for configured addresses (single address, no display name).
#[must_use]
pub fn is_valid_email(raw: &str) -> bool {
    let raw = raw.trim();
    let Some((local, domain)) = raw.split_once('@') else {
        return false;
    };
    if local.is_empty()
        || local.len() > 64
        || !local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
    {
        return false;
    }
    if domain.is_empty()
        || domain.len() > 255
        || !domain.contains('.')
        || !domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
    {
        return false;
    }
    !raw.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `true` when `host` is a loopback literal (the only case where plain-text SMTP is allowed).
#[must_use]
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim().trim_end_matches('.');
    host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "::1"
        || host.starts_with("127.")
        || host == "[::1]"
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
        return Err(validation(format!(
            "mail sender_email '{sender_email}' is not a valid email address"
        )));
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
        return Err(validation(format!(
            "mail reply_to '{reply_to}' is not a valid email address"
        )));
    }

    let locale = str_field(resolver, scope, CONFIG_MAIL_LOCALE, Some("fr-FR"))
        .await?
        .unwrap_or_else(|| "fr-FR".to_owned());
    // Demo mode: the capture transport is selected BEFORE any SMTP configuration is even
    // resolved — no SMTP connection can be opened and no credential can override this.
    let transport = if demo_mode {
        "capture".to_owned()
    } else {
        str_field(resolver, scope, CONFIG_MAIL_TRANSPORT, Some("smtp"))
            .await?
            .unwrap_or_else(|| "smtp".to_owned())
    };
    let guest_tracking_email_enabled = resolver
        .get_value(scope, MAIL_MODULE_ID, CONFIG_MAIL_GUEST_TRACKING_ENABLED)
        .await?
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let password_reset_email_enabled = resolver
        .get_value(scope, MAIL_MODULE_ID, CONFIG_MAIL_PASSWORD_RESET_ENABLED)
        .await?
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // Store fallback for sender display name and trusted link origin.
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

    let links_base_url = str_field(resolver, scope, CONFIG_MAIL_LINKS_BASE_URL, None)
        .await?
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim_end_matches('/').to_owned())
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .unwrap_or_else(|| store_base_url.trim_end_matches('/').to_owned());

    // Demo mode never blocks on a missing sender: a synthetic address derived from the
    // trusted storefront origin is used, and only the capture transport can ever carry it.
    let sender_email = match sender_email_cfg {
        Some(sender_email) => sender_email,
        None if demo_mode => {
            let host = links_base_url
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .split(['/', ':'])
                .next()
                .filter(|h| !h.is_empty() && h.contains('.'))
                .unwrap_or("demo.gelyan.local");
            format!("no-reply@{host}")
        }
        None => return Err(validation("mail sender_email is not configured")),
    };

    let smtp = if transport == "smtp" {
        let host = str_field(resolver, scope, CONFIG_MAIL_SMTP_HOST, None)
            .await?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| validation("mail smtp_host is not configured for the smtp transport"))?;
        let port = resolver
            .get_value(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_PORT)
            .await?
            .and_then(|v| v.as_i64())
            .unwrap_or(587);
        let port = u16::try_from(port.clamp(1, 65_535))
            .map_err(|_| validation("mail smtp_port must be between 1 and 65535"))?;
        let security_raw = str_field(resolver, scope, CONFIG_MAIL_SMTP_SECURITY, Some("starttls"))
            .await?
            .unwrap_or_else(|| "starttls".to_owned());
        let security = SmtpSecurity::parse(&security_raw).ok_or_else(|| {
            validation(format!(
                "mail smtp_security '{security_raw}' is not one of starttls|tls|none"
            ))
        })?;
        if security == SmtpSecurity::None && !is_loopback_host(&host) {
            return Err(validation(
                "mail smtp_security 'none' (plain text) is only allowed for loopback hosts; use starttls or tls",
            ));
        }
        let timeout_seconds = resolver
            .get_value(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_TIMEOUT_SECONDS)
            .await?
            .and_then(|v| v.as_u64())
            .unwrap_or(30)
            .clamp(5, 600);
        let username = resolver
            .get_secret(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_USERNAME)
            .await?
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let password = resolver
            .get_secret(scope, MAIL_MODULE_ID, CONFIG_MAIL_SMTP_PASSWORD)
            .await?;
        Some(SmtpSettings {
            host,
            port,
            security,
            timeout_seconds,
            username,
            password,
        })
    } else {
        None
    };

    Ok(MailSettings {
        sender_name,
        sender_email,
        reply_to,
        locale,
        transport,
        links_base_url,
        smtp,
        guest_tracking_email_enabled,
        password_reset_email_enabled,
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
                "SELECT id FROM stores WHERE channel_id = $1 AND is_default = TRUE",
            )
            .bind(channel_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
            if let Some(id) = id {
                return Ok(Some(id));
            }
            sqlx::query_scalar(
                "SELECT id FROM stores WHERE channel_id = $1 ORDER BY code ASC LIMIT 1",
            )
            .bind(channel_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .map(Some)
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("no store for channel {channel_id}"),
            })
        }
        Scope::Global => Ok(None),
    }
}

/// Build a test settings value map (unit tests).
#[cfg(test)]
#[must_use]
pub fn test_settings_json(overrides: &[(&str, serde_json::Value)]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert(
        CONFIG_MAIL_SENDER_EMAIL.to_owned(),
        serde_json::json!("no-reply@kopang.example"),
    );
    map.insert(
        CONFIG_MAIL_SENDER_NAME.to_owned(),
        serde_json::json!("Kopang"),
    );
    map.insert(CONFIG_MAIL_LOCALE.to_owned(), serde_json::json!("fr-FR"));
    map.insert(
        CONFIG_MAIL_TRANSPORT.to_owned(),
        serde_json::json!("capture"),
    );
    map.insert(
        CONFIG_MAIL_LINKS_BASE_URL.to_owned(),
        serde_json::json!("http://127.0.0.1:4200"),
    );
    for (k, v) in overrides {
        map.insert((*k).to_owned(), v.clone());
    }
    serde_json::Value::Object(map)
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
    fn loopback_detection() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.0.0.53"));
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("::1"));
        assert!(!is_loopback_host("smtp.example.fr"));
        assert!(!is_loopback_host("192.168.1.10"));
    }
}
