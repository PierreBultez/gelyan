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

pub mod account;
pub mod contract;
pub mod health;
pub mod kulamail;
pub mod outbox;
pub mod privacy;
pub mod render;
pub mod service;
pub mod settings;
pub mod smtp;
pub mod templates;

pub use contract::{
    CONTRACT_INFO_VERSION, ContractDocumentKind, ContractDocumentRef, WITHDRAWAL_FORM_VERSION,
    freeze_contract_documents_tx, register_contract_document,
};
pub use health::{MailHealth, MailHealthStatus, alert_receipts, mail_delivery_health};
pub use outbox::{
    EMAIL_TEMPLATE_VERSION, EmailIntent, EmailOutboxRow, EmailTemplateId, JOB_TYPE_EMAIL_DELIVER,
    MailEventScope, enqueue_email_tx, enqueue_invoice_sealed_tx, enqueue_order_confirmation_tx,
    enqueue_shipment_dispatch_tx,
};
pub use render::WithdrawalDestination;
pub use service::{
    DELIVERY_STATES, DeliveryActions, DeliveryFact, EmailContext, EmailOutboxDetail,
    EmailOutboxFilter, EmailOutboxListItem, EmailOutboxListResponse, KulamailJobHandler,
    MailJobHandler, MailService, get_email_outbox_detail, list_email_outbox, retry_email_outbox,
};
pub use settings::{
    CONFIG_MAIL_LINKS_BASE_URL, CONFIG_MAIL_LOCALE, CONFIG_MAIL_REPLY_TO, CONFIG_MAIL_SENDER_EMAIL,
    CONFIG_MAIL_SENDER_NAME, CONFIG_MAIL_SMTP_HOST, CONFIG_MAIL_SMTP_PASSWORD,
    CONFIG_MAIL_SMTP_PORT, CONFIG_MAIL_SMTP_SECURITY, CONFIG_MAIL_SMTP_TIMEOUT_SECONDS,
    CONFIG_MAIL_SMTP_USERNAME, CONFIG_MAIL_TRANSPORT, MAIL_MODULE_ID, MailSettings, SmtpSecurity,
    resolve_mail_settings,
};
pub use smtp::{SmtpEmailTransport, SmtpProfile, SmtpProfileSource};
pub use templates::{MailTemplateVariant, MailTemplates, TEMPLATE_NAMES};

use std::collections::BTreeMap;

use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, ConfigSelectOptionWithMetadata, ScopeLevel,
};
use serde_json::json;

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

    let mut section = ConfigSectionSchemaWithMetadata {
        module_id: MAIL_MODULE_ID.to_owned(),
        section_id: "mail".to_owned(),
        label: "Transactional email".to_owned(),
        description: Some(
            "Sender, reply address, language, transport and SMTP relay for transactional messages (order confirmation, invoice, shipment notice). Credentials are stored encrypted and bound to the relay of their scope."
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
                Some("Language of the transactional message templates and formatted dates. French is the only language with complete templates in this version."),
                "fr-FR",
                vec![("fr-FR", "Français (France)", Some("Modèles et dates en français."))],
            ),
            select(
                CONFIG_MAIL_TRANSPORT,
                "Transport",
                Some("In demo mode the capture transport is always selected first and no SMTP connection is ever opened. Outside demo, SMTP (encrypted) is the default; capture is for local development and tests only."),
                "smtp",
                vec![
                    ("kulamail", "KulaMail (HTTPS API)", Some("API HTTPS de KulaMail, avec suivi de livraison. Nécessite une connexion active et un expéditeur testé.")),
                    ("smtp", "SMTP (encrypted)", Some("Encrypted SMTP relay (STARTTLS or TLS) via lettre.")),
                    ("capture", "Capture (simulated, no external send)", Some("In-process capture: messages are labelled simulated and never leave the server. Demo mode always uses this.")),
                ],
            ),
            text(
                CONFIG_MAIL_LINKS_BASE_URL,
                "Storefront origin for links",
                Some("Trusted origin (https://host[:port], no path, no query) used for every link in transactional messages. Defaults to the store's base URL; an invalid value blocks delivery instead of being replaced."),
                false,
                None,
                false,
            ),
            text(
                CONFIG_MAIL_SMTP_HOST,
                "SMTP host",
                Some("Hostname of the SMTP relay. Port, encryption, timeout and credentials are always taken from the same scope as this host: a store that overrides the host must also set its own credentials."),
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
                Some("Encryption is mandatory: STARTTLS (default) or implicit TLS. 'none' is only accepted when the SMTP host is a literal loopback IP address (127.0.0.1, ::1) for local tests."),
                "starttls",
                vec![
                    ("starttls", "STARTTLS (recommended, port 587)", Some("Connexion chiffrée par STARTTLS.")),
                    ("tls", "Implicit TLS (port 465)", Some("Connexion TLS dès l'ouverture.")),
                    ("none", "None (loopback IP only)", Some("Uniquement vers une adresse IP de boucle locale (127.0.0.1, ::1) — tests.")),
                ],
            ),
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_MAIL_SMTP_TIMEOUT_SECONDS.to_owned(),
                label: "SMTP timeout (seconds)".to_owned(),
                description: Some("Bounded to 120 s, below the worker lease. A handoff that exceeds it after the message content was sent is treated as uncertain (the server may already have accepted the message).".to_owned()),
                field_type: ConfigFieldType::Integer,
                required: false,
                default_value: Some(json!(30)),
                options: Vec::new(),
                min: Some(5),
                max: Some(120),
                advanced: true,
                unit: Some("s".to_owned()),
                i18n: fr("Délai SMTP (secondes)", Some("Au-delà, l'envoi est marqué « à vérifier ».")),
            },
            secret(
                CONFIG_MAIL_SMTP_USERNAME,
                "SMTP username",
                Some("Leave empty for an open relay. Stored encrypted (AES-256-GCM) and only used with the SMTP host of the same scope."),
            ),
            secret(
                CONFIG_MAIL_SMTP_PASSWORD,
                "SMTP password",
                Some("Stored encrypted (AES-256-GCM); never returned by the API."),
            ),
        ],
    };
    // The Admin renders `fr-FR` texts (AGENTS §3.7): give every field a real French label.
    for field in &mut section.fields {
        if let Some((label, desc)) = french_field_text(&field.path) {
            field.i18n = fr(label, desc);
        }
        for option in &mut field.options {
            if let Some(label) = french_option_label(&field.path, &option.value) {
                let desc = option.i18n.get("fr-FR").and_then(|t| t.description.clone());
                option.i18n = fr(label, desc.as_deref());
            }
        }
    }
    section
}

