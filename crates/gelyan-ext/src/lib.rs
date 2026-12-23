#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

//! Stable, zero-Axum extension contracts for Gelyan modules.
//!
//! Domain crates (payment providers, shipping carriers, search engines, media storage,
//! email transports, e-invoicing connectors) implement traits from this crate without
//! coupling to Axum or any HTTP framework.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_types::{
    ConfigSectionSchema, ConfigSectionSchemaWithMetadata, CurrencyCode, GelyanError, Money, Scope,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod search;
pub use search::*;

/// Core descriptor implemented by every Gelyan module crate.
pub trait GelyanModule: Send + Sync {
    /// Stable snake_case identifier (e.g. `bank_transfer`, `search_meilisearch`).
    fn id(&self) -> &'static str;

    /// Human-readable display name.
    fn name(&self) -> &'static str;

    /// Semantic version of the module.
    fn version(&self) -> &'static str;

    /// Declarative configuration sections automatically rendered in the Admin UI.
    fn config_sections(&self) -> Vec<ConfigSectionSchema> {
        Vec::new()
    }

    /// Localized catalogue schema. Legacy extensions inherit safe display defaults.
    fn config_sections_with_metadata(&self) -> Vec<ConfigSectionSchemaWithMetadata> {
        self.config_sections().into_iter().map(Into::into).collect()
    }

    /// Optional cross-field / security validation hook invoked inside `ConfigService::update_values`
    /// BEFORE committing changes to PostgreSQL.
    ///
    /// `merged_explicit` contains all effective explicit overrides (both non-secret JSON values
    /// and decrypted `Secret` strings) for this module at `scope` after applying the pending batch.
    fn validate_config(
        &self,
        _scope: Scope,
        _merged_explicit: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), GelyanError> {
        Ok(())
    }
}

/// Zero-Axum, zero-SQLx configuration reader passed to modules that read live
/// multi-scope settings (`Store -> Channel -> Global -> Rust schema default`).
#[async_trait]
pub trait ConfigResolver: Send + Sync {
    /// Resolve a non-secret configuration value for the given scope, falling back to the
    /// field's schema `default_value` when no explicit row exists.
    async fn get_value(
        &self,
        scope: Scope,
        module_id: &str,
        path: &str,
    ) -> Result<Option<serde_json::Value>, GelyanError>;

    /// Return only the EXPLICIT non-secret values stored for `module_id`, resolved with
    /// `Store -> Channel -> Global` precedence, keyed by field path.
    ///
    /// Unlike [`Self::get_value`], schema `default_value`s are NEVER included: modules holding a
    /// startup configuration (env vars, demo mode) must layer these explicit overrides on top of
    /// it rather than letting schema defaults silently replace it. Implementations should resolve
    /// the whole module in a single round-trip.
    async fn get_module_values(
        &self,
        scope: Scope,
        module_id: &str,
    ) -> Result<std::collections::BTreeMap<String, serde_json::Value>, GelyanError>;

    /// Resolve and decrypt a `Secret` configuration value for the given scope.
    async fn get_secret(
        &self,
        scope: Scope,
        module_id: &str,
        path: &str,
    ) -> Result<Option<String>, GelyanError>;

    /// List and decrypt all configured `Secret` values for `(module_id, path)` across every scope
    /// (Global, Channel, Store). Used by webhook endpoints to verify multi-channel signing secrets
    /// before parsing untrusted webhook bodies (`C2`).
    async fn list_secret_values_all_scopes(
        &self,
        _module_id: &str,
        _path: &str,
    ) -> Result<Vec<(Scope, String)>, GelyanError> {
        Ok(Vec::new())
    }

    /// Resolve a module's explicit values and the given secrets together, from one consistent
    /// read when the implementation can, so a profile never mixes two saved versions.
    ///
    /// A secret that cannot be decrypted is reported as [`ProfileSecret::Unreadable`] instead of
    /// failing the whole read: the module decides what it means (P14C-004). Database errors still
    /// fail the call.
    async fn get_module_profile(
        &self,
        scope: Scope,
        module_id: &str,
        secret_paths: &[&str],
    ) -> Result<ModuleProfile, GelyanError> {
        let values = self.get_module_values(scope, module_id).await?;
        let mut secrets = BTreeMap::new();
        for path in secret_paths {
            if let Some(secret) = self.get_secret(scope, module_id, path).await? {
                secrets.insert((*path).to_owned(), ProfileSecret::Present(secret));
            }
        }
        Ok(ModuleProfile { values, secrets })
    }
}

/// A secret of a [`ModuleProfile`].
#[derive(Clone, PartialEq, Eq)]
pub enum ProfileSecret {
    Present(String),
    /// Stored, but it cannot be decrypted (rotated master key, damaged row).
    Unreadable,
}

impl std::fmt::Debug for ProfileSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Present(_) => "Present(<redacted>)",
            Self::Unreadable => "Unreadable",
        })
    }
}

/// Explicit values and secrets of one module, as one scope sees them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleProfile {
    pub values: BTreeMap<String, serde_json::Value>,
    /// Secrets that are stored, by path. An absent path has no stored value.
    pub secrets: BTreeMap<String, ProfileSecret>,
}

/// Context passed to a [`PaymentProvider`] during Phase 2 of `PlaceOrder`
/// or during a serialized retry attempt (always executed strictly outside any SQL transaction).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentInitiationContext {
    pub order_id: Uuid,
    pub order_number: String,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    /// Store BCP 47 locale (e.g. `fr-FR`) used for customer-facing display strings & PSP locale.
    pub store_locale: String,
    /// Customer email passed to hosted PSP checkout pages (e.g. Stripe `customer_email`).
    #[serde(default)]
    pub customer_email: String,
    pub attempt_number: i32,
    pub grand_total: Money,
    pub currency_minor_units: u32,
    /// Drift-safe session expiration timestamp (Unix seconds UTC) pre-aligned by `gelyan-core`
    /// (`session.expires_at >= now + 31 min` and `<= orders.expires_at - buffer`).
    #[serde(default)]
    pub session_expires_at_unix: Option<i64>,
    /// Optional storefront return URL on payment success.
    #[serde(default)]
    pub success_url: Option<String>,
    /// Optional storefront return URL on payment cancellation/abandonment.
    #[serde(default)]
    pub cancel_url: Option<String>,
}

/// Expiry alignment policy exposed by hosted-session payment providers (e.g. Stripe `§6.2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PaymentExpiryPolicy {
    /// Hosted checkout session duration in minutes (`Some(35)` for Stripe, `None` for offline wire).
    pub session_expiry_minutes: Option<i64>,
    /// Safety buffer in minutes separating `session.expires_at` from `orders.expires_at` (Stripe default: `5`).
    pub order_expiry_buffer_minutes: i64,
    /// Maximum total reservation window in minutes from `orders.created_at` (Stripe default: `120`).
    pub max_reservation_minutes: Option<i64>,
}

/// Result of attempting to explicitly expire a prior open PSP checkout session (`§6.3` Step B).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExpireSessionOutcome {
    /// Session was expired cleanly (or was already expired/void).
    Expired,
    /// Session completed checkout with an asynchronous payment method (e.g. SEPA Direct Debit)
    /// whose settlement is STILL in progress (`status == "complete"`, `payment_status == "unpaid"`).
    /// Caller MUST NOT mark the order paid and MUST NOT create a duplicate session (`C1`).
    Processing,
    /// Session was ALREADY settled/paid at the PSP (`payment_status ∈ {"paid", "no_payment_required"}`)
    /// — caller MUST abort retry and reconcile capture!
    AlreadyPaid {
        provider_transaction_id: String,
        amount_minor: i64,
        currency: String,
        payment_intent_id: Option<String>,
        charge_id: Option<String>,
    },
}

/// Offline wire-transfer instructions displayed to the shopper after placing an order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankTransferInstructions {
    pub account_holder: String,
    pub bank_name: String,
    pub iban: String,
    pub bic: String,
    /// Mandatory wire reference (`order_number`, e.g. `ORD-2026-000001`).
    pub reference: String,
    /// Formatted amount string produced via `Money::display_with_minor_units()`.
    pub amount_display: String,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Human-readable payment instructions shown on confirmation.
    pub instructions: String,
}

/// Outcome returned by [`PaymentProvider::initiate_payment`] during Phase 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentInitiationResult {
    /// Optional external transaction/session identifier (e.g. Stripe `cs_...`).
    pub provider_transaction_id: Option<String>,
    /// Optional hosted redirect URL (Stripe Checkout Sessions in Sprint 4).
    pub redirect_url: Option<String>,
    /// Optional bank transfer instructions (Bank Transfer in Sprint 1).
    pub bank_transfer_instructions: Option<BankTransferInstructions>,
    /// Structured provider metadata persisted on `order_payments.metadata`.
    pub metadata: serde_json::Value,
}

/// Context passed to [`PaymentProvider::execute_refund`] strictly outside any SQL transaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentRefundContext {
    pub payment_refund_id: Uuid,
    pub order_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub amount: Money,
    pub currency_minor_units: u32,
    pub provider_transaction_id: Option<String>,
    pub payment_intent_id: Option<String>,
    pub charge_id: Option<String>,
    pub reason: String,
    /// Deterministic PSP idempotency key (`refund:{payment_refund_id}`).
    pub idempotency_key: String,
}

/// Outcome returned by [`PaymentProvider::execute_refund`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentRefundResult {
    /// External PSP refund identifier (e.g. Stripe `re_...`).
    pub provider_refund_id: String,
    /// Optional PSP refund status (`succeeded`, `pending`, etc.).
    pub status: Option<String>,
    /// Structured provider metadata merged into `payment_refunds.metadata`.
    pub metadata: serde_json::Value,
}

/// Payment provider extension trait (implemented by `gelyan-payment-*` crates).
/// Effective provider mode safe to expose in the Admin dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentServiceMode {
    Disabled,
    Test,
    Live,
    Mixed,
    Unavailable,
}

/// One setting as it was recorded for the price history (P1.4i). Secrets and free text are never
/// copied: only the fact that they were filled in is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedSetting {
    pub module_id: String,
    pub scope: Scope,
    pub path: String,
    pub value: Option<serde_json::Value>,
    pub is_set: bool,
}

/// Delivery and payment settings in force at one past instant.
///
/// Carriers and payment providers answer from this record whether a basket could be delivered and
/// paid, without any call and without reading today's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedSettings {
    rows: Vec<RecordedSetting>,
    /// Startup values each module declared ([`PaymentProvider::recorded_defaults`],
    /// [`ShippingCarrier::recorded_defaults`]), as they were recorded at that instant.
    startup: BTreeMap<String, serde_json::Value>,
}

impl RecordedSettings {
    #[must_use]
    pub fn new(rows: Vec<RecordedSetting>) -> Self {
        Self {
            rows,
            startup: BTreeMap::new(),
        }
    }

    /// Settings with the startup values the modules declared at that instant.
    #[must_use]
    pub fn with_startup(
        rows: Vec<RecordedSetting>,
        startup: BTreeMap<String, serde_json::Value>,
    ) -> Self {
        Self { rows, startup }
    }

    /// Startup values recorded for a module at that instant, or `None` when none were recorded:
    /// a module that falls back to them cannot then tell what a shopper could do (review
    /// P14I-038). They never come from the running process.
    #[must_use]
    pub fn startup(&self, module_id: &str) -> Option<&serde_json::Value> {
        self.startup.get(module_id)
    }

    fn effective(
        &self,
        module_id: &str,
        channel_id: Uuid,
        store_id: Option<Uuid>,
    ) -> BTreeMap<&str, &RecordedSetting> {
        let rank = |scope: Scope| match scope {
            Scope::Global => Some(0_u8),
            Scope::Channel(id) if id == channel_id => Some(1),
            Scope::Store(id) if Some(id) == store_id => Some(2),
            Scope::Channel(_) | Scope::Store(_) => None,
        };
        let mut best: BTreeMap<&str, (u8, &RecordedSetting)> = BTreeMap::new();
        for row in self.rows.iter().filter(|row| row.module_id == module_id) {
            let Some(level) = rank(row.scope) else {
                continue;
            };
            if best.get(row.path.as_str()).is_none_or(|(b, _)| *b < level) {
                best.insert(&row.path, (level, row));
            }
        }
        best.into_iter()
            .map(|(path, (_, row))| (path, row))
            .collect()
    }

