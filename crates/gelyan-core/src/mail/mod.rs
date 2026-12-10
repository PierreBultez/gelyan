//! P1.3a transactional mail: scoped settings, durable delivery intents (`email_outbox`),
//! MiniJinja templates, the `lettre` SMTP transport, the demo capture transport, and the
//! `async_jobs` delivery worker (`docs/specs/withdrawal-privacy-and-transactional-emails.md` §4).
//!
//! Delivery model:
//! - the delivery intent is written in the SAME SQL transaction as the business event, with a
//!   unique `idempotency_key` per (event, recipient role, message purpose): a rollback sends
//!   nothing and replaying a committed event creates exactly one logical message;
//! - `async_jobs` carries identifiers only (`{"email_id": …}`); entitlement (order not
//!   anonymized, invoice sealed, digest verified, …) is re-checked at dispatch time;
//! - all network I/O happens AFTER commit; retries are bounded with growing backoff under the
//!   existing lease fencing; a possibly-accepted handoff becomes « à vérifier » (`uncertain`)
//!   and is never automatically resent — the business action is never repeated.

pub mod outbox;
pub mod render;
pub mod service;
pub mod settings;
pub mod smtp;
pub mod templates;

pub use outbox::{
    EMAIL_TEMPLATE_VERSION, EmailIntent, EmailOutboxRow, EmailTemplateId, JOB_TYPE_EMAIL_DELIVER,
    MailEventScope, enqueue_email_tx, enqueue_invoice_sealed_tx, enqueue_order_confirmation_tx,
    enqueue_shipment_dispatch_tx,
};
pub use service::{
    EmailOutboxDetail, EmailOutboxFilter, EmailOutboxListItem, EmailOutboxListResponse,
    MailJobHandler, MailService, get_email_outbox_detail, list_email_outbox, retry_email_outbox,
};
pub use settings::{
    CONFIG_MAIL_GUEST_TRACKING_ENABLED, CONFIG_MAIL_LINKS_BASE_URL, CONFIG_MAIL_LOCALE,
    CONFIG_MAIL_PASSWORD_RESET_ENABLED, CONFIG_MAIL_REPLY_TO, CONFIG_MAIL_SENDER_EMAIL,
    CONFIG_MAIL_SENDER_NAME, CONFIG_MAIL_SMTP_HOST, CONFIG_MAIL_SMTP_PASSWORD,
    CONFIG_MAIL_SMTP_PORT, CONFIG_MAIL_SMTP_SECURITY, CONFIG_MAIL_SMTP_TIMEOUT_SECONDS,
    CONFIG_MAIL_SMTP_USERNAME, CONFIG_MAIL_TRANSPORT, MAIL_MODULE_ID, MailSettings, SmtpSecurity,
    resolve_mail_settings,
};
pub use smtp::SmtpEmailTransport;
pub use templates::{MailTemplateVariant, MailTemplates, TEMPLATE_NAMES};

use std::collections::BTreeMap;

use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, ConfigSelectOptionWithMetadata, ScopeLevel,
};
use serde_json::json;

/// Frozen version of the model withdrawal form (Art. D221-5 / L221-13) embedded in order
/// confirmation emails, recorded per order in `contract_snapshot` at sale time.
pub const WITHDRAWAL_FORM_VERSION: &str = "modele-retractation-d221-5-v1";

/// Version of the durable contract information block (Art. L221-13).
pub const CONTRACT_INFO_VERSION: &str = "informations-contrat-l221-13-v1";

/// Declarative per-scope mail settings section (rendered automatically in the Admin).
#[must_use]
pub fn core_mail_config_section() -> gelyan_types::ConfigSectionSchema {
    core_mail_config_section_with_metadata().into()
}

