#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

//! Official Gelyan **Bank Transfer** payment module (`gelyan-payment-bank-transfer`).
//!
//! Strictly zero Axum / HTTP framework dependencies.
//!
//! Per `docs/specs/checkout-and-payment-state-machine.md §5`:
//! - Places orders in `order_status = 'pending'`, `payment_status = 'pending'`,
//!   `fulfillment_status = 'unfulfilled'`.
//! - Never marks an order paid or confirmed automatically at checkout; funds must be
//!   reconciled and confirmed manually by an Admin via `POST /api/admin/v1/orders/{id}/confirm-bank-transfer`.
//! - Exposes a declarative [`ConfigSectionSchemaWithMetadata`] validated via [`ConfigSectionSchemaWithMetadata::validate`]
//!   and resolves live multi-scope overrides (`Channel -> Global -> startup fallback`) when wired
//!   to a [`ConfigResolver`].

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_ext::{
    BankTransferInstructions, ConfigResolver, GelyanModule, PaymentInitiationContext,
    PaymentInitiationResult, PaymentProvider,
};
use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, GelyanError, Scope, ScopeLevel,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

/// Stable module & provider code stored in `order_payments.provider_code`.
pub const BANK_TRANSFER_CODE: &str = "bank_transfer";

/// Minimum allowed unpaid bank-transfer expiration window in days (`§5.1`).
pub const MIN_EXPIRATION_DAYS: i64 = 1;
/// Default unpaid bank-transfer expiration window in days (`§5.1`).
pub const DEFAULT_EXPIRATION_DAYS: i64 = 7;
/// Maximum allowed unpaid bank-transfer expiration window in days (`§5.1`).
pub const MAX_EXPIRATION_DAYS: i64 = 30;

const SECONDS_PER_DAY: i64 = 86_400;
const DEMO_IBAN: &str = "FR0000000000000000000000000";

/// Runtime configuration for [`BankTransferProvider`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankTransferConfig {
    pub enabled: bool,
    pub title: String,
    pub account_holder: String,
    pub bank_name: String,
    pub iban: String,
    pub bic: String,
    pub instructions_i18n: String,
    pub expiration_days: i64,
}

impl BankTransferConfig {
    /// Blank configuration template used when loading production environment variables.
    ///
    /// Fails [`Self::validate`] until `account_holder`, `iban`, and `bic` are explicitly supplied
    /// (or `enabled` is set to `false`). Production servers MUST never fall back to demo IBAN/BIC values.
    #[must_use]
    pub fn unconfigured() -> Self {
        Self {
            enabled: true,
            title: "Virement bancaire".to_owned(),
            account_holder: String::new(),
            bank_name: String::new(),
            iban: String::new(),
            bic: String::new(),
            instructions_i18n: "Merci d'indiquer votre numéro de commande en référence du virement. Votre commande sera confirmée dès réception des fonds.".to_owned(),
            expiration_days: DEFAULT_EXPIRATION_DAYS,
        }
    }

    /// Explicit demo-only fallback configuration (ONLY allowed when `GELYAN_DEMO_MODE=true` or in tests).
    ///
    /// Uses an explicitly synthetic non-routable BIC (`KPNGFR00XXX`) and placeholder demo details.
    #[must_use]
    pub fn demo_defaults() -> Self {
        Self {
            enabled: true,
            title: "Virement bancaire (Démo)".to_owned(),
            account_holder: "Kopang Demo SAS (NE PAS PAYER)".to_owned(),
            bank_name: "Banque Fictive Démo".to_owned(),
            iban: DEMO_IBAN.to_owned(),
            bic: "KPNGFR00XXX".to_owned(),
            instructions_i18n: "MODE DÉMONSTRATION — Ne réalisez aucun virement réel. Indiquez la référence de commande pour simuler la confirmation en back-office.".to_owned(),
            expiration_days: DEFAULT_EXPIRATION_DAYS,
        }
    }