    /// Recorded values of a module, resolved `Store -> Channel -> Global` like
    /// [`ConfigResolver::get_module_values`].
    #[must_use]
    pub fn values(
        &self,
        module_id: &str,
        channel_id: Uuid,
        store_id: Option<Uuid>,
    ) -> BTreeMap<String, serde_json::Value> {
        self.effective(module_id, channel_id, store_id)
            .into_iter()
            .filter_map(|(path, row)| Some((path.to_owned(), row.value.clone()?)))
            .collect()
    }

    /// Whether a setting was filled in, or `None` when nothing was stored for it.
    #[must_use]
    pub fn is_set(
        &self,
        module_id: &str,
        channel_id: Uuid,
        store_id: Option<Uuid>,
        path: &str,
    ) -> Option<bool> {
        self.effective(module_id, channel_id, store_id)
            .get(path)
            .map(|row| row.is_set)
    }
}

#[async_trait]
pub trait PaymentProvider: Send + Sync {
    /// Stable provider code stored in `order_payments.provider_code`.
    fn code(&self) -> &'static str;

    /// Human-readable payment method title.
    fn title(&self) -> &str;

    /// Whether the payment provider is currently enabled.
    fn is_enabled(&self) -> bool {
        true
    }

    /// Default order expiration window in seconds applied during Phase 1 (`orders.expires_at`).
    fn order_expiration_seconds(&self) -> i64;

    /// Whether the provider opens a hosted, expirable payment session (e.g. a PSP Checkout
    /// Session) that a shopper can re-open through `POST /api/store/v1/orders/{id}/payment-attempts`
    /// (`checkout-and-payment-state-machine.md §6.3`).
    ///
    /// Defaults to `false`: offline methods (bank transfer) have no session to retry, so a retry
    /// request is rejected with `422 urn:gelyan:error:payment_provider_not_retryable` instead of
    /// allocating a useless new attempt.
    fn supports_hosted_session_retry(&self) -> bool {
        false
    }

    /// Scope-aware enabled check (defaults to [`Self::is_enabled`]).
    async fn is_enabled_for_scope(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<bool, GelyanError> {
        Ok(self.is_enabled())
    }

    /// Startup values that [`Self::is_enabled_in_record`] falls back to when a setting is not saved,
    /// as `(settings module id, values)`. The values must hold no secret: a credential is described
    /// by its presence only. The server records them when it starts, version by version, so a
    /// restart with other defaults is a dated change of the price history and a late replay reads
    /// the values of its own instant from [`RecordedSettings::startup`] (P1.4i, review P14I-038).
    /// `None`, the default, when the record never uses startup values.
    fn recorded_defaults(&self) -> Option<(&'static str, serde_json::Value)> {
        None
    }

    /// Whether the provider accepted orders under recorded settings (P1.4i). `None`, the default,
    /// means it cannot tell: a price is then never proven payable through it. A provider that falls
    /// back to startup values reads them from [`RecordedSettings::startup`], never from the running
    /// process, and answers `None` when none were recorded.
    fn is_enabled_in_record(
        &self,
        _settings: &RecordedSettings,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Option<bool> {
        None
    }

    /// Optional health telemetry from the provider's effective checkout configuration.
    async fn service_mode(
        &self,
        _channel_id: Option<Uuid>,
        _store_id: Option<Uuid>,
    ) -> PaymentServiceMode {
        PaymentServiceMode::Unavailable
    }

    /// Scope-aware payment title resolution (defaults to [`Self::title`]).
    async fn resolve_title(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<String, GelyanError> {
        Ok(self.title().to_owned())
    }

    /// Scope-aware unpaid order expiration window in seconds (defaults to [`Self::order_expiration_seconds`]).
    async fn resolve_order_expiration_seconds(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<i64, GelyanError> {
        Ok(self.order_expiration_seconds())
    }

    /// Scope-aware expiry alignment policy for hosted checkout sessions (default: no hosted session).
    async fn resolve_expiry_policy(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<PaymentExpiryPolicy, GelyanError> {
        Ok(PaymentExpiryPolicy::default())
    }

    /// Explicitly expire a prior open PSP session strictly outside any SQL transaction (`§6.3` Step B).
    async fn expire_session(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _provider_transaction_id: &str,
    ) -> Result<ExpireSessionOutcome, GelyanError> {
        Ok(ExpireSessionOutcome::Expired)
    }

    /// Whether this payment provider supports programmatic online refunds via [`Self::execute_refund`].
    ///
    /// Defaults to `false` (offline methods such as Bank Transfer return `false`; Stripe returns `true`).
    fn supports_online_refund(&self) -> bool {
        false
    }

    /// Execute an online refund strictly outside any SQL transaction.
    async fn execute_refund(
        &self,
        _ctx: &PaymentRefundContext,
    ) -> Result<PaymentRefundResult, GelyanError> {
        Err(GelyanError::Validation {
            code: "online_refund_not_supported".to_owned(),
            message: format!(
                "payment provider '{}' does not support online refunds",
                self.code()
            ),
            fields: BTreeMap::new(),
        })
    }

    /// Execute Phase 2 payment initiation outside any SQL transaction.
    ///
    /// Bank Transfer performs zero external HTTP calls and never marks an order paid;
    /// Stripe creates a Checkout Session with per-attempt idempotency (Sprint 4).
    async fn initiate_payment(
        &self,
        ctx: &PaymentInitiationContext,
    ) -> Result<PaymentInitiationResult, GelyanError>;
}

/// Kind of out-of-home pick-up point (`docs/specs/pickup-point-carriers.md §2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickupPointKind {
    #[default]
    Shop,
    Locker,
    Other,
}

/// Single opening time slot within a day (`time::Time`, local to the point).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpeningSlot {
    pub opens: time::Time,
    pub closes: time::Time,
}

/// Opening slots for one ISO weekday (`1 = Monday` ..= `7 = Sunday`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpeningDay {
    /// ISO weekday: `1` = Monday ..= `7` = Sunday.
    pub weekday: u8,
    pub slots: Vec<OpeningSlot>,
}

/// Announced future closure period (`from..=to`, inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosurePeriod {
    pub from: time::Date,
    pub to: time::Date,
}

/// Returns `true` when every day in `[today_paris, today_paris + 6 days]` (7 full consecutive days)
/// is covered by at least one closure period.
#[must_use]
pub fn is_closed_for_coming_week(closures: &[ClosurePeriod], today_paris: time::Date) -> bool {
    if closures.is_empty() {
        return false;
    }
    for offset in 0_i64..7 {
        let Some(day) = today_paris.checked_add(time::Duration::days(offset)) else {
            return false;
        };
        if !closures.iter().any(|c| day >= c.from && day <= c.to) {
            return false;
        }
    }
    true
}

/// Out-of-home pick-up point / relay location descriptor (`docs/specs/pickup-point-carriers.md §2`).
///
/// Carrier-specific field names never cross this boundary. Coordinates use exact [`Decimal`]
/// degrees (never `f32`/`f64`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickupPoint {
    /// Carrier's point identifier, opaque to Gelyan.
    pub id: String,
    pub carrier_code: String,
    pub method_code: String,
    pub name: String,
    /// 1 to 3 street address lines.
    pub street_lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    /// ISO 3166-1 alpha-2 country code.
    pub country_code: String,
    /// Decimal degrees (never `f64`).
    pub latitude: Option<Decimal>,
    /// Decimal degrees (never `f64`).
    pub longitude: Option<Decimal>,
    /// Distance in meters from the searched location.
    pub distance_meters: Option<u32>,
    pub opening_hours: Vec<OpeningDay>,
    /// Announced future closure periods.
    pub closures: Vec<ClosurePeriod>,
    pub max_weight_grams: Option<i64>,
    pub point_kind: PickupPointKind,
    pub wheelchair_accessible: Option<bool>,
}

/// Search parameters passed to [`ShippingCarrier::search_pickup_points`]
/// (`docs/specs/pickup-point-carriers.md §2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickupPointSearch {
    pub carrier_code: String,
    pub method_code: String,
    pub country_code: String,
    pub postcode: String,
    pub city: Option<String>,
    pub total_weight_grams: i64,
    /// Bounded `1..=20`.
    pub max_results: u8,
}

/// Everything a pick-up point search needs to know about a carrier's configuration, resolved
/// together. See [`ShippingCarrier::pickup_search_profile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickupSearchProfile {
    /// The method can be offered to shoppers in this scope right now.
    pub enabled: bool,
    pub eligible_countries: Vec<String>,
    /// Cache bucket of the cart weight; also the weight sent to the carrier.
    pub weight_band_grams: i64,
    pub max_results: u8,
    /// Changes whenever a setting that changes the carrier's answer changes (account, contract
    /// product…): cached results of another version are never served. `None` when results do not
    /// depend on such settings.
    pub config_version: Option<u64>,
}

/// Sanitized error category returned by carrier crates (`docs/specs/pickup-point-carriers.md §2`).
///
/// Raw carrier error strings never cross into shopper responses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CarrierErrorCategory {
    /// Timeout, HTTP 5xx, maintenance, or unreadable response.
    Unavailable,
    /// Carrier refused the search or lookup input (e.g. invalid postcode, country, weight or a
    /// service the merchant account may not use). Never tolerated at PlaceOrder.
    Rejected,
    /// Carrier credentials are missing or refused by the carrier.
    Misconfigured,
}

/// Machine error code for [`CarrierErrorCategory::Unavailable`].
pub const CARRIER_ERROR_UNAVAILABLE: &str = "pickup_search_unavailable";
/// Machine error code for [`CarrierErrorCategory::Rejected`].
pub const CARRIER_ERROR_REJECTED: &str = "carrier_rejected";
/// Machine error code for [`CarrierErrorCategory::Misconfigured`].
pub const CARRIER_ERROR_MISCONFIGURED: &str = "carrier_misconfigured";

/// Construct a sanitized [`GelyanError`] for a carrier failure category (zero carrier text).
#[must_use]
pub fn carrier_error(category: CarrierErrorCategory) -> GelyanError {
    match category {
        CarrierErrorCategory::Unavailable => GelyanError::ServiceUnavailableCode {
            code: CARRIER_ERROR_UNAVAILABLE.to_owned(),
            message: "pick-up point search is temporarily unavailable".to_owned(),
        },
        CarrierErrorCategory::Rejected => GelyanError::Validation {
            code: CARRIER_ERROR_REJECTED.to_owned(),
            message: "the pick-up point search input was rejected".to_owned(),
            fields: BTreeMap::new(),
        },
        CarrierErrorCategory::Misconfigured => GelyanError::ServiceUnavailableCode {
            code: CARRIER_ERROR_MISCONFIGURED.to_owned(),
            message: "pick-up point carrier credentials are missing or invalid".to_owned(),
        },
    }
}

/// Extract the [`CarrierErrorCategory`] from a [`GelyanError`] produced by a carrier crate.
#[must_use]
pub fn classify_carrier_error(err: &GelyanError) -> Option<CarrierErrorCategory> {
    match err {
        GelyanError::ServiceUnavailableCode { code, .. } if code == CARRIER_ERROR_UNAVAILABLE => {
            Some(CarrierErrorCategory::Unavailable)
        }
        GelyanError::ServiceUnavailableCode { code, .. } if code == CARRIER_ERROR_MISCONFIGURED => {
            Some(CarrierErrorCategory::Misconfigured)
        }
        GelyanError::ServiceUnavailable { .. } => Some(CarrierErrorCategory::Unavailable),
        GelyanError::Validation { code, .. } if code == CARRIER_ERROR_REJECTED => {
            Some(CarrierErrorCategory::Rejected)
        }
        _ => None,
    }
}