/// Declarative per-scope mail settings section (`module_id = "core_mail"`).
#[must_use]
pub fn core_mail_config_section_with_metadata() -> ConfigSectionSchemaWithMetadata {
    let fr = |label: &str, desc: Option<&str>| {
        BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
    };
    let text = |path: &str,
                label: &str,
                desc: Option<&str>,
                required: bool,
                def: Option<serde_json::Value>,
                advanced: bool| ConfigFieldSchemaWithMetadata {
        path: path.to_owned(),
        label: label.to_owned(),
        description: desc.map(str::to_owned),
        field_type: ConfigFieldType::Text,
        required,
        default_value: def,
        options: Vec::new(),
        min: None,
        max: Some(500),
        advanced,
        unit: None,
        i18n: fr(label, desc),
    };
    let select =
        |path: &str,
         label: &str,
         desc: Option<&str>,
         def: &str,
         options: Vec<(&str, &str, Option<&str>)>| ConfigFieldSchemaWithMetadata {
            path: path.to_owned(),
            label: label.to_owned(),
            description: desc.map(str::to_owned),
            field_type: ConfigFieldType::Select,
            required: true,
            default_value: Some(json!(def)),
            options: options
                .into_iter()
                .map(|(value, label, desc)| ConfigSelectOptionWithMetadata {
                    value: value.to_owned(),
                    label: label.to_owned(),
                    i18n: fr(label, desc),
                })
                .collect(),
            min: None,
            max: None,
            advanced: false,
            unit: None,
            i18n: fr(label, desc),
        };
    let boolean =
        |path: &str, label: &str, desc: Option<&str>, def: bool| ConfigFieldSchemaWithMetadata {
            path: path.to_owned(),
            label: label.to_owned(),
            description: desc.map(str::to_owned),
            field_type: ConfigFieldType::Boolean,
            required: false,
            default_value: Some(json!(def)),
            options: Vec::new(),
            min: None,
            max: None,
            advanced: false,
            unit: None,
            i18n: fr(label, desc),
        };
    let secret = |path: &str, label: &str, desc: Option<&str>| ConfigFieldSchemaWithMetadata {
        path: path.to_owned(),
        label: label.to_owned(),
        description: desc.map(str::to_owned),
        field_type: ConfigFieldType::Secret,
        required: false,
        default_value: None,
        options: Vec::new(),
        min: None,
        max: Some(500),
        advanced: true,
        unit: None,
        i18n: fr(label, desc),
    };

    ConfigSectionSchemaWithMetadata {
        module_id: MAIL_MODULE_ID.to_owned(),
        section_id: "mail".to_owned(),
        label: "Transactional email".to_owned(),
        description: Some(
            "Sender, reply address, language, transport and SMTP credentials for transactional messages (order confirmation, invoice, shipment notice). Credentials are stored encrypted."
                .to_owned(),
        ),
        scope_level: ScopeLevel::Store,
        category: ConfigSectionCategory::Mail,
        order: 40,
        i18n: fr(
            "E-mails transactionnels",
            Some(
                "Expéditeur, adresse de réponse, langue, transport et identifiants SMTP des messages transactionnels (confirmation de commande, facture, avis d'expédition). Les identifiants sont chiffrés au repos.",
            ),
        ),
        fields: vec![
            text(
                CONFIG_MAIL_SENDER_NAME,
                "Sender display name",
                Some("Defaults to the store name."),
                false,
                None,
                false,
            ),
            text(
                CONFIG_MAIL_SENDER_EMAIL,
                "Sender email address",
                Some("Used as the From address of every transactional message; must be a valid email address on a verified sending domain."),
                true,
                None,
                false,
            ),
            text(
                CONFIG_MAIL_REPLY_TO,
                "Reply-To address",
                Some("Optional. Customers replying to a transactional message reach this address."),
                false,
                None,
                false,
            ),
            select(
                CONFIG_MAIL_LOCALE,
                "Message language",
                Some("Language of the transactional message templates and formatted dates."),
                "fr-FR",
                vec![
                    ("fr-FR", "Français (France)", Some("Modèles et dates en français.")),
                    ("en-GB", "English (United Kingdom)", Some("Templates and dates in English.")),
                ],
            ),
            select(
                CONFIG_MAIL_TRANSPORT,
                "Transport",
                Some("In demo mode the capture transport is always selected first and no SMTP connection is ever opened. Outside demo, SMTP (encrypted) is the default; capture is for local development and tests only."),
                "smtp",
                vec![
                    ("smtp", "SMTP (encrypted)", Some("Encrypted SMTP relay (STARTTLS or TLS) via lettre.")),
                    ("capture", "Capture (simulated, no external send)", Some("In-process capture: messages are labelled simulated and never leave the server. Demo mode always uses this.")),
                ],
            ),
            text(
                CONFIG_MAIL_LINKS_BASE_URL,
                "Storefront origin for links",
                Some("Trusted origin used for every link in transactional messages (withdrawal form, tracking). Defaults to the store's base URL."),
                false,
                None,
                false,
            ),
            text(
                CONFIG_MAIL_SMTP_HOST,
                "SMTP host",
                Some("Hostname of the SMTP relay."),
                false,
                None,
                true,
            ),
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_MAIL_SMTP_PORT.to_owned(),
                label: "SMTP port".to_owned(),
                description: Some("587 for STARTTLS, 465 for implicit TLS.".to_owned()),
                field_type: ConfigFieldType::Integer,
                required: false,
                default_value: Some(json!(587)),
                options: Vec::new(),
                min: Some(1),
                max: Some(65535),
                advanced: true,
                unit: None,
                i18n: fr("Port SMTP", Some("587 pour STARTTLS, 465 pour TLS implicite.")),
            },
            select(
                CONFIG_MAIL_SMTP_SECURITY,
                "SMTP encryption",
                Some("Encryption is mandatory outside loopback: STARTTLS (default) or implicit TLS. 'none' is only accepted for loopback hosts (local tests)."),
                "starttls",
                vec![
                    ("starttls", "STARTTLS (recommended, port 587)", Some("Connexion chiffrée par STARTTLS.")),
                    ("tls", "Implicit TLS (port 465)", Some("Connexion TLS dès l'ouverture.")),
                    ("none", "None (loopback only)", Some("Uniquement pour un serveur local (127.0.0.1, ::1, localhost) — tests.")),
                ],
            ),
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_MAIL_SMTP_TIMEOUT_SECONDS.to_owned(),
                label: "SMTP timeout (seconds)".to_owned(),
                description: Some("A send that exceeds this timeout is treated as uncertain (the server may already have accepted the message).".to_owned()),
                field_type: ConfigFieldType::Integer,
                required: false,
                default_value: Some(json!(30)),
                options: Vec::new(),
                min: Some(5),
                max: Some(600),
                advanced: true,
                unit: Some("s".to_owned()),
                i18n: fr("Délai SMTP (secondes)", Some("Au-delà, l'envoi est marqué « à vérifier ».")),
            },
            secret(
                CONFIG_MAIL_SMTP_USERNAME,
                "SMTP username",
                Some("Leave empty for an open relay. Stored encrypted (AES-256-GCM)."),
            ),
            secret(
                CONFIG_MAIL_SMTP_PASSWORD,
                "SMTP password",
                Some("Stored encrypted (AES-256-GCM); never returned by the API."),
            ),
            boolean(
                CONFIG_MAIL_GUEST_TRACKING_ENABLED,
                "Send guest tracking links by email",
                Some("Disabled until P1.4 delivers the private guest tracking destination. The message contract and rendering are tested with the capture transport."),
                false,
            ),
            boolean(
                CONFIG_MAIL_PASSWORD_RESET_ENABLED,
                "Send password reset emails",
                Some("Disabled until P1.4 delivers the customer accounts flow. The message contract and rendering are tested with the capture transport."),
                false,
            ),
        ],
    }
}