    /// Validate configuration invariants defined in `docs/specs/checkout-and-payment-state-machine.md §5.1`.
    pub fn validate(&self) -> Result<(), GelyanError> {
        let mut fields = BTreeMap::new();

        if !(MIN_EXPIRATION_DAYS..=MAX_EXPIRATION_DAYS).contains(&self.expiration_days) {
            fields.insert(
                "expiration_days".to_owned(),
                vec![format!(
                    "must be between {MIN_EXPIRATION_DAYS} and {MAX_EXPIRATION_DAYS} days"
                )],
            );
        }
        if self.title.trim().is_empty() {
            fields.insert("title".to_owned(), vec!["must not be empty".to_owned()]);
        }
        if self.enabled {
            if self.account_holder.trim().is_empty() {
                fields.insert(
                    "account_holder".to_owned(),
                    vec!["required when bank_transfer is enabled".to_owned()],
                );
            }
            if self.iban.trim().is_empty() {
                fields.insert(
                    "iban".to_owned(),
                    vec!["required when bank_transfer is enabled".to_owned()],
                );
            }
            if self.bic.trim().is_empty() {
                fields.insert(
                    "bic".to_owned(),
                    vec!["required when bank_transfer is enabled".to_owned()],
                );
            }
        }

        if !fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "invalid_bank_transfer_config".to_owned(),
                message: "invalid bank_transfer configuration".to_owned(),
                fields,
            });
        }
        Ok(())
    }
}

/// Official Gelyan Bank Transfer payment module.
#[derive(Clone)]
pub struct BankTransferProvider {
    config: BankTransferConfig,
    resolver: Option<Arc<dyn ConfigResolver>>,
    demo_mode: bool,
}

impl std::fmt::Debug for BankTransferProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BankTransferProvider")
            .field("config", &self.config)
            .field("has_config_resolver", &self.resolver.is_some())
            .finish()
    }
}

impl BankTransferProvider {
    /// Construct a validated [`BankTransferProvider`] from explicit startup configuration.
    pub fn new(config: BankTransferConfig) -> Result<Self, GelyanError> {
        Self::new_with_demo_mode(config, false)
    }

    /// Validate startup bank details under the same demo restrictions as live configuration.
    pub fn new_with_demo_mode(
        config: BankTransferConfig,
        demo_mode: bool,
    ) -> Result<Self, GelyanError> {
        Self::validate_demo_iban(demo_mode, &config.iban)?;
        config.validate()?;
        Ok(Self {
            config,
            resolver: None,
            demo_mode,
        })
    }

    /// Validate an IBAN before it is accepted or displayed by a demo installation.
    pub fn validate_demo_iban(demo_mode: bool, iban: &str) -> Result<(), GelyanError> {
        if demo_mode && iban.trim() != DEMO_IBAN {
            return Err(GelyanError::Validation {
                code: "bank_transfer_non_demo_iban".to_owned(),
                message: "bank transfer in demo mode requires the synthetic demo IBAN".to_owned(),
                fields: BTreeMap::from([("iban".to_owned(), vec!["use the demo IBAN".to_owned()])]),
            });
        }
        Ok(())
    }

    /// Attach a dynamic multi-scope [`ConfigResolver`] so runtime overrides stored in
    /// `config_values` (`Channel -> Global`) take precedence over startup defaults while
    /// preserving the anti-IBAN validation guard.
    #[must_use]
    pub fn with_config_resolver(mut self, resolver: Arc<dyn ConfigResolver>) -> Self {
        self.resolver = Some(resolver);
        self
    }

    /// Construct a demo-mode [`BankTransferProvider`] with explicitly synthetic placeholder details.
    ///
    /// Production binaries MUST only call this when `GELYAN_DEMO_MODE=true`.
    #[must_use]
    pub fn demo() -> Self {
        Self {
            config: BankTransferConfig::demo_defaults(),
            resolver: None,
            demo_mode: true,
        }
    }

    /// Access the startup/fallback provider configuration.
    #[must_use]
    pub fn config(&self) -> &BankTransferConfig {
        &self.config
    }