/// Configuration & connection health status reported by a pick-up carrier to the Admin UI.
///
/// Only [`Self::Ready`] offers the carrier at checkout. No status is ever a checkout error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickupCarrierStatus {
    Disabled,
    Ready,
    /// No credentials stored.
    MissingCredentials,
    /// Credentials stored in a format the carrier cannot accept.
    InvalidCredentials,
    /// The carrier answered that it refuses the stored credentials.
    CredentialsRefused,
    /// The contract value the carrier needs to select the service is not configured.
    MissingProductCode,
    /// The carrier answered that the account may not use the configured contract product.
    ProductCodeRefused,
    /// The carrier refuses even the synthetic search, for a reason it only identifies by number.
    RequestRefused,
    /// Carrier calls are switched off in this environment (demo without a local test origin).
    NetworkDisabled,
    /// The stored configuration cannot be read.
    Unavailable,
}

/// Outcome of the Admin « Tester la connexion » probe. Carries no carrier text and no credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickupConnectionOutcome {
    /// The carrier accepted the credentials and answered the synthetic search.
    Ready { points_found: usize },
    /// The carrier refused the stored credentials.
    CredentialsRefused,
    /// No credentials were sent and the carrier says an account is required.
    AccountRequired,
    /// No credentials were sent and the carrier answered: the service is reachable, nothing is
    /// proven about an account.
    ReachableWithoutAccount { points_found: usize },
    /// The carrier refused the configured contract product.
    ProductCodeRefused,
    /// The carrier refused the request for a reason it only identifies by number.
    Rejected { reason_code: Option<i32> },
    /// Timeout, outage or unreadable answer.
    Unavailable,
    /// No call was made: carrier calls are switched off in this environment.
    NetworkDisabled,
}

/// Output format of a carrier shipping label (`docs/specs/pickup-point-carriers.md §3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum LabelFormat {
    #[default]
    #[serde(rename = "a4")]
    A4,
    #[serde(rename = "a5")]
    A5,
    #[serde(rename = "10x15")]
    TenByFifteen,
}

impl LabelFormat {
    /// Stable lower-case code stored with the label and exposed in the Admin API.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::A4 => "a4",
            Self::A5 => "a5",
            Self::TenByFifteen => "10x15",
        }
    }

    /// Parse a stored/configured format code (`a4`, `a5`, `10x15`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "a4" => Some(Self::A4),
            "a5" => Some(Self::A5),
            "10x15" | "10×15" => Some(Self::TenByFifteen),
            _ => None,
        }
    }

    /// MIME type of every label produced by the carrier crates.
    #[must_use]
    pub const fn mime_type(self) -> &'static str {
        "application/pdf"
    }
}

impl std::fmt::Display for LabelFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Printer-friendly party of a shipping label request: the merchant (sender) or the shopper
/// (recipient). Only what the carrier needs to deliver the parcel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelParty {
    pub first_name: String,
    pub last_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    pub street_line1: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street_line2: Option<String>,
    pub postcode: String,
    pub city: String,
    /// ISO 3166-1 alpha-2 country code.
    pub country_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

impl LabelParty {
    /// Whether the party has the mandatory postal fields a carrier needs. Phone and e-mail stay
    /// optional: carriers use them for notifications only.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        !self.street_line1.trim().is_empty()
            && !self.postcode.trim().is_empty()
            && !self.city.trim().is_empty()
            && self.country_code.trim().len() == 2
            && (!self.first_name.trim().is_empty() || !self.last_name.trim().is_empty())
    }

    /// Full name as one string, used by carriers that take a single contact name.
    #[must_use]
    pub fn full_name(&self) -> String {
        let name = format!("{} {}", self.first_name.trim(), self.last_name.trim());
        name.trim().to_owned()
    }
}

/// Frozen pick-up point of a relay shipment, copied from `shipments.pickup_point_snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelPickupPoint {
    pub point_id: String,
    pub name: String,
    pub street_lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    pub country_code: String,
}

/// Input of [`ShippingCarrier::create_label`] (`docs/specs/pickup-point-carriers.md §6`).
///
/// The request carries no credentials and no channel configuration: each crate resolves the
/// merchant's contract settings and deployment credentials itself, so a caller can never point
/// a carrier at another origin or leak secrets into a job payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelRequest {
    /// Gelyan label row id, used to build the public label URL and to correlate results.
    pub label_id: Uuid,
    /// Reference transmitted to the carrier as the label id, so a carrier-side duplicate can be
    /// recognised (`OrderNo` / `shipperRef`).
    pub carrier_reference: String,
    /// Scope used to resolve the merchant's contract settings (product code, sender, format).
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub carrier_code: String,
    /// Shipment method code: `relay` (24R), `relay_xl` (24L) or `pickup`.
    pub method_code: String,
    /// Bounded, positive parcel weight in grams.
    pub weight_grams: i64,
    pub format: LabelFormat,
    pub sender: LabelParty,
    pub recipient: LabelParty,
    /// Frozen pick-up point for relay shipments; `None` for home-delivery carriers.
    pub pickup_point: Option<LabelPickupPoint>,
}

/// Output of a successful [`ShippingCarrier::create_label`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelResult {
    /// Carrier parcel / tracking number (becomes the shipment's tracking number).
    pub parcel_number: String,
    /// PDF bytes returned by the carrier (already bounded and checked by the crate).
    pub pdf: Vec<u8>,
    pub format: LabelFormat,
    /// Reference transmitted to the carrier for this label.
    pub carrier_reference: String,
}

/// Input of [`ShippingCarrier::cancel_label`] (Chapter P1.4h): cancels a created label at the
/// carrier. Carriers without a published cancellation service never implement it and the Admin
/// offers the portal-confirmation path instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelLabelRequest {
    pub label_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub carrier_reference: String,
    /// Carrier parcel / tracking number to cancel (`skybillNumber`).
    pub parcel_number: String,
}

/// Sanitized, carrier-neutral reason of a label failure (`docs/specs/pickup-point-carriers.md §6`).
/// Carrier text and codes never cross this boundary; the Admin maps this stable code to a French
/// message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelFailureReason {
    NotSupported,
    CancelNotSupported,
    WeightAboveLimit,
    PickupPointClosed,
    PickupPointUnknown,
    InvalidRecipient,
    InvalidSender,
    InvalidRequest,
    ShipmentNotLabelable,
    CredentialsRefused,
    ProductRefused,
    ContractRefused,
    QuotaExceeded,
    CarrierRefused,
    CarrierUnavailable,
    InvalidResponse,
    InvalidPdf,
    StorageError,
    Interrupted,
    Unknown,
}

impl LabelFailureReason {
    /// Stable snake_case code stored in `shipment_labels.failure_category`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotSupported => "not_supported",
            Self::CancelNotSupported => "cancel_not_supported",
            Self::WeightAboveLimit => "weight_above_limit",
            Self::PickupPointClosed => "pickup_point_closed",
            Self::PickupPointUnknown => "pickup_point_unknown",
            Self::InvalidRecipient => "invalid_recipient",
            Self::InvalidSender => "invalid_sender",
            Self::InvalidRequest => "invalid_request",
            Self::ShipmentNotLabelable => "shipment_not_labelable",
            Self::CredentialsRefused => "credentials_refused",
            Self::ProductRefused => "product_refused",
            Self::ContractRefused => "contract_refused",
            Self::QuotaExceeded => "quota_exceeded",
            Self::CarrierRefused => "carrier_refused",
            Self::CarrierUnavailable => "carrier_unavailable",
            Self::InvalidResponse => "invalid_response",
            Self::InvalidPdf => "invalid_pdf",
            Self::StorageError => "storage_error",
            Self::Interrupted => "interrupted",
            Self::Unknown => "unknown",
        }
    }

    /// Parse a stored `failure_category` back into its typed reason.
    #[must_use]
    pub fn from_code(raw: &str) -> Option<Self> {
        Some(match raw.trim() {
            "not_supported" => Self::NotSupported,
            "cancel_not_supported" => Self::CancelNotSupported,
            "weight_above_limit" => Self::WeightAboveLimit,
            "pickup_point_closed" => Self::PickupPointClosed,
            "pickup_point_unknown" => Self::PickupPointUnknown,
            "invalid_recipient" => Self::InvalidRecipient,
            "invalid_sender" => Self::InvalidSender,
            "invalid_request" => Self::InvalidRequest,
            "shipment_not_labelable" => Self::ShipmentNotLabelable,
            "credentials_refused" => Self::CredentialsRefused,
            "product_refused" => Self::ProductRefused,
            "contract_refused" => Self::ContractRefused,
            "quota_exceeded" => Self::QuotaExceeded,
            "carrier_refused" => Self::CarrierRefused,
            "carrier_unavailable" => Self::CarrierUnavailable,
            "invalid_response" => Self::InvalidResponse,
            "invalid_pdf" => Self::InvalidPdf,
            "storage_error" => Self::StorageError,
            "interrupted" => Self::Interrupted,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }
}

/// Typed label error (`docs/specs/pickup-point-carriers.md §6`). It separates the only retryable
/// case (the request never reached the carrier) from every case where the carrier may have
/// received it and could have created a billable parcel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "category", rename_all = "snake_case")]
pub enum LabelError {
    /// The carrier explicitly refused the request: no parcel was created. Terminal (`failed`).
    Rejected { reason: LabelFailureReason },
    /// Credentials, contract or contract product are missing or refused. Terminal (`failed`).
    Misconfigured { reason: LabelFailureReason },
    /// The failing operation happened before any byte of the request could reach the carrier
    /// (connection refused, DNS, TLS, connect timeout). The only case safe to retry automatically.
    UnavailableBeforeSend,
    /// The request may have reached the carrier: timeout after sending, truncated answer, 5xx,
    /// invalid PDF or response. The label becomes `uncertain` and is never retried automatically.
    Uncertain { reason: LabelFailureReason },
}

impl LabelError {
    /// Stable category code for logs and diagnostics (never contains carrier text).
    #[must_use]
    pub const fn category_code(self) -> &'static str {
        match self {
            Self::Rejected { .. } => "rejected",
            Self::Misconfigured { .. } => "misconfigured",
            Self::UnavailableBeforeSend => "unavailable_before_send",
            Self::Uncertain { .. } => "uncertain",
        }
    }

    /// Sanitized failure category stored on the label row for terminal/uncertain outcomes.
    #[must_use]
    pub const fn failure_reason(self) -> Option<LabelFailureReason> {
        match self {
            Self::Rejected { reason }
            | Self::Misconfigured { reason }
            | Self::Uncertain { reason } => Some(reason),
            Self::UnavailableBeforeSend => None,
        }
    }

    /// Whether the label must be marked `failed` (definite refusal / bad configuration).
    #[must_use]
    pub const fn is_definite_failure(self) -> bool {
        matches!(self, Self::Rejected { .. } | Self::Misconfigured { .. })
    }

    /// Whether the label must be marked `uncertain` with no automatic retry.
    #[must_use]
    pub const fn is_uncertain(self) -> bool {
        matches!(self, Self::Uncertain { .. })
    }
}

impl std::fmt::Display for LabelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected { reason } => {
                write!(f, "carrier rejected the label ({})", reason.as_str())
            }
            Self::Misconfigured { reason } => {
                write!(f, "label configuration is invalid ({})", reason.as_str())
            }
            Self::UnavailableBeforeSend => {
                f.write_str("carrier unavailable before the label request was sent")
            }
            Self::Uncertain { reason } => {
                write!(f, "label outcome is uncertain ({})", reason.as_str())
            }
        }
    }
}

impl std::error::Error for LabelError {}

/// Scope-aware label readiness reported to the Admin (no network call, no secret value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LabelReadinessStatus {
    NotSupported,
    /// Credentials, sender and contract settings are complete: labels can be generated.
    Ready,
    /// Demo mode without a loopback carrier mock: a local synthetic label is produced.
    Demo,
    MissingCredentials,
    InvalidCredentials,
    MissingSender,
    InvalidSender,
    MissingProductCode,
    InvalidProductCode,
    Unavailable,
}

/// Label readiness for one carrier in one scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelReadiness {
    pub status: LabelReadinessStatus,
    /// `format` is resolved only when the carrier configuration is readable.
    pub format: Option<LabelFormat>,
    /// Configured contract product code, when the carrier needs one (no secret).
    pub product_code_configured: bool,
    /// Credentials are present in the server environment (never their value).
    pub credentials_present: bool,
    /// Sender address is complete in the Admin settings.
    pub sender_configured: bool,
}