fn french_field_text(path: &str) -> Option<(&'static str, Option<&'static str>)> {
    Some(match path {
        CONFIG_MAIL_SENDER_NAME => (
            "Nom de l’expéditeur",
            Some("Par défaut, le nom de la boutique."),
        ),
        CONFIG_MAIL_SENDER_EMAIL => (
            "Adresse d’expédition",
            Some(
                "Adresse « De » de chaque message transactionnel : une adresse valide d’un domaine d’envoi vérifié.",
            ),
        ),
        CONFIG_MAIL_REPLY_TO => (
            "Adresse de réponse",
            Some("Facultative. Les clients qui répondent à un message écrivent à cette adresse."),
        ),
        CONFIG_MAIL_LOCALE => (
            "Langue des messages",
            Some(
                "Le français est la seule langue dont les modèles sont complets dans cette version.",
            ),
        ),
        CONFIG_MAIL_TRANSPORT => (
            "Mode d’envoi",
            Some(
                "En mode démo, la capture est toujours utilisée et aucune connexion SMTP n’est ouverte. Sinon, SMTP chiffré par défaut ; la capture sert au développement et aux tests.",
            ),
        ),
        CONFIG_MAIL_LINKS_BASE_URL => (
            "Origine des liens de la boutique",
            Some(
                "Origine de confiance (https://hôte[:port], sans chemin ni paramètre) de tous les liens des messages. Par défaut, l’adresse de la boutique ; une valeur invalide est refusée, jamais remplacée.",
            ),
        ),
        CONFIG_MAIL_SMTP_HOST => (
            "Serveur SMTP",
            Some(
                "Le port, le chiffrement, le délai et les identifiants sont toujours lus au même niveau que ce serveur : une boutique qui le remplace doit aussi saisir ses identifiants.",
            ),
        ),
        CONFIG_MAIL_SMTP_SECURITY => (
            "Chiffrement SMTP",
            Some(
                "Obligatoire : STARTTLS (par défaut) ou TLS implicite. « Aucun » n’est accepté que vers une adresse IP de boucle locale (127.0.0.1, ::1), pour les tests.",
            ),
        ),
        CONFIG_MAIL_SMTP_USERNAME => (
            "Identifiant SMTP",
            Some(
                "Vide pour un relais ouvert. Chiffré au repos et utilisé uniquement avec le serveur SMTP du même niveau.",
            ),
        ),
        CONFIG_MAIL_SMTP_PASSWORD => (
            "Mot de passe SMTP",
            Some("Chiffré au repos ; jamais renvoyé par l’API."),
        ),
        _ => return None,
    })
}

fn french_option_label(path: &str, value: &str) -> Option<&'static str> {
    Some(match (path, value) {
        (CONFIG_MAIL_TRANSPORT, "kulamail") => "KulaMail (API HTTPS)",
        (CONFIG_MAIL_TRANSPORT, "smtp") => "SMTP personnalisé (chiffré)",
        (CONFIG_MAIL_TRANSPORT, "capture") => "Capture (simulation, aucun envoi externe)",
        (CONFIG_MAIL_SMTP_SECURITY, "starttls") => "STARTTLS (recommandé, port 587)",
        (CONFIG_MAIL_SMTP_SECURITY, "tls") => "TLS implicite (port 465)",
        (CONFIG_MAIL_SMTP_SECURITY, "none") => "Aucun (IP de boucle locale uniquement)",
        _ => return None,
    })
}

#[cfg(test)]
mod section_tests {
    use super::*;

    #[test]
    fn every_mail_setting_has_a_french_admin_label() {
        let section = core_mail_config_section_with_metadata();
        for field in &section.fields {
            let fr = field.i18n.get("fr-FR").expect("fr-FR label");
            assert_ne!(fr.label, field.label, "{} is not translated", field.path);
            for option in &field.options {
                let fr = option.i18n.get("fr-FR").expect("fr-FR option");
                if option.value != "fr-FR" {
                    assert_ne!(fr.label, option.label, "{}={}", field.path, option.value);
                }
            }
        }
    }
}
