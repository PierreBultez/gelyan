#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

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

/// Out-of-home pick-up point / relay location descriptor (French/EU relay delivery, P1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickupPoint {
    pub id: String,
    pub carrier_code: String,
    pub name: String,
    pub street_line1: String,
    pub city: String,
    pub postcode: String,
    pub country_code: String,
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

    /// Scope-aware enablement check honoring live `config_values` overrides when wired.
    async fn is_enabled_for_scope(
        &self,
        _channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<bool, GelyanError> {
        Ok(true)
    }

    /// Compute selectable shipping rate quotes for a cart/checkout destination and weight.
    async fn quote_rates(
        &self,
        _request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        Ok(Vec::new())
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

fn default_search_product_type() -> String {
    "simple".to_owned()
}

/// Indexed catalog document for store-scoped search engines (e.g. Meilisearch CE).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchDocument {
    pub product_id: Uuid,
    pub sku: String,
    #[serde(default = "default_search_product_type")]
    pub product_type: String,
    pub name: String,
    pub slug: String,
    /// Canonical storefront path (e.g. `hoodie-essentiel-kopang-noir`).
    #[serde(default)]
    pub path: String,
    /// Short localized product teaser.
    #[serde(default)]
    pub short_description: Option<String>,
    /// Integer minor units for deterministic range filtering and sorting.
    pub price_minor: i64,
    /// Pre-formatted commercial price string produced by `Money::display()`.
    pub price_display: String,
    /// `true` for configurable parents whose active priced variants span multiple effective prices.
    #[serde(default)]
    pub has_price_range: bool,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Stock availability flag (never exposes exact warehouse quantity).
    #[serde(default)]
    pub in_stock: bool,
    /// Deduplicated sorted list of active variant SKUs for configurable parents.
    #[serde(default)]
    pub variant_skus: Vec<String>,
    /// Assigned category UUIDs for filtering.
    #[serde(default)]
    pub category_ids: Vec<Uuid>,
    /// Localized category names for full-text search.
    #[serde(default)]
    pub category_names: Vec<String>,
    /// Optional primary image public path (e.g. `/media/products/.../main.webp`).
    #[serde(default)]
    pub image_url: Option<String>,
    /// Responsive WebP/AVIF candidates of the primary image (`m21`); empty for documents indexed
    /// before variants existed or for media without variants.
    #[serde(default)]
    pub image_variants: Vec<MediaImageVariant>,
    /// Optional compact card swatch strip for configurable parents (`StorefrontProductCardSwatches`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_swatches: Option<serde_json::Value>,
    /// Flattened filterable & searchable attributes.
    pub attributes: serde_json::Value,
}

/// Index-level settings synchronized from `attribute_definitions` (`is_searchable`, `is_filterable`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchIndexSettings {
    pub searchable_attributes: Vec<String>,
    pub filterable_attributes: Vec<String>,
    pub sortable_attributes: Vec<String>,
}

/// Storefront search request parameters.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchQuery {
    pub store_code: String,
    pub query: String,
    pub limit: usize,
    pub offset: usize,
}

/// Storefront search response payload.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchResults {
    pub hits: Vec<SearchDocument>,
    pub estimated_total_hits: usize,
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
}

/// A typed MIME attachment carried by an [`EmailMessage`] (e.g. a sealed Factur-X PDF).
///
/// `content_type` is a full MIME type (`application/pdf`, …); `bytes` are sent verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailAttachment {
    pub filename: String,
    pub content_type: String,
    /// Raw attachment bytes (binary-safe; transports encode them, e.g. base64 in MIME).
    pub bytes: Vec<u8>,
}

/// Transactional email message payload.
///
/// The sender (`from`), `reply_to`, locale and trusted storefront origin are resolved from
/// scoped configuration by the mail service; `scope` lets the transport resolve its own
/// scoped credentials (SMTP user/password, or a future HTTP provider such as KulaMail in
/// P1.3e) without ever receiving a secret in the message.
///
/// `message_id` is the STABLE logical message identifier (reused verbatim as the SMTP
/// `Message-ID` header and as the provider idempotency key on redelivery), so a transport
/// that may already have accepted a previous attempt can deduplicate instead of duplicating.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailMessage {
    /// Scope of the shop the message belongs to (drives per-scope transport credentials).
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
    /// Typed MIME attachments (sealed PDFs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<EmailAttachment>,
    /// Stable logical message identifier (Message-ID / idempotency), unique per delivery intent.
    pub message_id: String,
}