impl LabelReadiness {
    /// Readiness of a carrier that does not implement labels at all.
    #[must_use]
    pub const fn not_supported() -> Self {
        Self {
            status: LabelReadinessStatus::NotSupported,
            format: None,
            product_code_configured: false,
            credentials_present: false,
            sender_configured: false,
        }
    }

    /// Whether the Admin may generate labels in this scope.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(
            self.status,
            LabelReadinessStatus::Ready | LabelReadinessStatus::Demo
        )
    }
}

/// Scope-resolved label settings the core passes into [`LabelRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelSettings {
    pub format: LabelFormat,
    pub sender: LabelParty,
}

/// Cart context passed to [`ShippingCarrier::quote_rates`] to compute shipping options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingRateRequest {
    pub channel_id: Uuid,
    pub store_id: Uuid,
    /// Active store BCP 47 locale (e.g. `"fr-FR"`, `"en-US"`) for localized shipping descriptions.
    pub store_locale: String,
    /// ISO 3166-1 alpha-2 destination country code (e.g. `"FR"`, `"DE"`, `"GP"`).
    pub destination_country: String,
    pub destination_postcode: Option<String>,
    pub destination_is_eu_member: bool,
    /// `true` ONLY when destination belongs to the EU VAT territory (excludes DOM & special zones).
    pub destination_is_eu_vat_territory: bool,
    pub currency: CurrencyCode,
    pub currency_minor_units: u32,
    pub subtotal_excl_tax: Decimal,
    pub subtotal_incl_tax: Decimal,
    /// Total cart weight in grams (sum of `weight_grams * qty`).
    pub total_weight_grams: i64,
    pub item_count: usize,
    /// Whether the active channel prices are tax-inclusive (`channels.default_tax_included`).
    pub channel_tax_included: bool,
}

/// Single selectable shipping method quote returned by a [`ShippingCarrier`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingRateQuote {
    pub carrier_code: String,
    pub method_code: String,
    pub carrier_title: String,
    pub method_title: String,
    pub description: Option<String>,
    pub amount: Money,
    pub price_tax_included: bool,
    pub estimated_days_min: Option<u16>,
    pub estimated_days_max: Option<u16>,
    /// `true` when selecting this method requires choosing a pick-up point.
    #[serde(default)]
    pub is_pickup_point: bool,
    /// For pick-up methods: ISO-2 countries where a point may be searched for this cart weight.
    #[serde(default)]
    pub pickup_countries: Vec<String>,
}

/// One enabled shipping method and the destination countries it serves, used by the generated
/// delivery and returns legal block (P1.4g). No price is exposed here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryMethodSummary {
    pub title: String,
    pub countries: Vec<String>,
}

/// Shipping carrier extension trait (implemented by `gelyan-shipping-*` crates).
#[async_trait]
pub trait ShippingCarrier: Send + Sync {
    /// Stable carrier code stored in `carts` / `orders`.
    fn code(&self) -> &'static str;

    /// Human-readable carrier name.
    fn title(&self) -> &'static str;

    /// Whether this carrier supports out-of-home pick-up points / relays.
    fn supports_pickup_points(&self) -> bool {
        false
    }

    /// Whether a specific `method_code` of this carrier delivers to a pick-up point.
    ///
    /// Defaults to [`Self::supports_pickup_points`]; carriers offering both home and relay methods
    /// override this per method.
    fn method_supports_pickup_points(&self, _method_code: &str) -> bool {
        self.supports_pickup_points()
    }