    /// Resolve effective configuration for a channel using the attached [`ConfigResolver`]
    /// (falling back to startup config for any unset path, and enforcing [`BankTransferConfig::validate`]).
    pub async fn resolve_config_for_channel(
        &self,
        channel_id: Uuid,
    ) -> Result<BankTransferConfig, GelyanError> {
        let Some(resolver) = &self.resolver else {
            return Ok(self.config.clone());
        };

        let scope = Scope::Channel(channel_id);
        let mut cfg = self.config.clone();

        // Only EXPLICIT rows stored in `config_values` override the startup configuration
        // (env / demo mode). Schema defaults never silently replace startup values.
        let explicit = resolver
            .get_module_values(scope, BANK_TRANSFER_CODE)
            .await?;
        let text = |path: &str| {
            explicit
                .get(path)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };

        if let Some(b) = explicit.get("enabled").and_then(serde_json::Value::as_bool) {
            cfg.enabled = b;
        }
        if let Some(v) = text("title") {
            cfg.title = v;
        }
        if let Some(v) = text("account_holder") {
            cfg.account_holder = v;
        }
        if let Some(v) = explicit
            .get("bank_name")
            .and_then(serde_json::Value::as_str)
        {
            cfg.bank_name = v.to_owned();
        }
        if let Some(iban) = explicit.get("iban").and_then(serde_json::Value::as_str) {
            Self::validate_demo_iban(self.demo_mode, iban)?;
            if let Some(v) = text("iban") {
                cfg.iban = v;
            }
        }
        if let Some(v) = text("bic") {
            cfg.bic = v;
        }
        if let Some(v) = text("instructions_i18n") {
            cfg.instructions_i18n = v;
        }
        if let Some(days) = explicit
            .get("expiration_days")
            .and_then(serde_json::Value::as_i64)
        {
            cfg.expiration_days = days;
        }

        cfg.validate()?;
        Ok(cfg)
    }

    /// Declarative schema whose `default_value`s mirror the effective startup configuration
    /// (env vars / demo mode), so the Admin UI "default" badge and any default-based resolution
    /// always match what checkout actually uses when no explicit override exists.
    #[must_use]
    pub fn config_section_schema_with_defaults(
        startup: &BankTransferConfig,
    ) -> gelyan_types::ConfigSectionSchema {
        Self::config_section_schema_with_defaults_with_metadata(startup).into()
    }

    pub fn config_section_schema_with_defaults_with_metadata(
        startup: &BankTransferConfig,
    ) -> ConfigSectionSchemaWithMetadata {
        let mut schema = Self::config_section_schema_with_metadata();
        let non_empty = |v: &str| {
            let t = v.trim();
            (!t.is_empty()).then(|| json!(t))
        };
        for field in &mut schema.fields {
            field.default_value = match field.path.as_str() {
                "enabled" => Some(json!(startup.enabled)),
                "title" => non_empty(&startup.title),
                "account_holder" => non_empty(&startup.account_holder),
                "bank_name" => non_empty(&startup.bank_name),
                "iban" => non_empty(&startup.iban),
                "bic" => non_empty(&startup.bic),
                "instructions_i18n" => non_empty(&startup.instructions_i18n),
                "expiration_days" => Some(json!(startup.expiration_days)),
                _ => field.default_value.take(),
            };
        }
        schema
    }

    /// Return the declarative [`ConfigSectionSchemaWithMetadata`] with specification defaults (`§5.1`).
    #[must_use]
    pub fn config_section_schema() -> gelyan_types::ConfigSectionSchema {
        Self::config_section_schema_with_metadata().into()
    }