/// Sanitized failure classification of a transport call.
///
/// The raw error text is NEVER persisted: it can embed the recipient address or credentials.
/// Only this category (plus a scrubbed short detail) reaches the outbox row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailFailureCategory {
    /// Temporary failure (connection, 4xx): safe to retry with bounded backoff.
    Transient,
    /// Permanent failure (5xx rejection, auth error, invalid recipient): never auto-retried.
    Permanent,
    /// The transport MAY already have accepted the message (timeout after dispatch, worker
    /// crash after acceptance): the row goes « à vérifier » and is never auto-resent.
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

/// Typed error returned by [`EmailTransport::send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailTransportError {
    pub category: EmailFailureCategory,
    /// Short detail with recipient addresses and credentials scrubbed before persistence.
    pub detail: String,
}

impl EmailTransportError {
    #[must_use]
    pub fn transient(detail: impl Into<String>) -> Self {
        Self {
            category: EmailFailureCategory::Transient,
            detail: detail.into(),
        }
    }

    #[must_use]
    pub fn permanent(detail: impl Into<String>) -> Self {
        Self {
            category: EmailFailureCategory::Permanent,
            detail: detail.into(),
        }
    }

    #[must_use]
    pub fn uncertain(detail: impl Into<String>) -> Self {
        Self {
            category: EmailFailureCategory::Uncertain,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for EmailTransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.category.as_str(), self.detail)
    }
}

impl std::error::Error for EmailTransportError {}

/// Receipt returned when the transport accepted the message for delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailSendReceipt {
    /// Provider-side message id when the transport exposes one (SMTP: none; KulaMail P1.3e: yes).
    pub provider_message_id: Option<String>,
}

/// Transactional email transport trait.
///
/// Implementations: the encrypted `lettre` SMTP transport (`smtp`), the in-process capture
/// transport used by demos, local development and tests (`capture`), and — from P1.3e — an
/// HTTP provider adapter (KulaMail) that reuses the same message contract, the stable
/// `message_id` and the same [`EmailTransportError`] classification, without any refactor.
///
/// **Contract**: `send` performs network I/O and MUST only be called after the business
/// transaction has committed. A returned [`EmailFailureCategory::Uncertain`] error means the
/// message may already have been accepted: the caller must mark the delivery « à vérifier »
/// and must never automatically resend.
#[async_trait]
pub trait EmailTransport: Send + Sync {
    /// Stable transport code (`"smtp"`, `"capture"`, …) selected by scoped configuration.
    fn code(&self) -> &'static str;

    async fn send(&self, message: &EmailMessage) -> Result<EmailSendReceipt, EmailTransportError>;
}

/// A message captured in memory instead of being sent over the network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedEmail {
    /// Always `true`: a captured message is labelled simulated, never externally sent.
    pub simulated: bool,
    pub message: EmailMessage,
}

/// In-process capture transport for demos, local development and tests.
///
/// It opens NO network connection: in demo mode it is selected before any SMTP connection,
/// and neither real recipients nor SMTP credentials can override that choice. Captured
/// messages are inspectable via [`CaptureEmailTransport::captured`].
#[derive(Debug, Default)]
pub struct CaptureEmailTransport {
    captured: std::sync::Mutex<Vec<CapturedEmail>>,
}

impl CaptureEmailTransport {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// All captured messages in arrival order.
    pub fn captured(&self) -> Vec<CapturedEmail> {
        self.captured
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Number of captured messages.
    pub fn len(&self) -> usize {
        self.captured.lock().map(|g| g.len()).unwrap_or(0)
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

    async fn send(&self, message: &EmailMessage) -> Result<EmailSendReceipt, EmailTransportError> {
        if let Ok(mut guard) = self.captured.lock() {
            guard.push(CapturedEmail {
                simulated: true,
                message: message.clone(),
            });
        }
        Ok(EmailSendReceipt {
            provider_message_id: None,
        })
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