    /// Scope-aware enablement check honoring live `config_values` overrides when wired.
    async fn is_enabled_for_scope(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<bool, GelyanError> {
        Ok(true)
    }

    /// Enabled shipping methods and their destination countries for the generated legal page.
    async fn delivery_methods(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<Vec<DeliveryMethodSummary>, GelyanError> {
        Ok(Vec::new())
    }

    /// Compute selectable shipping rate quotes for a cart/checkout destination and weight.
    async fn quote_rates(
        &self,
        _request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        Ok(Vec::new())
    }

    /// The quotes [`Self::quote_rates`] gave under recorded settings (P1.4i): same arithmetic, no
    /// call, no current setting. `None`, the default, means the carrier cannot tell: a price is
    /// then never proven payable through it. A carrier that falls back to startup values reads them
    /// from [`RecordedSettings::startup`], never from the running process, and answers `None` when
    /// none were recorded.
    fn quote_rates_in_record(
        &self,
        _settings: &RecordedSettings,
        _request: &ShippingRateRequest,
    ) -> Option<Vec<ShippingRateQuote>> {
        None
    }

    /// Startup values that [`Self::quote_rates_in_record`] falls back to when a setting is not
    /// saved, as `(settings module id, values)`, like [`PaymentProvider::recorded_defaults`]: no
    /// secret, credentials by presence only, recorded version by version (review P14I-038).
    /// `None`, the default, when the record never uses startup values.
    fn recorded_defaults(&self) -> Option<(&'static str, serde_json::Value)> {
        None
    }

    /// Names the delivery conditions of a country under recorded settings. Two countries with the
    /// same key must always get the same quotes. Defaults to one key per country.
    fn destination_key_in_record(
        &self,
        _settings: &RecordedSettings,
        _channel_id: Uuid,
        _store_id: Uuid,
        country_code: &str,
        _is_eu_vat_territory: bool,
    ) -> String {
        country_code.to_owned()
    }

    /// Search nearby pick-up points sorted by distance.
    ///
    /// Points that cannot accept `search.total_weight_grams` or are closed for the entire coming
    /// week are excluded by the carrier crate. Must be called strictly outside SQL transactions.
    async fn search_pickup_points(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _search: &PickupPointSearch,
    ) -> Result<Vec<PickupPoint>, GelyanError> {
        Err(GelyanError::Validation {
            code: "pickup_points_not_supported".to_owned(),
            message: format!("carrier '{}' does not support pick-up points", self.code()),
            fields: BTreeMap::new(),
        })
    }

    /// Fresh single-point lookup by carrier-opaque `id`, used at selection and before `PlaceOrder`.
    ///
    /// `total_weight_grams` is the current server-side parcel weight: the carrier must confirm the
    /// point can take it (carriers that do not publish a point's own capacity filter on it).
    /// `Ok(None)` means the point no longer exists, no longer accepts parcels, cannot take this
    /// weight, or the carrier answered for another country. Must be called strictly outside SQL
    /// transactions.
    async fn get_pickup_point(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _method_code: &str,
        _country_code: &str,
        _id: &str,
        _total_weight_grams: i64,
    ) -> Result<Option<PickupPoint>, GelyanError> {
        Err(GelyanError::Validation {
            code: "pickup_points_not_supported".to_owned(),
            message: format!("carrier '{}' does not support pick-up points", self.code()),
            fields: BTreeMap::new(),
        })
    }

    /// Resolve the cache weight-band bucket (upper bound in grams) for a cart weight so repeated
    /// searches within the same bucket share a cache entry without mixing incompatible point caps.
    async fn pickup_weight_band_key(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _method_code: &str,
        _country_code: &str,
        total_weight_grams: i64,
    ) -> Result<i64, GelyanError> {
        Ok(total_weight_grams)
    }

    /// ISO-2 destination countries in which `method_code` can currently deliver a parcel of
    /// `total_weight_grams` (method enabled, country enabled, a pricing band exists). Evaluated on
    /// every search before any cache read so configuration changes apply immediately.
    async fn pickup_eligible_countries(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
        _method_code: &str,
        _total_weight_grams: i64,
    ) -> Result<Vec<String>, GelyanError> {
        Ok(Vec::new())
    }

    /// Resolve, in one go, what [`Self::is_enabled_for_scope`], [`Self::pickup_eligible_countries`],
    /// [`Self::pickup_weight_band_key`] and [`Self::pickup_max_results`] answer, plus a version of
    /// the settings the results depend on. Carriers whose configuration is costly to read override
    /// it to read it once (P14C-022).
    async fn pickup_search_profile(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
        method_code: &str,
        country_code: &str,
        total_weight_grams: i64,
    ) -> Result<PickupSearchProfile, GelyanError> {
        let enabled = self.is_enabled_for_scope(channel_id, store_id).await?;
        if !enabled {
            return Ok(PickupSearchProfile {
                enabled,
                eligible_countries: Vec::new(),
                weight_band_grams: total_weight_grams,
                max_results: 1,
                config_version: None,
            });
        }
        Ok(PickupSearchProfile {
            enabled,
            eligible_countries: self
                .pickup_eligible_countries(channel_id, store_id, method_code, total_weight_grams)
                .await?,
            weight_band_grams: self
                .pickup_weight_band_key(
                    channel_id,
                    store_id,
                    method_code,
                    country_code,
                    total_weight_grams,
                )
                .await?,
            max_results: self.pickup_max_results(channel_id, store_id).await?,
            config_version: None,
        })
    }

    /// Admin configuration module id (`config_values.module_id`) whose settings section hosts this
    /// carrier's connection panel, when the carrier supports pick-up points.
    fn pickup_config_module_id(&self) -> Option<&'static str> {
        None
    }

    /// Configured maximum number of pick-up points to return for a search in this scope.
    async fn pickup_max_results(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<u8, GelyanError> {
        Ok(10)
    }

    /// Effective configuration readiness for the Admin settings page (performs no network call).
    async fn pickup_connection_status(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> PickupCarrierStatus {
        PickupCarrierStatus::Disabled
    }

    /// Whether the Admin may run [`Self::test_pickup_connection`] in this status.
    fn can_test_pickup_connection(&self, status: PickupCarrierStatus) -> bool {
        status == PickupCarrierStatus::Ready
    }

    /// Synthetic connectivity probe for the Admin "Tester la connexion" action (zero customer data).
    async fn test_pickup_connection(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<PickupConnectionOutcome, GelyanError> {
        Err(GelyanError::Validation {
            code: "pickup_points_not_supported".to_owned(),
            message: format!(
                "carrier '{}' does not support connection tests",
                self.code()
            ),
            fields: BTreeMap::new(),
        })
    }

    /// Whether this carrier can create shipping labels (`docs/specs/pickup-point-carriers.md §6`).
    fn supports_labels(&self) -> bool {
        false
    }

    /// Scope-aware label readiness: credentials, sender, contract product and format. Performs no
    /// network call and never exposes a credential value.
    async fn label_readiness(&self, _channel_id: Uuid, _store_id: Uuid) -> LabelReadiness {
        LabelReadiness::not_supported()
    }

    /// Resolve the label format and sender address for the scope. Called before building a
    /// [`LabelRequest`]; fails with [`LabelError::Misconfigured`] when a setting is missing.
    async fn label_settings(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<LabelSettings, LabelError> {
        Err(LabelError::Misconfigured {
            reason: LabelFailureReason::NotSupported,
        })
    }

    /// Create one carrier shipping label. Must be called strictly outside any SQL transaction.
    ///
    /// The implementation reads its own deployment credentials and scope contract settings, uses
    /// a fixed carrier origin (never a merchant-supplied one), bounds time and response size and
    /// returns a complete PDF plus the carrier parcel number. Carrier text never crosses this
    /// boundary: failures are typed in [`LabelError`].
    async fn create_label(&self, _request: &LabelRequest) -> Result<LabelResult, LabelError> {
        Err(LabelError::Rejected {
            reason: LabelFailureReason::NotSupported,
        })
    }

    /// Whether a published carrier cancellation service is available. When `false`, the Admin
    /// only offers the operator-confirmed portal path.
    fn supports_label_cancellation(&self) -> bool {
        false
    }

    /// Cancel a created label at the carrier. Must be called strictly outside any SQL transaction
    /// and follows the same bounded, sanitized rules as [`Self::create_label`].
    async fn cancel_label(&self, _request: &CancelLabelRequest) -> Result<(), LabelError> {
        Err(LabelError::Rejected {
            reason: LabelFailureReason::CancelNotSupported,
        })
    }

    /// Public carrier tracking link built from the crate's fixed URL template for a parcel number.
    /// `None` when the parcel number is not a safe carrier identifier or the carrier has no
    /// published tracking page.
    fn label_tracking_url(&self, _parcel_number: &str) -> Option<String> {
        None
    }

    /// Public carrier portal used by the Admin to check an uncertain label's carrier reference.
    fn label_portal_url(&self) -> Option<&'static str> {
        None
    }
}

/// One responsive encoding of a product image (`m21`): a lossy WebP or AVIF blob at a given
/// pixel width, served from `/media/...`. Listed largest-last per format so storefronts can build
/// `srcset` candidates directly; media uploaded before variants existed simply have none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaImageVariant {
    /// `"webp"` or `"avif"`.
    pub format: String,
    pub width: i32,
    pub height: i32,
    /// Public path (e.g. `/media/products/{product_id}/{media_id}-800w.avif`).
    pub url: String,
}

/// Search engine extension trait (`gelyan-search-meilisearch` in P0/P1, optional OpenSearch in P2).
#[async_trait]
pub trait SearchEngine: Send + Sync {
    /// Synchronize searchable, filterable, and sortable attributes for a store index.
    async fn configure_index(
        &self,
        _store_code: &str,
        _settings: &SearchIndexSettings,
    ) -> Result<(), GelyanError> {
        Ok(())
    }

    /// Index or update a batch of documents for a specific store code.
    async fn upsert_documents(
        &self,
        store_code: &str,
        documents: &[SearchDocument],
    ) -> Result<(), GelyanError>;

    /// Delete documents by product ID from a store index.
    async fn delete_documents(
        &self,
        store_code: &str,
        product_ids: &[Uuid],
    ) -> Result<(), GelyanError>;

    /// Remove all documents from a store index before a full reindex.
    async fn clear_index(&self, _store_code: &str) -> Result<(), GelyanError> {
        Ok(())
    }

    /// Execute a storefront search query.
    async fn search(&self, query: &SearchQuery) -> Result<SearchResults, GelyanError>;

    /// Whether the index of a store exists. A store index that disappeared (deleted by an
    /// operator, engine data lost) must be rebuilt: its recorded state no longer holds.
    async fn index_exists(&self, _store_code: &str) -> Result<bool, GelyanError> {
        Ok(true)
    }

    /// Product ids currently held by a store index (full reindex removes the ones that are no
    /// longer indexable without emptying the index first).
    async fn list_document_ids(&self, _store_code: &str) -> Result<Vec<Uuid>, GelyanError> {
        Ok(Vec::new())
    }

    /// Whether `list_document_ids` is backed by the engine. A full reindex uses it to remove
    /// stale ids and to prove that no scanned document disappeared; an engine that cannot list
    /// (a no-op test double, an older adapter) keeps working, without that verification.
    fn supports_document_listing(&self) -> bool {
        false
    }

    /// Lightweight readiness probe for the Admin dashboard service status card.
    async fn is_healthy(&self) -> bool {
        true
    }
}

/// No-op [`SearchEngine`] test double for unit and integration tests without a live Meilisearch daemon.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopSearchEngine;

#[async_trait]
impl SearchEngine for NoopSearchEngine {
    async fn configure_index(
        &self,
        _store_code: &str,
        _settings: &SearchIndexSettings,
    ) -> Result<(), GelyanError> {
        Ok(())
    }

    async fn upsert_documents(
        &self,
        _store_code: &str,
        _documents: &[SearchDocument],
    ) -> Result<(), GelyanError> {
        Ok(())
    }

    async fn delete_documents(
        &self,
        _store_code: &str,
        _product_ids: &[Uuid],
    ) -> Result<(), GelyanError> {
        Ok(())
    }

    async fn clear_index(&self, _store_code: &str) -> Result<(), GelyanError> {
        Ok(())
    }

    async fn search(&self, _query: &SearchQuery) -> Result<SearchResults, GelyanError> {
        Ok(SearchResults::default())
    }
}

/// Binary media storage trait (local disk in P0, S3/R2 in P2).
#[async_trait]
pub trait MediaStorage: Send + Sync {
    async fn put(
        &self,
        storage_key: &str,
        bytes: Vec<u8>,
        mime_type: &str,
    ) -> Result<(), GelyanError>;

    async fn get(&self, storage_key: &str) -> Result<Option<Vec<u8>>, GelyanError>;

    async fn delete(&self, storage_key: &str) -> Result<(), GelyanError>;

    /// Size of one stored object without reading its body, when the backend can provide it.
    /// Backends without metadata support fall back to reading the object.
    async fn metadata(&self, storage_key: &str) -> Result<Option<u64>, GelyanError> {
        Ok(self
            .get(storage_key)
            .await?
            .map(|bytes| u64::try_from(bytes.len()).unwrap_or(u64::MAX)))
    }

    /// Open one stored object for streaming. The default wraps the in-memory body; local and
    /// object stores can override it with a real reader.
    async fn open(
        &self,
        storage_key: &str,
    ) -> Result<Option<Box<dyn tokio::io::AsyncRead + Send + Unpin>>, GelyanError> {
        Ok(self.get(storage_key).await?.map(|bytes| {
            Box::new(std::io::Cursor::new(bytes)) as Box<dyn tokio::io::AsyncRead + Send + Unpin>
        }))
    }

    /// Remove abandoned temporary objects older than `older_than` under the private label prefix
    /// (`shipping-labels/`). Local storage overrides this with a bounded sweep; backends without
    /// local temp siblings keep the no-op. An implementation must never touch a write in progress
    /// (age threshold) and must bound its work.
    async fn cleanup_abandoned_label_temps(
        &self,
        older_than: std::time::Duration,
    ) -> Result<usize, GelyanError> {
        let _ = older_than;
        Ok(0)
    }
}

/// A validated MIME type for an [`EmailAttachment`] (`type/subtype`, no parameters).
///
/// Construction parses the value with the `mime` crate and refuses anything that is not a
/// syntactically valid `type/subtype`. Every transport adapter reuses this validated value
/// verbatim: an invalid type is refused at construction, never silently replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct EmailContentType(String);

impl EmailContentType {
    /// `application/pdf` (sealed Factur-X documents).
    #[must_use]
    pub fn pdf() -> Self {
        Self("application/pdf".to_owned())
    }

    /// `text/plain; charset=utf-8` documents are represented by `text/plain`.
    #[must_use]
    pub fn text_plain() -> Self {
        Self("text/plain".to_owned())
    }

    /// Parse and validate a MIME type (`type/subtype`, parameters refused).
    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        let invalid = || GelyanError::Validation {
            code: "invalid_attachment_content_type".to_owned(),
            message: "attachment content type must be a valid type/subtype MIME value".to_owned(),
            fields: BTreeMap::new(),
        };
        let parsed: mime::Mime = raw.trim().parse().map_err(|_| invalid())?;
        if parsed.params().next().is_some()
            || parsed.type_() == mime::STAR
            || parsed.subtype() == mime::STAR
            || parsed.subtype().as_str().is_empty()
        {
            return Err(invalid());
        }
        Ok(Self(parsed.essence_str().to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for EmailContentType {
    type Error = GelyanError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<EmailContentType> for String {
    fn from(value: EmailContentType) -> Self {
        value.0
    }
}

/// A typed MIME attachment carried by an [`EmailMessage`] (e.g. a sealed Factur-X PDF).
///
/// Built through [`EmailAttachment::new`], which validates the MIME type and, for
/// `application/pdf`, that the bytes really are a PDF (`%PDF-` signature).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailAttachment {
    filename: String,
    content_type: EmailContentType,
    /// Raw attachment bytes (binary-safe; transports encode them, e.g. base64 in MIME).
    bytes: Vec<u8>,
}

impl EmailAttachment {
    /// Validate and build an attachment.
    pub fn new(
        filename: impl Into<String>,
        content_type: EmailContentType,
        bytes: Vec<u8>,
    ) -> Result<Self, GelyanError> {
        let filename = filename.into();
        let invalid = |message: &str| GelyanError::Validation {
            code: "invalid_attachment".to_owned(),
            message: message.to_owned(),
            fields: BTreeMap::new(),
        };
        if filename.trim().is_empty()
            || filename.len() > 200
            || filename
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\' | '"'))
        {
            return Err(invalid("attachment filename is empty, too long or unsafe"));
        }
        if content_type.as_str() == "application/pdf" && !bytes.starts_with(b"%PDF-") {
            return Err(invalid("application/pdf attachment bytes are not a PDF"));
        }
        Ok(Self {
            filename,
            content_type,
            bytes,
        })
    }

    #[must_use]
    pub fn filename(&self) -> &str {
        &self.filename
    }

    #[must_use]
    pub fn content_type(&self) -> &EmailContentType {
        &self.content_type
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Transactional email message payload.
///
/// The sender (`from`), `reply_to`, locale and trusted storefront origin are resolved from
/// scoped configuration by the mail service; the transport receives its relay profile through
/// an [`EmailRoute`] resolved ONCE per attempt (never from the message, never twice).
///
/// `message_id` is the STABLE logical message identifier (reused verbatim as the SMTP
/// `Message-ID` header and as the provider idempotency key on redelivery). It does not
/// guarantee SMTP-side deduplication: a delivery with uncertain acceptance is never resent
/// automatically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailMessage {
    /// Scope of the shop the message belongs to.
    pub scope: Scope,
    /// Envelope + header sender, e.g. `"Boutique <no-reply@example.fr>"`.
    pub from: String,
    /// Optional `Reply-To` header.
    pub reply_to: Option<String>,
    pub to: String,
    pub subject: String,
    /// Complete plain-text body (never empty: text is the fallback of every message).
    pub text_body: String,
    /// Optional HTML body (already escaped at render time; no tracking pixel, no promo).
    pub html_body: Option<String>,
    /// Typed MIME attachments (sealed PDFs, frozen contract documents).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<EmailAttachment>,
    /// Stable logical message identifier (Message-ID / idempotency), unique per delivery intent.
    pub message_id: String,
}

/// Sanitized failure classification of a transport call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailFailureCategory {
    /// Non-acceptance is ESTABLISHED and temporary (connection refused before any data, an
    /// explicit 4yz reply): safe to retry with bounded backoff.
    Transient,
    /// Non-acceptance is ESTABLISHED and final (explicit 5yz reply, authentication refused,
    /// invalid configuration): never auto-retried.
    Permanent,
    /// The transport MAY already have accepted the message (timeout or I/O failure after the
    /// message content was written, worker crash after acceptance): « à vérifier », never
    /// auto-resent.
    Uncertain,
}

impl EmailFailureCategory {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transient => "transient",
            Self::Permanent => "permanent",
            Self::Uncertain => "uncertain",
        }
    }
}

/// Typed error returned by [`EmailTransport::send`] / [`EmailTransport::resolve_route`].
///
/// It carries a FIXED machine code chosen by the adapter (`smtp_connect_failed`,
/// `smtp_rejected`, …) and, when available, the numeric SMTP reply code. Free text from the
/// relay is never carried: it can echo recipients, credentials or message content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailTransportError {
    pub category: EmailFailureCategory,
    /// Fixed, non-personal machine code (`[a-z0-9_]+`).
    pub code: &'static str,
    /// Numeric reply code returned by an SMTP relay (e.g. `550`), when one was received.
    pub reply_code: Option<u16>,
    /// Delay requested by the provider before the next attempt.
    pub retry_after_seconds: Option<u32>,
}

impl EmailTransportError {
    #[must_use]
    pub const fn transient(code: &'static str) -> Self {
        Self {
            category: EmailFailureCategory::Transient,
            code,
            reply_code: None,
            retry_after_seconds: None,
        }
    }

    #[must_use]
    pub const fn permanent(code: &'static str) -> Self {
        Self {
            category: EmailFailureCategory::Permanent,
            code,
            reply_code: None,
            retry_after_seconds: None,
        }
    }

    #[must_use]
    pub const fn uncertain(code: &'static str) -> Self {
        Self {
            category: EmailFailureCategory::Uncertain,
            code,
            reply_code: None,
            retry_after_seconds: None,
        }
    }

    #[must_use]
    pub const fn with_reply_code(mut self, reply_code: u16) -> Self {
        self.reply_code = Some(reply_code);
        self
    }

    #[must_use]
    pub const fn with_retry_after(mut self, seconds: Option<u32>) -> Self {
        self.retry_after_seconds = seconds;
        self
    }
}

impl std::fmt::Display for EmailTransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.reply_code {
            Some(code) => write!(f, "{} ({}, {code})", self.category.as_str(), self.code),
            None => write!(f, "{} ({})", self.category.as_str(), self.code),
        }
    }
}

impl std::error::Error for EmailTransportError {}

/// What the provider says about a message it holds. An idempotent replay can return a message
/// whose outcome is already known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailReceiptOutcome {
    #[default]
    Accepted,
    /// Left the provider, without any answer from the recipient yet.
    Sent,
    /// Recorded but never sent: the address is on the provider's suppression list.
    Suppressed,
    Delivered,
    Bounced,
    Complained,
    Failed,
    Cancelled,
}