    pub fn config_section_schema_with_metadata() -> ConfigSectionSchemaWithMetadata {
        let fr = |label: &str, desc: Option<&str>| {
            BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
        };
        ConfigSectionSchemaWithMetadata {
            module_id: BANK_TRANSFER_CODE.to_owned(),
            section_id: "settings".to_owned(),
            label: "Bank Transfer".to_owned(),
            description: Some(
                "Offline SEPA/wire bank transfer payment method. Orders remain pending until an Admin manually confirms receipt of funds."
                    .to_owned(),
            ),
            scope_level: ScopeLevel::Channel,
            category: ConfigSectionCategory::Payments,
            order: 10,
            i18n: fr(
                "Virement bancaire",
                Some("Vous confirmez vous-même la réception des fonds dans chaque commande."),
            ),
            fields: vec![
                ConfigFieldSchemaWithMetadata {
                    path: "enabled".to_owned(),
                    label: "Enabled".to_owned(),
                    description: Some("Enable Bank Transfer at checkout for this channel.".to_owned()),
                    field_type: ConfigFieldType::Boolean,
                    required: false,
                    default_value: Some(json!(true)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Activé",
                        Some("Proposer le virement bancaire au moment du paiement pour ce canal."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "title".to_owned(),
                    label: "Method Title".to_owned(),
                    description: Some("Customer-facing payment method title.".to_owned()),
                    field_type: ConfigFieldType::Text,
                    required: true,
                    default_value: Some(json!("Virement bancaire")),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Nom affiché au client",
                        Some("Intitulé présenté lors du choix du moyen de paiement."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "account_holder".to_owned(),
                    label: "Account Holder".to_owned(),
                    description: Some("Legal beneficiary name displayed on wire instructions.".to_owned()),
                    field_type: ConfigFieldType::Text,
                    required: true,
                    default_value: None,
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Titulaire du compte",
                        Some("Nom du bénéficiaire affiché sur les instructions de virement."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "bank_name".to_owned(),
                    label: "Bank Name".to_owned(),
                    description: Some("Name of the receiving credit institution.".to_owned()),
                    field_type: ConfigFieldType::Text,
                    required: false,
                    default_value: None,
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Banque",
                        Some("Nom de l'établissement bancaire destinataire."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "iban".to_owned(),
                    label: "IBAN".to_owned(),
                    description: Some("International Bank Account Number for incoming transfers.".to_owned()),
                    field_type: ConfigFieldType::Text,
                    required: true,
                    default_value: None,
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "IBAN",
                        Some("Numéro de compte bancaire international pour les virements entrants."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "bic".to_owned(),
                    label: "BIC / SWIFT".to_owned(),
                    description: Some("Bank Identifier Code.".to_owned()),
                    field_type: ConfigFieldType::Text,
                    required: true,
                    default_value: None,
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr("BIC", Some("Code d'identification bancaire (BIC / SWIFT).")),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "instructions_i18n".to_owned(),
                    label: "Customer Instructions".to_owned(),
                    description: Some(
                        "Wire transfer instructions shown on the order confirmation screen."
                            .to_owned(),
                    ),
                    field_type: ConfigFieldType::Textarea,
                    required: false,
                    default_value: Some(json!(
                        "Merci d'indiquer votre numéro de commande en référence du virement. Votre commande sera confirmée dès réception des fonds."
                    )),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Instructions affichées après la commande",
                        Some("Texte affiché au client sur l'écran de confirmation."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "expiration_days".to_owned(),
                    label: "Expiration Window (Days)".to_owned(),
                    description: Some(
                        "Number of days (1..=30) before an unpaid bank-transfer order expires automatically."
                            .to_owned(),
                    ),
                    field_type: ConfigFieldType::Integer,
                    required: true,
                    default_value: Some(json!(DEFAULT_EXPIRATION_DAYS)),
                    options: Vec::new(),
                    min: Some(MIN_EXPIRATION_DAYS),
                    max: Some(MAX_EXPIRATION_DAYS),
                    advanced: false,
                    unit: Some("jours".to_owned()),
                    i18n: fr(
                        "Annulation si non payée après",
                        Some("Nombre de jours (1 à 30) avant l'annulation automatique et la libération du stock."),
                    ),
                },
            ],
        }
    }
}

impl GelyanModule for BankTransferProvider {
    fn id(&self) -> &'static str {
        BANK_TRANSFER_CODE
    }

    fn name(&self) -> &'static str {
        "Gelyan Bank Transfer Payment"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn config_sections(&self) -> Vec<gelyan_types::ConfigSectionSchema> {
        self.config_sections_with_metadata()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    fn config_sections_with_metadata(&self) -> Vec<ConfigSectionSchemaWithMetadata> {
        vec![Self::config_section_schema_with_defaults_with_metadata(
            &self.config,
        )]
    }

    fn validate_config(
        &self,
        _scope: Scope,
        merged_explicit: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), GelyanError> {
        let iban = merged_explicit
            .get("iban")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&self.config.iban);
        Self::validate_demo_iban(self.demo_mode, iban)
    }
}

#[async_trait]
impl PaymentProvider for BankTransferProvider {
    fn code(&self) -> &'static str {
        BANK_TRANSFER_CODE
    }

    fn title(&self) -> &str {
        &self.config.title
    }

    fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    fn order_expiration_seconds(&self) -> i64 {
        self.config.expiration_days * SECONDS_PER_DAY
    }

    async fn is_enabled_for_scope(
        &self,
        channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<bool, GelyanError> {
        let cfg = self.resolve_config_for_channel(channel_id).await?;
        Ok(cfg.enabled)
    }

    async fn resolve_title(
        &self,
        channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<String, GelyanError> {
        let cfg = self.resolve_config_for_channel(channel_id).await?;
        Ok(cfg.title)
    }

    async fn resolve_order_expiration_seconds(
        &self,
        channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<i64, GelyanError> {
        let cfg = self.resolve_config_for_channel(channel_id).await?;
        Ok(cfg.expiration_days * SECONDS_PER_DAY)
    }

    async fn initiate_payment(
        &self,
        ctx: &PaymentInitiationContext,
    ) -> Result<PaymentInitiationResult, GelyanError> {
        let cfg = self.resolve_config_for_channel(ctx.channel_id).await?;
        if !cfg.enabled {
            return Err(GelyanError::Conflict {
                code: "payment_provider_disabled".to_owned(),
                message: "bank_transfer payment provider is disabled".to_owned(),
            });
        }

        let amount_display = ctx
            .grand_total
            .display_for_locale_with_minor_units(&ctx.store_locale, ctx.currency_minor_units);

        let instructions = BankTransferInstructions {
            account_holder: cfg.account_holder,
            bank_name: cfg.bank_name,
            iban: cfg.iban,
            bic: cfg.bic,
            reference: ctx.order_number.clone(),
            amount_display,
            currency: ctx.grand_total.currency.to_string(),
            instructions: cfg.instructions_i18n,
        };

        Ok(PaymentInitiationResult {
            provider_transaction_id: None,
            redirect_url: None,
            bank_transfer_instructions: Some(instructions),
            metadata: json!({
                "mode": "offline_bank_transfer",
                "expiration_days": cfg.expiration_days,
                "reference": ctx.order_number,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use gelyan_types::{CurrencyCode, Money};
    use rust_decimal::Decimal;
    use uuid::Uuid;

    use super::*;

    struct MapConfigResolver(BTreeMap<(&'static str, &'static str), serde_json::Value>);

    #[async_trait]
    impl ConfigResolver for MapConfigResolver {
        async fn get_value(
            &self,
            _scope: Scope,
            module_id: &str,
            path: &str,
        ) -> Result<Option<serde_json::Value>, GelyanError> {
            Ok(self
                .0
                .iter()
                .find(|((m, p), _)| *m == module_id && *p == path)
                .map(|(_, v)| v.clone()))
        }

        async fn get_module_values(
            &self,
            _scope: Scope,
            module_id: &str,
        ) -> Result<BTreeMap<String, serde_json::Value>, GelyanError> {
            Ok(self
                .0
                .iter()
                .filter(|((m, _), _)| *m == module_id)
                .map(|((_, p), v)| ((*p).to_owned(), v.clone()))
                .collect())
        }

        async fn get_secret(
            &self,
            _scope: Scope,
            _module_id: &str,
            _path: &str,
        ) -> Result<Option<String>, GelyanError> {
            Ok(None)
        }
    }

    #[test]
    fn config_section_schema_passes_validation() {
        let provider = BankTransferProvider::demo();
        assert_eq!(provider.id(), "bank_transfer");
        let sections = provider.config_sections();
        assert_eq!(sections.len(), 1);
        assert!(sections[0].validate().is_ok());
        assert_eq!(sections[0].scope_level, ScopeLevel::Channel);
        assert!(sections[0].fields.iter().any(|f| f.path == "iban"));
        assert!(sections[0].fields.iter().any(|f| f.path == "bic"));
        assert!(
            sections[0]
                .fields
                .iter()
                .any(|f| f.path == "expiration_days" && f.min == Some(1) && f.max == Some(30))
        );
    }

    #[test]
    fn unconfigured_enabled_bank_transfer_is_rejected() {
        assert!(BankTransferProvider::new(BankTransferConfig::unconfigured()).is_err());

        let disabled = BankTransferConfig {
            enabled: false,
            ..BankTransferConfig::unconfigured()
        };
        assert!(BankTransferProvider::new(disabled).is_ok());
    }

    #[test]
    fn config_rejects_out_of_range_expiration_days() {
        let too_low = BankTransferConfig {
            expiration_days: 0,
            ..BankTransferConfig::demo_defaults()
        };
        assert!(BankTransferProvider::new(too_low).is_err());

        let too_high = BankTransferConfig {
            expiration_days: 31,
            ..BankTransferConfig::demo_defaults()
        };
        assert!(BankTransferProvider::new(too_high).is_err());
    }

    #[tokio::test]
    async fn demo_rejects_non_demo_iban_in_startup_settings_and_live_overrides() {
        let non_demo = "FR1111111111111111111111111";
        let config = BankTransferConfig {
            iban: non_demo.to_owned(),
            ..BankTransferConfig::demo_defaults()
        };
        assert!(matches!(
            BankTransferProvider::new_with_demo_mode(config, true),
            Err(GelyanError::Validation { code, .. }) if code == "bank_transfer_non_demo_iban"
        ));
        let provider =
            BankTransferProvider::demo().with_config_resolver(Arc::new(MapConfigResolver(
                BTreeMap::from([(("bank_transfer", "iban"), json!(non_demo))]),
            )));
        assert!(
            provider
                .resolve_config_for_channel(Uuid::now_v7())
                .await
                .is_err()
        );
        assert!(
            provider
                .validate_config(
                    Scope::Global,
                    &BTreeMap::from([("iban".to_owned(), json!(non_demo))])
                )
                .is_err()
        );
    }

    #[tokio::test]
    async fn initiate_payment_returns_wire_instructions_and_honors_config_resolver() {
        let mut overrides = BTreeMap::new();
        overrides.insert(
            ("bank_transfer", "iban"),
            json!("FR7630001007941234567890185"),
        );
        overrides.insert(("bank_transfer", "expiration_days"), json!(10));
        let provider = BankTransferProvider::new(BankTransferConfig::demo_defaults())
            .unwrap()
            .with_config_resolver(Arc::new(MapConfigResolver(overrides)));

        let channel_id = Uuid::now_v7();
        let store_id = Uuid::now_v7();
        assert_eq!(
            provider
                .resolve_order_expiration_seconds(channel_id, store_id)
                .await
                .unwrap(),
            10 * 86_400
        );

        let ctx = PaymentInitiationContext {
            order_id: Uuid::now_v7(),
            order_number: "ORD-2026-000001".to_owned(),
            channel_id,
            store_id,
            store_locale: "fr-FR".to_owned(),
            customer_email: "alice@example.invalid".to_owned(),
            attempt_number: 1,
            grand_total: Money::new(Decimal::from_str("89.90").unwrap(), CurrencyCode::EUR),
            currency_minor_units: 2,
            session_expires_at_unix: None,
            success_url: None,
            cancel_url: None,
        };

        let result = provider
            .initiate_payment(&ctx)
            .await
            .expect("initiate_payment must succeed");
        assert!(result.provider_transaction_id.is_none());
        assert!(result.redirect_url.is_none());
        let wire = result
            .bank_transfer_instructions
            .expect("wire instructions must be returned");
        assert_eq!(wire.reference, "ORD-2026-000001");
        assert_eq!(wire.amount_display, "89,90\u{202F}€");
        assert_eq!(wire.currency, "EUR");
        assert_eq!(wire.iban, "FR7630001007941234567890185");
    }

    #[tokio::test]
    async fn startup_config_wins_over_schema_defaults_without_explicit_overrides() {
        let mut startup = BankTransferConfig::demo_defaults();
        startup.expiration_days = 14;
        let provider = BankTransferProvider::new(startup.clone())
            .unwrap()
            .with_config_resolver(Arc::new(MapConfigResolver(BTreeMap::new())));

        let effective = provider
            .resolve_config_for_channel(Uuid::now_v7())
            .await
            .unwrap();
        assert_eq!(effective.title, startup.title);
        assert_eq!(effective.instructions_i18n, startup.instructions_i18n);
        assert_eq!(effective.expiration_days, 14);

        // Admin UI defaults mirror the startup configuration as well.
        let schema = &provider.config_sections()[0];
        let default_of = |path: &str| {
            schema
                .fields
                .iter()
                .find(|f| f.path == path)
                .and_then(|f| f.default_value.clone())
        };
        assert_eq!(default_of("title"), Some(json!(startup.title)));
        assert_eq!(default_of("expiration_days"), Some(json!(14)));
    }
}