/// Receipt returned when the transport accepted the message for delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailSendReceipt {
    /// Provider-side message id when the transport exposes one (SMTP: none; KulaMail P1.3e: yes).
    pub provider_message_id: Option<String>,
    #[serde(default)]
    pub outcome: EmailReceiptOutcome,
    /// Provider time of the acceptance, when it reports one.
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub accepted_at: Option<time::OffsetDateTime>,
}

impl EmailSendReceipt {
    /// Receipt of a transport that only confirms the handoff.
    #[must_use]
    pub const fn accepted(provider_message_id: Option<String>) -> Self {
        Self {
            provider_message_id,
            outcome: EmailReceiptOutcome::Accepted,
            accepted_at: None,
        }
    }
}

/// The relay chosen for ONE delivery attempt, resolved from a single configuration snapshot.
///
/// `relay_id` is a NON-SECRET identity (transport code, profile scope, host, port, security)
/// persisted with the attempt BEFORE any I/O, so a delivery with uncertain acceptance can
/// never be silently re-routed through another relay. `private` carries the adapter's resolved
/// profile (credentials included) in memory only; it is never serialized nor printed.
#[derive(Clone)]
pub struct EmailRoute {
    relay_id: String,
    private: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl EmailRoute {
    #[must_use]
    pub fn new(relay_id: impl Into<String>) -> Self {
        Self {
            relay_id: relay_id.into(),
            private: None,
        }
    }

    #[must_use]
    pub fn with_private(
        relay_id: impl Into<String>,
        private: Arc<dyn std::any::Any + Send + Sync>,
    ) -> Self {
        Self {
            relay_id: relay_id.into(),
            private: Some(private),
        }
    }

    #[must_use]
    pub fn relay_id(&self) -> &str {
        &self.relay_id
    }

    /// The adapter-private resolved profile, if it is of type `T`.
    #[must_use]
    pub fn private<T: 'static>(&self) -> Option<&T> {
        self.private.as_deref().and_then(|p| p.downcast_ref::<T>())
    }
}

impl std::fmt::Debug for EmailRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmailRoute")
            .field("relay_id", &self.relay_id)
            .field("private", &self.private.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Transactional email transport trait.
///
/// Implementations: the encrypted `lettre` SMTP transport (`smtp`), the in-process capture
/// transport used by demos, local development and tests (`capture`), and — from P1.3e — an
/// HTTP provider adapter (KulaMail) that reuses the same message contract, route identity,
/// stable `message_id` and [`EmailTransportError`] classification.
///
/// **Contract**: `resolve_route` reads the relay profile ONCE (single snapshot); the caller
/// persists `route.relay_id()` before calling `send` with that same route. `send` performs
/// network I/O and MUST only be called after the business transaction has committed. An
/// [`EmailFailureCategory::Uncertain`] error means the message may already have been
/// accepted: the caller marks the delivery « à vérifier » and never resends automatically.
#[async_trait]
pub trait EmailTransport: Send + Sync {
    /// Stable transport code (`"smtp"`, `"capture"`, …) selected by scoped configuration.
    fn code(&self) -> &'static str;

    /// Resolve the relay for one attempt from a single configuration snapshot.
    async fn resolve_route(&self, scope: Scope) -> Result<EmailRoute, EmailTransportError> {
        let _ = scope;
        Ok(EmailRoute::new(self.code()))
    }

    /// Hand the message to the relay described by `route`.
    async fn send(
        &self,
        route: &EmailRoute,
        message: &EmailMessage,
    ) -> Result<EmailSendReceipt, EmailTransportError>;
}

/// What the capture transport keeps of each simulated message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureRetention {
    /// Full message (bodies + attachments) — tests and local inspection only.
    Full,
    /// Only the simulated result (message id, subject, attachment count, time) — demo servers:
    /// no recipient, body or PDF copy is ever kept in memory.
    ResultOnly,
}

/// A message captured in memory instead of being sent over the network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedEmail {
    /// Always `true`: a captured message is labelled simulated, never externally sent.
    pub simulated: bool,
    pub message_id: String,
    pub subject: String,
    pub attachment_count: usize,
    /// The full message, only with [`CaptureRetention::Full`].
    pub message: Option<EmailMessage>,
}

/// In-process capture transport for demos, local development and tests.
///
/// It opens NO network connection: in demo mode it is selected before any SMTP connection,
/// and neither real recipients nor SMTP credentials can override that choice. The buffer is
/// BOUNDED (oldest entries dropped first) and entries EXPIRE after `max_age`, so a long-running
/// demo never accumulates message copies.
#[derive(Debug)]
pub struct CaptureEmailTransport {
    retention: CaptureRetention,
    max_entries: usize,
    max_age: std::time::Duration,
    captured: std::sync::Mutex<std::collections::VecDeque<(std::time::Instant, CapturedEmail)>>,
}

impl Default for CaptureEmailTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl CaptureEmailTransport {
    /// Full capture (tests): at most 256 messages kept for one hour.
    #[must_use]
    pub fn new() -> Self {
        Self::with_retention(
            CaptureRetention::Full,
            256,
            std::time::Duration::from_secs(3_600),
        )
    }

    /// Demo/server capture: keeps only the simulated result of the last `max_entries`
    /// messages for at most `max_age`.
    #[must_use]
    pub fn result_only(max_entries: usize, max_age: std::time::Duration) -> Self {
        Self::with_retention(CaptureRetention::ResultOnly, max_entries, max_age)
    }

    #[must_use]
    pub fn with_retention(
        retention: CaptureRetention,
        max_entries: usize,
        max_age: std::time::Duration,
    ) -> Self {
        Self {
            retention,
            max_entries: max_entries.max(1),
            max_age,
            captured: std::sync::Mutex::new(std::collections::VecDeque::new()),
        }
    }

    fn prune(
        &self,
        guard: &mut std::collections::VecDeque<(std::time::Instant, CapturedEmail)>,
        now: std::time::Instant,
    ) {
        while let Some((at, _)) = guard.front() {
            if now.saturating_duration_since(*at) > self.max_age {
                guard.pop_front();
            } else {
                break;
            }
        }
        while guard.len() > self.max_entries {
            guard.pop_front();
        }
    }

    /// All (non-expired) captured messages in arrival order.
    pub fn captured(&self) -> Vec<CapturedEmail> {
        let Ok(mut guard) = self.captured.lock() else {
            return Vec::new();
        };
        self.prune(&mut guard, std::time::Instant::now());
        guard.iter().map(|(_, c)| c.clone()).collect()
    }

    /// Full messages captured with [`CaptureRetention::Full`].
    pub fn messages(&self) -> Vec<EmailMessage> {
        self.captured()
            .into_iter()
            .filter_map(|c| c.message)
            .collect()
    }

    /// Number of captured messages.
    pub fn len(&self) -> usize {
        self.captured().len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.captured.lock() {
            guard.clear();
        }
    }
}

#[async_trait]
impl EmailTransport for CaptureEmailTransport {
    fn code(&self) -> &'static str {
        "capture"
    }

    async fn send(
        &self,
        _route: &EmailRoute,
        message: &EmailMessage,
    ) -> Result<EmailSendReceipt, EmailTransportError> {
        if let Ok(mut guard) = self.captured.lock() {
            let now = std::time::Instant::now();
            guard.push_back((
                now,
                CapturedEmail {
                    simulated: true,
                    message_id: message.message_id.clone(),
                    subject: message.subject.clone(),
                    attachment_count: message.attachments.len(),
                    message: (self.retention == CaptureRetention::Full).then(|| message.clone()),
                },
            ));
            self.prune(&mut guard, now);
        }
        Ok(EmailSendReceipt::accepted(None))
    }
}

/// Kind of issued accounting document carried by a Factur-X submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountingDocumentKind {
    Invoice,
    CreditMemo,
}

/// Sealed Factur-X document and its extracted CII payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoicingSubmissionRequest {
    pub legal_entity_id: Uuid,
    pub document_kind: AccountingDocumentKind,
    pub document_id: Uuid,
    pub document_number: String,
    pub facturx_xml: Vec<u8>,
    pub facturx_pdf: Vec<u8>,
    pub pdf_sha256: String,
}

/// Provider reference and initial status, as returned by the accredited platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoicingSubmissionResult {
    pub external_id: String,
    pub status: String,
}

/// E-invoicing PA / PDP connector trait (DGFiP v3.2 / AFNOR XP Z12-013 target).
#[async_trait]
pub trait EInvoicingProvider: Send + Sync {
    fn code(&self) -> &'static str;

    async fn submit_document(
        &self,
        req: &EInvoicingSubmissionRequest,
    ) -> Result<EInvoicingSubmissionResult, GelyanError>;

    async fn fetch_status(
        &self,
        legal_entity_id: Uuid,
        external_id: &str,
    ) -> Result<String, GelyanError>;
}

/// Mutable hook context passed to [`CartHook::after_recalculate`].
///
/// Modules may inspect recalculated cart totals and attach namespaced payloads under
/// `extension_data[module_id]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartHookContext {
    pub cart_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub destination_country: String,
    pub item_count: usize,
    pub grand_total: Money,
    pub extension_data: serde_json::Value,
}

impl CartHookContext {
    /// Write a namespaced payload under `extension_data[module_id]`.
    pub fn set_module_data(&mut self, module_id: &str, payload: serde_json::Value) {
        if !self.extension_data.is_object() {
            self.extension_data = serde_json::json!({});
        }
        if let Some(obj) = self.extension_data.as_object_mut() {
            obj.insert(module_id.to_owned(), payload);
        }
    }
}

/// Lifecycle hook invoked during cart recalculation.
///
/// **Contract**: hooks run INSIDE the cart's SQL transaction (row lock + pooled connection held),
/// so they MUST be pure in-memory logic: no HTTP, SMTP, file, or database I/O. The core enforces a
/// 2-second timeout and rejects writes outside `extension_data[<hook id>]` (use
/// `ctx.set_module_data(self.id(), …)`). Defer any external work to an [`OrderEventSubscriber`].
#[async_trait]
pub trait CartHook: Send + Sync {
    fn id(&self) -> &'static str;

    /// Invoked after cart totals are recalculated; may validate rules or enrich `extension_data`.
    async fn after_recalculate(&self, _ctx: &mut CartHookContext) -> Result<(), GelyanError> {
        Ok(())
    }
}

/// Mutable hook context passed to [`CheckoutHook::before_place_order`].
///
/// Modules may enforce custom checkout pre-conditions or attach namespaced payloads under
/// `extension_data[module_id]` that are persisted atomically on `orders.extension_data`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutHookContext {
    pub cart_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub customer_email: String,
    pub payment_provider_code: String,
    pub grand_total: Money,
    pub extension_data: serde_json::Value,
}

impl CheckoutHookContext {
    /// Write a namespaced payload under `extension_data[module_id]`.
    pub fn set_module_data(&mut self, module_id: &str, payload: serde_json::Value) {
        if !self.extension_data.is_object() {
            self.extension_data = serde_json::json!({});
        }
        if let Some(obj) = self.extension_data.as_object_mut() {
            obj.insert(module_id.to_owned(), payload);
        }
    }
}

/// Lifecycle hook invoked during checkout validation before Phase 1 commits the order.
///
/// **Contract**: runs INSIDE `PlaceOrder` Phase 1 (cart row lock held, before stock reservation),
/// so it MUST NOT perform external I/O (AGENTS.md: never call external APIs inside a SQL
/// transaction). The core enforces a 2-second timeout and namespacing on
/// `extension_data[<hook id>]`. External calls belong in an [`OrderEventSubscriber`].
#[async_trait]
pub trait CheckoutHook: Send + Sync {
    fn id(&self) -> &'static str;

    /// Invoked prior to committing an order; returning `Err` aborts checkout cleanly.
    async fn before_place_order(&self, _ctx: &mut CheckoutHookContext) -> Result<(), GelyanError> {
        Ok(())
    }
}

/// Domain order event kinds emitted via the transactional `async_jobs` outbox.
///
/// Every `order.*` job type written by `gelyan-core` MUST map to a variant here, otherwise the
/// worker has no handler for it and dead-letters the job. Marked `#[non_exhaustive]` so new
/// lifecycle events can be added without breaking subscribers that `match` on the kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OrderEventKind {
    Placed,
    Paid,
    Canceled,
    Expired,
    /// An Admin placed the order `on_hold`.
    Held,
    /// An Admin released the order from `on_hold` (back to `pending` or `confirmed`).
    Unheld,
    /// An Admin applied an orthogonal axis transition (e.g. `confirmed` → `completed`).
    StatusChanged,
}

impl OrderEventKind {
    /// Every kind, in declaration order (used to keep `job_type` / `from_job_type` in sync).
    pub const ALL: [Self; 7] = [
        Self::Placed,
        Self::Paid,
        Self::Canceled,
        Self::Expired,
        Self::Held,
        Self::Unheld,
        Self::StatusChanged,
    ];

    /// Parse an outbox `async_jobs.job_type` string into an [`OrderEventKind`].
    #[must_use]
    pub fn from_job_type(job_type: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.job_type() == job_type)
    }

    /// Canonical `async_jobs.job_type` string for this event.
    #[must_use]
    pub const fn job_type(self) -> &'static str {
        match self {
            Self::Placed => "order.placed",
            Self::Paid => "order.paid",
            Self::Canceled => "order.canceled",
            Self::Expired => "order.expired",
            Self::Held => "order.held",
            Self::Unheld => "order.unheld",
            Self::StatusChanged => "order.status_changed",
        }
    }
}

/// Domain order event dispatched asynchronously to registered [`OrderEventSubscriber`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderEvent {
    pub kind: OrderEventKind,
    pub order_id: Uuid,
    pub order_number: String,
    pub payload: serde_json::Value,
}

/// Subscriber invoked asynchronously on domain order events from the `SKIP LOCKED` worker.
///
/// **Delivery is at-least-once**: if any subscriber fails (or the worker crashes mid-job), the
/// event is redelivered to EVERY subscriber on retry. Implementations MUST be idempotent, e.g. by
/// deduplicating on `(order_id, kind)` before sending an email or calling an external system.
/// `Held`, `Unheld` and `StatusChanged` may legitimately occur several times per order: dedupe
/// those on the payload state (`order_status`, `fulfillment_status`) rather than on the kind alone.
#[async_trait]
pub trait OrderEventSubscriber: Send + Sync {
    fn id(&self) -> &'static str;

    /// Handle an order lifecycle event; returning `Err` schedules exponential-backoff retry.
    async fn on_order_event(&self, _event: &OrderEvent) -> Result<(), GelyanError> {
        Ok(())
    }
}

/// Immutable, validated registry of all registered Gelyan modules, providers, schemas, and hooks.
///
/// Constructed via [`GelyanBuilder::build`], which guarantees every [`ConfigSectionSchema`]
/// passes [`ConfigSectionSchema::validate`] and rejects duplicate IDs at startup.
#[derive(Default)]
pub struct GelyanRegistry {
    modules: Vec<Arc<dyn GelyanModule>>,
    config_sections: Vec<ConfigSectionSchema>,
    config_sections_with_metadata: Vec<ConfigSectionSchemaWithMetadata>,
    payment_providers: BTreeMap<&'static str, Arc<dyn PaymentProvider>>,
    shipping_carriers: BTreeMap<&'static str, Arc<dyn ShippingCarrier>>,
    search_engine: Option<Arc<dyn SearchEngine>>,
    media_storage: Option<Arc<dyn MediaStorage>>,
    email_transports: BTreeMap<&'static str, Arc<dyn EmailTransport>>,
    cart_hooks: Vec<Arc<dyn CartHook>>,
    checkout_hooks: Vec<Arc<dyn CheckoutHook>>,
    order_event_subscribers: Vec<Arc<dyn OrderEventSubscriber>>,
}

impl std::fmt::Debug for GelyanRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let module_ids: Vec<&str> = self.modules.iter().map(|m| m.id()).collect();
        let payment_codes: Vec<&str> = self.payment_providers.keys().copied().collect();
        let carrier_codes: Vec<&str> = self.shipping_carriers.keys().copied().collect();
        let transport_codes: Vec<&str> = self.email_transports.keys().copied().collect();
        f.debug_struct("GelyanRegistry")
            .field("modules", &module_ids)
            .field("config_sections_count", &self.config_sections.len())
            .field("payment_providers", &payment_codes)
            .field("shipping_carriers", &carrier_codes)
            .field("email_transports", &transport_codes)
            .field("cart_hooks_count", &self.cart_hooks.len())
            .field("checkout_hooks_count", &self.checkout_hooks.len())
            .field(
                "order_event_subscribers_count",
                &self.order_event_subscribers.len(),
            )
            .finish()
    }
}

impl GelyanRegistry {
    /// All registered module descriptors in registration order.
    #[must_use]
    pub fn modules(&self) -> &[Arc<dyn GelyanModule>] {
        &self.modules
    }

    /// All validated declarative configuration sections across registered modules.
    #[must_use]
    pub fn config_sections(&self) -> &[ConfigSectionSchema] {
        &self.config_sections
    }

    /// Registered sections with optional metadata, including adapted legacy sections.
    #[must_use]
    pub fn config_sections_with_metadata(&self) -> &[ConfigSectionSchemaWithMetadata] {
        &self.config_sections_with_metadata
    }

    /// Look up a registered payment provider by its stable code (e.g. `"bank_transfer"`).
    #[must_use]
    pub fn payment_provider(&self, code: &str) -> Option<Arc<dyn PaymentProvider>> {
        self.payment_providers.get(code).cloned()
    }

    /// Iterate over all registered payment providers.
    pub fn payment_providers(&self) -> impl Iterator<Item = &Arc<dyn PaymentProvider>> {
        self.payment_providers.values()
    }

    /// Look up a registered shipping carrier by its stable code.
    #[must_use]
    pub fn shipping_carrier(&self, code: &str) -> Option<Arc<dyn ShippingCarrier>> {
        self.shipping_carriers.get(code).cloned()
    }

    /// Iterate over all registered shipping carriers in deterministic code order.
    pub fn shipping_carriers(&self) -> impl Iterator<Item = &Arc<dyn ShippingCarrier>> {
        self.shipping_carriers.values()
    }

    /// Return all registered shipping carriers as a cloned slice-friendly `Vec`.
    #[must_use]
    pub fn shipping_carriers_vec(&self) -> Vec<Arc<dyn ShippingCarrier>> {
        self.shipping_carriers.values().cloned().collect()
    }

    /// Active search engine (if registered).
    #[must_use]
    pub fn search_engine(&self) -> Option<Arc<dyn SearchEngine>> {
        self.search_engine.clone()
    }

    /// Active media storage backend (if registered).
    #[must_use]
    pub fn media_storage(&self) -> Option<Arc<dyn MediaStorage>> {
        self.media_storage.clone()
    }

    /// Look up a registered email transport by its stable code (e.g. `"smtp"`, `"capture"`).
    #[must_use]
    pub fn email_transport(&self, code: &str) -> Option<Arc<dyn EmailTransport>> {
        self.email_transports.get(code).cloned()
    }

    /// Iterate over all registered email transports in deterministic code order.
    pub fn email_transports(&self) -> impl Iterator<Item = &Arc<dyn EmailTransport>> {
        self.email_transports.values()
    }

    /// Registered cart recalculation hooks in deterministic execution order.
    #[must_use]
    pub fn cart_hooks(&self) -> &[Arc<dyn CartHook>] {
        &self.cart_hooks
    }

    /// Registered checkout validation hooks in deterministic execution order.
    #[must_use]
    pub fn checkout_hooks(&self) -> &[Arc<dyn CheckoutHook>] {
        &self.checkout_hooks
    }

    /// Registered asynchronous order event subscribers.
    #[must_use]
    pub fn order_event_subscribers(&self) -> &[Arc<dyn OrderEventSubscriber>] {
        &self.order_event_subscribers
    }
}

/// Zero-Axum startup builder assembling and validating Gelyan modules, hooks, and config schemas.
#[derive(Default)]
pub struct GelyanBuilder {
    modules: Vec<Arc<dyn GelyanModule>>,
    payment_providers: Vec<Arc<dyn PaymentProvider>>,
    shipping_carriers: Vec<Arc<dyn ShippingCarrier>>,
    search_engine: Option<Arc<dyn SearchEngine>>,
    media_storage: Option<Arc<dyn MediaStorage>>,
    email_transports: Vec<Arc<dyn EmailTransport>>,
    cart_hooks: Vec<Arc<dyn CartHook>>,
    checkout_hooks: Vec<Arc<dyn CheckoutHook>>,
    order_event_subscribers: Vec<Arc<dyn OrderEventSubscriber>>,
}

impl GelyanBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a [`GelyanModule`] descriptor (and its declarative [`ConfigSectionSchema`]s).
    #[must_use]
    pub fn register_module(mut self, module: Arc<dyn GelyanModule>) -> Self {
        self.modules.push(module);
        self
    }

    /// Register a [`PaymentProvider`] implementation.
    #[must_use]
    pub fn register_payment_provider(mut self, provider: Arc<dyn PaymentProvider>) -> Self {
        self.payment_providers.push(provider);
        self
    }

    /// Register a [`ShippingCarrier`] implementation.
    #[must_use]
    pub fn register_shipping_carrier(mut self, carrier: Arc<dyn ShippingCarrier>) -> Self {
        self.shipping_carriers.push(carrier);
        self
    }

    /// Register the active [`SearchEngine`] implementation.
    #[must_use]
    pub fn with_search_engine(mut self, engine: Arc<dyn SearchEngine>) -> Self {
        self.search_engine = Some(engine);
        self
    }

    /// Register the active [`MediaStorage`] implementation.
    #[must_use]
    pub fn with_media_storage(mut self, storage: Arc<dyn MediaStorage>) -> Self {
        self.media_storage = Some(storage);
        self
    }

    /// Register an available [`EmailTransport`] under its stable [`EmailTransport::code`]
    /// (e.g. `"smtp"`, `"capture"`; a P1.3e HTTP provider such as KulaMail registers here too).
    #[must_use]
    pub fn with_email_transport(mut self, transport: Arc<dyn EmailTransport>) -> Self {
        self.email_transports.push(transport);
        self
    }

    /// Register a [`CartHook`] invoked during cart recalculation.
    #[must_use]
    pub fn register_cart_hook(mut self, hook: Arc<dyn CartHook>) -> Self {
        self.cart_hooks.push(hook);
        self
    }

    /// Register a [`CheckoutHook`] invoked before `PlaceOrder` commits.
    #[must_use]
    pub fn register_checkout_hook(mut self, hook: Arc<dyn CheckoutHook>) -> Self {
        self.checkout_hooks.push(hook);
        self
    }

    /// Register an [`OrderEventSubscriber`] invoked asynchronously by the `SKIP LOCKED` worker.
    #[must_use]
    pub fn register_order_event_subscriber(
        mut self,
        subscriber: Arc<dyn OrderEventSubscriber>,
    ) -> Self {
        self.order_event_subscribers.push(subscriber);
        self
    }

    /// Validate all module descriptors, declarative [`ConfigSectionSchema`]s, and uniqueness
    /// invariants, returning an immutable [`GelyanRegistry`].
    pub fn build(self) -> Result<GelyanRegistry, GelyanError> {
        let mut seen_modules = BTreeSet::new();
        let mut seen_paths: BTreeSet<(String, String)> = BTreeSet::new();
        let mut config_sections = Vec::new();

        for module in &self.modules {
            let mod_id = module.id();
            if !seen_modules.insert(mod_id) {
                return Err(GelyanError::Validation {
                    code: "duplicate_module_id".to_owned(),
                    message: format!("duplicate GelyanModule id '{mod_id}'"),
                    fields: BTreeMap::new(),
                });
            }

            for section in module.config_sections_with_metadata() {
                if section.module_id != mod_id {
                    let mut fields = BTreeMap::new();
                    fields.insert(
                        "module_id".to_owned(),
                        vec![format!(
                            "section module_id '{}' must match GelyanModule::id() '{mod_id}'",
                            section.module_id
                        )],
                    );
                    return Err(GelyanError::Validation {
                        code: "invalid_config_schema".to_owned(),
                        message: format!(
                            "config section '{}' declares mismatched module_id '{}'",
                            section.section_id, section.module_id
                        ),
                        fields,
                    });
                }

                section.validate()?;

                for field in &section.fields {
                    if !seen_paths.insert((section.module_id.clone(), field.path.clone())) {
                        let mut fields = BTreeMap::new();
                        fields.insert(
                            field.path.clone(),
                            vec!["duplicate config path within module".to_owned()],
                        );
                        return Err(GelyanError::Validation {
                            code: "invalid_config_schema".to_owned(),
                            message: format!(
                                "duplicate config field '{}.{}'",
                                section.module_id, field.path
                            ),
                            fields,
                        });
                    }
                }

                config_sections.push(section);
            }
        }

        let mut payment_providers = BTreeMap::new();
        for provider in self.payment_providers {
            let code = provider.code();
            if payment_providers.insert(code, provider).is_some() {
                return Err(GelyanError::Validation {
                    code: "duplicate_payment_provider".to_owned(),
                    message: format!("duplicate PaymentProvider code '{code}'"),
                    fields: BTreeMap::new(),
                });
            }
        }

        let mut shipping_carriers = BTreeMap::new();
        for carrier in self.shipping_carriers {
            let code = carrier.code();
            if shipping_carriers.insert(code, carrier).is_some() {
                return Err(GelyanError::Validation {
                    code: "duplicate_shipping_carrier".to_owned(),
                    message: format!("duplicate ShippingCarrier code '{code}'"),
                    fields: BTreeMap::new(),
                });
            }
        }

        let mut seen_cart_hooks = BTreeSet::new();
        for hook in &self.cart_hooks {
            if !seen_cart_hooks.insert(hook.id()) {
                return Err(GelyanError::Validation {
                    code: "duplicate_cart_hook".to_owned(),
                    message: format!("duplicate CartHook id '{}'", hook.id()),
                    fields: BTreeMap::new(),
                });
            }
        }

        let mut seen_checkout_hooks = BTreeSet::new();
        for hook in &self.checkout_hooks {
            if !seen_checkout_hooks.insert(hook.id()) {
                return Err(GelyanError::Validation {
                    code: "duplicate_checkout_hook".to_owned(),
                    message: format!("duplicate CheckoutHook id '{}'", hook.id()),
                    fields: BTreeMap::new(),
                });
            }
        }

        let mut email_transports = BTreeMap::new();
        for transport in self.email_transports {
            let code = transport.code();
            if email_transports.insert(code, transport).is_some() {
                return Err(GelyanError::Validation {
                    code: "duplicate_email_transport".to_owned(),
                    message: format!("duplicate EmailTransport code '{code}'"),
                    fields: BTreeMap::new(),
                });
            }
        }

        let mut seen_subscribers = BTreeSet::new();
        for subscriber in &self.order_event_subscribers {
            if !seen_subscribers.insert(subscriber.id()) {
                return Err(GelyanError::Validation {
                    code: "duplicate_order_event_subscriber".to_owned(),
                    message: format!("duplicate OrderEventSubscriber id '{}'", subscriber.id()),
                    fields: BTreeMap::new(),
                });
            }
        }

        Ok(GelyanRegistry {
            modules: self.modules,
            config_sections: config_sections.iter().cloned().map(Into::into).collect(),
            config_sections_with_metadata: config_sections,
            payment_providers,
            shipping_carriers,
            search_engine: self.search_engine,
            media_storage: self.media_storage,
            email_transports,
            cart_hooks: self.cart_hooks,
            checkout_hooks: self.checkout_hooks,
            order_event_subscribers: self.order_event_subscribers,
        })
    }
}

/// Helper converting [`Money`] into `(price_minor, price_display)` for search indexing
/// using the store's locale (`docs/specs/vat-and-rounding.md §1.3`).
#[must_use]
pub fn money_to_search_price_for_locale(
    money: Money,
    minor_units: u32,
    locale: &str,
) -> Option<(i64, String)> {
    let minor = money.to_minor_units(minor_units)?;
    let display = money.display_for_locale_with_minor_units(locale, minor_units);
    Some((minor, display))
}

/// Helper converting [`Money`] into `(price_minor, price_display)` for search indexing
/// using the default display locale (`fr-FR`).
#[must_use]
pub fn money_to_search_price(money: Money, minor_units: u32) -> Option<(i64, String)> {
    money_to_search_price_for_locale(money, minor_units, gelyan_types::DEFAULT_DISPLAY_LOCALE)
}

#[cfg(test)]
mod tests {
    use gelyan_types::{ConfigFieldSchema, ConfigFieldType, ScopeLevel};

    use super::*;

    fn sample_message(subject: &str) -> EmailMessage {
        EmailMessage {
            scope: gelyan_types::Scope::Global,
            from: "Kopang <no-reply@kopang.test>".to_owned(),
            reply_to: None,
            to: "client@example.invalid".to_owned(),
            subject: subject.to_owned(),
            text_body: "Bonjour".to_owned(),
            html_body: None,
            attachments: vec![
                EmailAttachment::new("facture.pdf", EmailContentType::pdf(), b"%PDF-1.7".to_vec())
                    .expect("pdf"),
            ],
            message_id: format!("<{subject}@kopang.test>"),
        }
    }

    #[tokio::test]
    async fn server_capture_keeps_only_bounded_results() {
        let capture = CaptureEmailTransport::result_only(2, std::time::Duration::from_secs(3600));
        let route = EmailRoute::new("capture");
        for subject in ["a", "b", "c"] {
            capture
                .send(&route, &sample_message(subject))
                .await
                .expect("capture");
        }
        let kept = capture.captured();
        assert_eq!(kept.len(), 2, "capacity bound");
        assert_eq!(kept[0].message_id, "<b@kopang.test>");
        assert!(
            kept.iter().all(|c| c.simulated && c.message.is_none()),
            "no body, address or PDF kept"
        );
        assert!(capture.messages().is_empty());
        assert_eq!(kept[1].attachment_count, 1);

        let expiring = CaptureEmailTransport::result_only(10, std::time::Duration::ZERO);
        expiring
            .send(&route, &sample_message("d"))
            .await
            .expect("capture");
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(expiring.is_empty(), "age bound");

        let full = CaptureEmailTransport::new();
        full.send(&route, &sample_message("e"))
            .await
            .expect("capture");
        assert_eq!(full.messages()[0].to, "client@example.invalid");
    }

    #[test]
    fn attachments_are_validated_never_replaced() {
        assert!(EmailContentType::parse("application/pdf").is_ok());
        assert_eq!(
            EmailContentType::parse(" Text/Plain ")
                .expect("text")
                .as_str(),
            "text/plain"
        );
        for bad in [
            "pdf",
            "application/pdf; name=x.pdf",
            "*/*",
            "image/*",
            "",
            "application/",
        ] {
            assert!(EmailContentType::parse(bad).is_err(), "{bad}");
        }
        assert!(
            serde_json::from_value::<EmailContentType>(serde_json::json!("not a type")).is_err()
        );
        assert!(
            EmailAttachment::new("f.pdf", EmailContentType::pdf(), b"<html>".to_vec()).is_err(),
            "PDF type requires PDF bytes"
        );
        for name in ["", "../f.pdf", "a\\b.pdf", "a\"b.pdf", "a\nb.pdf"] {
            assert!(
                EmailAttachment::new(name, EmailContentType::text_plain(), b"x".to_vec()).is_err(),
                "{name:?}"
            );
        }
        let ok = EmailAttachment::new("cgv.txt", EmailContentType::text_plain(), b"x".to_vec())
            .expect("ok");
        assert_eq!(
            (ok.filename(), ok.content_type().as_str(), ok.bytes()),
            ("cgv.txt", "text/plain", &b"x"[..])
        );
        let err = EmailTransportError::permanent("smtp_rejected").with_reply_code(550);
        assert_eq!(
            (err.category, err.code, err.reply_code),
            (EmailFailureCategory::Permanent, "smtp_rejected", Some(550))
        );
    }

    #[test]
    fn email_route_debug_never_prints_private_data() {
        let route = EmailRoute::with_private(
            "smtp:global:relay:587:starttls",
            std::sync::Arc::new(String::from("s3cr3t")),
        );
        assert!(!format!("{route:?}").contains("s3cr3t"));
        assert_eq!(
            route.private::<String>().map(String::as_str),
            Some("s3cr3t")
        );
        assert!(route.private::<u32>().is_none());
    }

    #[test]
    fn order_event_kinds_round_trip_through_job_types() {
        for kind in OrderEventKind::ALL {
            assert_eq!(OrderEventKind::from_job_type(kind.job_type()), Some(kind));
        }
        assert_eq!(
            OrderEventKind::from_job_type("order.held"),
            Some(OrderEventKind::Held)
        );
        assert_eq!(OrderEventKind::from_job_type("order.unknown"), None);
    }

    struct BadSecretModule;
    impl GelyanModule for BadSecretModule {
        fn id(&self) -> &'static str {
            "bad_secret"
        }
        fn name(&self) -> &'static str {
            "Bad Secret"
        }
        fn version(&self) -> &'static str {
            "0.1.0"
        }
        fn config_sections(&self) -> Vec<ConfigSectionSchema> {
            vec![ConfigSectionSchema {
                module_id: "bad_secret".to_owned(),
                section_id: "main".to_owned(),
                label: "Main".to_owned(),
                description: None,
                scope_level: ScopeLevel::Global,

                fields: vec![ConfigFieldSchema {
                    path: "secret_token".to_owned(),
                    label: "Secret Token".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Secret,
                    required: true,
                    default_value: Some(serde_json::json!("leaked")),
                    options: Vec::new(),
                    min: None,
                    max: None,
                }],
            }]
        }
    }

    struct GoodModule;
    impl GelyanModule for GoodModule {
        fn id(&self) -> &'static str {
            "good_mod"
        }
        fn name(&self) -> &'static str {
            "Good Module"
        }
        fn version(&self) -> &'static str {
            "0.1.0"
        }
        fn config_sections(&self) -> Vec<ConfigSectionSchema> {
            vec![ConfigSectionSchema {
                module_id: "good_mod".to_owned(),
                section_id: "general".to_owned(),
                label: "General".to_owned(),
                description: None,
                scope_level: ScopeLevel::Store,

                fields: vec![ConfigFieldSchema {
                    path: "enabled".to_owned(),
                    label: "Enabled".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Boolean,
                    required: false,
                    default_value: Some(serde_json::json!(true)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                }],
            }]
        }
    }

    #[test]
    fn builder_rejects_invalid_config_schema_and_duplicate_modules() {
        let err = GelyanBuilder::new()
            .register_module(Arc::new(BadSecretModule))
            .build()
            .unwrap_err();
        assert!(matches!(err, GelyanError::Validation { .. }));

        let dup = GelyanBuilder::new()
            .register_module(Arc::new(GoodModule))
            .register_module(Arc::new(GoodModule))
            .build()
            .unwrap_err();
        assert!(matches!(dup, GelyanError::Validation { .. }));

        let registry = GelyanBuilder::new()
            .register_module(Arc::new(GoodModule))
            .build()
            .expect("valid module must build cleanly");
        assert_eq!(registry.modules().len(), 1);
        assert_eq!(registry.config_sections().len(), 1);
    }
}
