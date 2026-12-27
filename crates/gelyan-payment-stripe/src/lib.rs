#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

//! Built-in **Stripe Checkout Sessions** payment provider, HMAC-verified webhook
//! [`ApiModuleExtension`] (`POST /api/webhooks/v1/stripe`), and asynchronous refund /
//! session-expiration worker handlers (`docs/specs/checkout-and-payment-state-machine.md §6`).
//!
//! ## French Fiscal Posture (`BOI-TVA-DECLA-30-10-30-20260325`)
//!
//! **Stripe Technology Europe, Limited** is regulated as an **Electronic Money Institution (EMI /
//! *Établissement de Monnaie Électronique*)**, NOT a licensed credit institution (*établissement
//! de crédit*). Payments collected through Stripe do **NOT** automatically qualify for the BOFiP
//! § 35 e-commerce cash-register software exemption. Gelyan NEVER claims cash-register exemption
//! when Stripe is enabled.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use gelyan_api::{ApiError, ApiModuleExtension, AppState};
use gelyan_core::{
    AsyncJobHandler, ClaimedAsyncJob, StripeWebhookEvent, StripeWebhookEventKind,
    is_payment_refund_pending, mark_payment_refund_failed, mark_payment_refund_succeeded,
    process_stripe_webhook_event, record_payment_refund_provider_id,
};
use gelyan_ext::{
    ConfigResolver, ExpireSessionOutcome, GelyanModule, PaymentExpiryPolicy,
    PaymentInitiationContext, PaymentInitiationResult, PaymentProvider, PaymentRefundContext,
    PaymentRefundResult,
};
use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, GelyanError, ProblemDetails, Scope, ScopeLevel,
};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::Client;
use serde::Deserialize;
use serde_json::json;
use sha2::Sha256;
use sqlx::PgPool;
use subtle::ConstantTimeEq;
use time::OffsetDateTime;
use uuid::Uuid;

pub const MODULE_ID: &str = "gelyan-payment-stripe";
pub const PROVIDER_CODE: &str = "stripe";
pub const DEFAULT_STRIPE_API_BASE_URL: &str = "https://api.stripe.com";
pub const STRIPE_HTTP_TIMEOUT_SECS: u64 = 30;
pub const STRIPE_WEBHOOK_TOLERANCE_SECS: i64 = 300;
pub const DEFAULT_SESSION_EXPIRY_MINUTES: i64 = 35;
pub const DEFAULT_ORDER_EXPIRY_BUFFER_MINUTES: i64 = 5;
pub const DEFAULT_MAX_RESERVATION_MINUTES: i64 = 120;

const BOFIP_EMI_NOTICE: &str = "Important (France — BOI-TVA-DECLA-30-10-30-20260325): Stripe Technology Europe, Limited is an Electronic Money Institution (EMI), not a licensed credit institution (établissement de crédit). Stripe payments do NOT automatically qualify for the BOFiP § 35 cash-register software exemption. French B2C VAT-liable merchants must consult their chartered accountant or use a certified cash-register/ERP integration.";

type HmacSha256 = Hmac<Sha256>;

/// Validated runtime configuration for the built-in Stripe Checkout Sessions module (`§6.1`).
///
/// Implements manual [`std::fmt::Debug`] so `secret_key` and `webhook_secret` are never printed
/// in logs or panic diagnostics (`m1`).
#[derive(Clone, PartialEq, Eq)]
pub struct StripeConfig {
    pub enabled: bool,
    pub title: String,
    pub publishable_key: String,
    pub secret_key: String,
    pub webhook_secret: String,
    pub api_base_url: String,
    pub session_expiry_minutes: i64,
    pub order_expiry_buffer_minutes: i64,
    pub max_reservation_minutes: i64,
    pub demo_mode: bool,
}

impl std::fmt::Debug for StripeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StripeConfig")
            .field("enabled", &self.enabled)
            .field("title", &self.title)
            .field("publishable_key", &self.publishable_key)
            .field(
                "secret_key",
                &if self.secret_key.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field(
                "webhook_secret",
                &if self.webhook_secret.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("api_base_url", &self.api_base_url)
            .field("session_expiry_minutes", &self.session_expiry_minutes)
            .field(
                "order_expiry_buffer_minutes",
                &self.order_expiry_buffer_minutes,
            )
            .field("max_reservation_minutes", &self.max_reservation_minutes)
            .field("demo_mode", &self.demo_mode)
            .finish()
    }
}

impl StripeConfig {
    /// Disabled default configuration (safe out of the box when Stripe env vars are unset).
    #[must_use]
    pub fn disabled(demo_mode: bool) -> Self {
        Self {
            enabled: false,
            title: "Carte bancaire (Stripe)".to_owned(),
            publishable_key: String::new(),
            secret_key: String::new(),
            webhook_secret: String::new(),
            api_base_url: DEFAULT_STRIPE_API_BASE_URL.to_owned(),
            session_expiry_minutes: DEFAULT_SESSION_EXPIRY_MINUTES,
            order_expiry_buffer_minutes: DEFAULT_ORDER_EXPIRY_BUFFER_MINUTES,
            max_reservation_minutes: DEFAULT_MAX_RESERVATION_MINUTES,
            demo_mode,
        }
    }

    /// Validate configuration invariants, including the mandatory Demo Mode live-key guard (`§6.1`).
    pub fn validate(&self) -> Result<(), GelyanError> {
        let mut fields = BTreeMap::new();

        if self.demo_mode && has_live_stripe_key(&self.secret_key, &self.publishable_key) {
            let msg = "Stripe live keys (sk_live_/pk_live_/rk_live_) are strictly forbidden when GELYAN_DEMO_MODE=true";
            if has_live_stripe_key(&self.secret_key, "") {
                fields.insert("secret_key".to_owned(), vec![msg.to_owned()]);
            }
            if has_live_stripe_key("", &self.publishable_key) {
                fields.insert("publishable_key".to_owned(), vec![msg.to_owned()]);
            }
            return Err(GelyanError::Validation {
                code: "stripe_live_key_in_demo_mode".to_owned(),
                message: "refusing to activate Stripe with live keys while GELYAN_DEMO_MODE=true"
                    .to_owned(),
                fields,
            });
        }

        if !(31..=420).contains(&self.session_expiry_minutes) {
            fields.insert(
                "session_expiry_minutes".to_owned(),
                vec![
                    "must be between 31 and 420 minutes (so session + buffer <= 480 min)"
                        .to_owned(),
                ],
            );
        }
        if !(3..=60).contains(&self.order_expiry_buffer_minutes) {
            fields.insert(
                "order_expiry_buffer_minutes".to_owned(),
                vec!["must be between 3 and 60 minutes".to_owned()],
            );
        }
        let min_reservation = self.session_expiry_minutes + self.order_expiry_buffer_minutes;
        if self.max_reservation_minutes < min_reservation || self.max_reservation_minutes > 480 {
            fields.insert(
                "max_reservation_minutes".to_owned(),
                vec![format!("must be between {min_reservation} and 480 minutes")],
            );
        }

        if self.enabled {
            if self.title.trim().is_empty() {
                fields.insert("title".to_owned(), vec!["must not be empty".to_owned()]);
            }
            if self.secret_key.trim().is_empty() {
                fields.insert(
                    "secret_key".to_owned(),
                    vec!["must not be empty when Stripe is enabled".to_owned()],
                );
            }
            if self.webhook_secret.trim().is_empty() {
                fields.insert(
                    "webhook_secret".to_owned(),
                    vec!["must not be empty when Stripe is enabled".to_owned()],
                );
            }
            if self.api_base_url.trim().is_empty() {
                fields.insert(
                    "api_base_url".to_owned(),
                    vec!["must not be empty".to_owned()],
                );
            }
        }

        if !fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "invalid_stripe_config".to_owned(),
                message: "Stripe payment configuration is invalid".to_owned(),
                fields,
            });
        }

        Ok(())
    }

    #[must_use]
    pub fn order_expiration_seconds(&self) -> i64 {
        (self.session_expiry_minutes + self.order_expiry_buffer_minutes) * 60
    }
}

/// Returns `true` if either key uses a Stripe live-mode prefix (`sk_live_`, `pk_live_`, `rk_live_`).
#[must_use]
pub fn has_live_stripe_key(secret_key: &str, publishable_key: &str) -> bool {
    let sk = secret_key.trim();
    let pk = publishable_key.trim();
    sk.starts_with("sk_live_") || sk.starts_with("rk_live_") || pk.starts_with("pk_live_")
}

/// Built-in Stripe Checkout Sessions [`PaymentProvider`] with thin typed `reqwest` client.
#[derive(Clone)]
pub struct StripePaymentProvider {
    config: StripeConfig,
    http: Client,
    config_resolver: Option<Arc<dyn ConfigResolver>>,
}

impl std::fmt::Debug for StripePaymentProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StripePaymentProvider")
            .field("enabled", &self.config.enabled)
            .field("api_base_url", &self.config.api_base_url)
            .field("demo_mode", &self.config.demo_mode)
            .field("has_secret_key", &(!self.config.secret_key.is_empty()))
            .field(
                "has_webhook_secret",
                &(!self.config.webhook_secret.is_empty()),
            )
            .field("has_resolver", &self.config_resolver.is_some())
            .finish()
    }
}

impl StripePaymentProvider {
    /// Startup configuration from the `STRIPE_*` variables, shared by the server and by `demo install`:
    /// both compute reference prices with the same payment methods.
    pub fn from_env<F>(demo_mode: bool, get_env: F) -> Result<Self, GelyanError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut cfg = StripeConfig::disabled(demo_mode);

        if let Some(v) = get_env("STRIPE_PUBLISHABLE_KEY")
            && !v.trim().is_empty()
        {
            cfg.publishable_key = v.trim().to_owned();
        }
        if let Some(v) = get_env("STRIPE_SECRET_KEY")
            && !v.trim().is_empty()
        {
            cfg.secret_key = v.trim().to_owned();
        }
        if let Some(v) = get_env("STRIPE_WEBHOOK_SECRET")
            && !v.trim().is_empty()
        {
            cfg.webhook_secret = v.trim().to_owned();
        }
        if let Some(v) = get_env("STRIPE_API_BASE_URL")
            && !v.trim().is_empty()
        {
            cfg.api_base_url = v.trim().to_owned();
        }
        if let Some(v) = get_env("STRIPE_SESSION_EXPIRY_MINUTES")
            && let Ok(mins) = v.trim().parse::<i64>()
        {
            cfg.session_expiry_minutes = mins;
        }
        if let Some(v) = get_env("STRIPE_ORDER_EXPIRY_BUFFER_MINUTES")
            && let Ok(mins) = v.trim().parse::<i64>()
        {
            cfg.order_expiry_buffer_minutes = mins;
        }
        if let Some(v) = get_env("STRIPE_MAX_RESERVATION_MINUTES")
            && let Ok(mins) = v.trim().parse::<i64>()
        {
            cfg.max_reservation_minutes = mins;
        }

        match get_env("STRIPE_ENABLED")
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => {
                cfg.enabled = matches!(raw.to_ascii_lowercase().as_str(), "1" | "true" | "yes");
            }
            None => {
                cfg.enabled = !cfg.secret_key.is_empty() && !cfg.webhook_secret.is_empty();
            }
        }

        Self::new(cfg)
    }

    pub fn new(config: StripeConfig) -> Result<Self, GelyanError> {
        config.validate()?;
        let http = Client::builder()
            .timeout(StdDuration::from_secs(STRIPE_HTTP_TIMEOUT_SECS))
            .build()
            .map_err(|err| GelyanError::Internal {
                message: format!("failed to construct Stripe HTTP client: {err}"),
            })?;
        Ok(Self {
            config,
            http,
            config_resolver: None,
        })
    }

    /// Attach a live multi-scope [`ConfigResolver`] so channel/global Admin overrides apply immediately.
    #[must_use]
    pub fn with_config_resolver(mut self, resolver: Arc<dyn ConfigResolver>) -> Self {
        self.config_resolver = Some(resolver);
        self
    }

    #[must_use]
    pub fn config(&self) -> &StripeConfig {
        &self.config
    }

    fn apply_explicit_config(
        &self,
        explicit: &BTreeMap<String, serde_json::Value>,
        secret_key_override: Option<String>,
        webhook_secret_override: Option<String>,
    ) -> Result<StripeConfig, GelyanError> {
        let mut cfg = self.config.clone();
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
        if let Some(v) = text("publishable_key") {
            cfg.publishable_key = v;
        }
        if let Some(v) = secret_key_override
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| text("secret_key"))
        {
            cfg.secret_key = v;
        }
        if let Some(v) = webhook_secret_override
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| text("webhook_secret"))
        {
            cfg.webhook_secret = v;
        }
        if let Some(mins) = explicit
            .get("session_expiry_minutes")
            .and_then(serde_json::Value::as_i64)
        {
            cfg.session_expiry_minutes = mins;
        }
        if let Some(mins) = explicit
            .get("order_expiry_buffer_minutes")
            .and_then(serde_json::Value::as_i64)
        {
            cfg.order_expiry_buffer_minutes = mins;
        }
        if let Some(mins) = explicit
            .get("max_reservation_minutes")
            .and_then(serde_json::Value::as_i64)
        {
            cfg.max_reservation_minutes = mins;
        }

        cfg.validate()?;
        Ok(cfg)
    }

    /// Resolve effective runtime configuration (merging channel/global overrides AND decrypted
    /// AES-256-GCM `Secret` fields on top of env defaults, `C2`).
    pub async fn resolve_effective_config(
        &self,
        channel_id: Option<Uuid>,
        store_id: Option<Uuid>,
    ) -> Result<StripeConfig, GelyanError> {
        let Some(resolver) = &self.config_resolver else {
            return Ok(self.config.clone());
        };

        let scope = match (store_id, channel_id) {
            (Some(s), _) => Scope::Store(s),
            (None, Some(c)) => Scope::Channel(c),
            (None, None) => Scope::Global,
        };
        let explicit = resolver.get_module_values(scope, MODULE_ID).await?;
        let secret_key = resolver.get_secret(scope, MODULE_ID, "secret_key").await?;
        let webhook_secret = resolver
            .get_secret(scope, MODULE_ID, "webhook_secret")
            .await?;

        self.apply_explicit_config(&explicit, secret_key, webhook_secret)
    }

    /// Collect all non-empty configured webhook signing secrets across env fallback and every
    /// persisted Admin scope (Global / Channel / Store) so per-channel Stripe accounts verify
    /// cleanly on `POST /api/webhooks/v1/stripe` (`C2`).
    pub async fn resolve_candidate_webhook_secrets(&self) -> Result<Vec<String>, GelyanError> {
        let mut secrets: Vec<String> = Vec::new();
        if let Some(resolver) = &self.config_resolver {
            for (_scope, secret) in resolver
                .list_secret_values_all_scopes(MODULE_ID, "webhook_secret")
                .await?
            {
                let trimmed = secret.trim();
                if !trimmed.is_empty() && !secrets.iter().any(|s| s == trimmed) {
                    secrets.push(trimmed.to_owned());
                }
            }
        }
        let env_secret = self.config.webhook_secret.trim();
        if !env_secret.is_empty() && !secrets.iter().any(|s| s == env_secret) {
            secrets.push(env_secret.to_owned());
        }
        Ok(secrets)
    }

    /// Execute `POST /v1/refunds` with `Idempotency-Key: refund:{payment_refund_id}` (`§6.6`).
    ///
    /// Returns `(provider_refund_id, stripe_refund_status)` so the caller only marks the ledger row
    /// `'succeeded'` immediately when Stripe reports `status = "succeeded"` (`M12`).
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_refund(
        &self,
        channel_id: Option<Uuid>,
        store_id: Option<Uuid>,
        payment_refund_id: Uuid,
        order_id: Uuid,
        payment_intent_id: Option<&str>,
        charge_id: Option<&str>,
        amount_minor: i64,
        reason: &str,
    ) -> Result<(String, Option<String>), GelyanError> {
        let idempotency_key = format!("refund:{payment_refund_id}");
        self.execute_refund_with_key(
            channel_id,
            store_id,
            payment_refund_id,
            order_id,
            payment_intent_id,
            charge_id,
            amount_minor,
            reason,
            &idempotency_key,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_refund_with_key(
        &self,
        channel_id: Option<Uuid>,
        store_id: Option<Uuid>,
        payment_refund_id: Uuid,
        order_id: Uuid,
        payment_intent_id: Option<&str>,
        charge_id: Option<&str>,
        amount_minor: i64,
        reason: &str,
        idempotency_key: &str,
    ) -> Result<(String, Option<String>), GelyanError> {
        let cfg = self.resolve_effective_config(channel_id, store_id).await?;
        if cfg.secret_key.trim().is_empty() {
            tracing::error!(order_id = %order_id, "cannot execute Stripe refund: secret_key missing");
            return Err(GelyanError::Internal {
                message: "payment provider credentials are not configured".to_owned(),
            });
        }

        let mut form: Vec<(&str, String)> = vec![
            ("amount", amount_minor.to_string()),
            ("metadata[payment_refund_id]", payment_refund_id.to_string()),
            ("metadata[order_id]", order_id.to_string()),
            ("metadata[reason]", reason.to_owned()),
        ];
        if let Some(pi) = payment_intent_id.filter(|s| !s.trim().is_empty()) {
            form.push(("payment_intent", pi.trim().to_owned()));
        } else if let Some(ch) = charge_id.filter(|s| !s.trim().is_empty()) {
            form.push(("charge", ch.trim().to_owned()));
        } else {
            return Err(GelyanError::Validation {
                code: "missing_refund_target".to_owned(),
                message:
                    "either payment_intent_id or charge_id is required to execute Stripe refund"
                        .to_owned(),
                fields: BTreeMap::new(),
            });
        }

        let url = format!("{}/v1/refunds", cfg.api_base_url.trim_end_matches('/'));
        if let Some(attempt) = idempotency_key.split(':').nth(2) {
            form.push(("metadata[gelyan_psp_attempt]", attempt.to_owned()));
        }
        let body = encode_form_urlencoded(&form);

        let resp = self
            .http
            .post(&url)
            .bearer_auth(cfg.secret_key.trim())
            .header("Idempotency-Key", idempotency_key)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|err| {
                tracing::error!(order_id = %order_id, error = %err, "Stripe refund HTTP request failed");
                GelyanError::Internal {
                    message: "payment provider refund request failed".to_owned(),
                }
            })?;

        let status = resp.status();
        let text = resp.text().await.map_err(|err| {
            tracing::error!(order_id = %order_id, error = %err, "failed reading Stripe refund body");
            GelyanError::Internal {
                message: "payment provider response could not be read".to_owned(),
            }
        })?;

        if !status.is_success() {
            return Err(map_stripe_http_error(status, &text, "create_refund"));
        }

        let parsed: StripeRefundResponse = serde_json::from_str(&text).map_err(|err| {
            tracing::error!(order_id = %order_id, error = %err, "invalid Stripe refund JSON");
            GelyanError::Internal {
                message: "payment provider returned an invalid response".to_owned(),
            }
        })?;
        Ok((parsed.id, parsed.status))
    }
}

#[derive(Debug, Deserialize)]
struct StripeCheckoutSessionResponse {
    id: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    payment_status: Option<String>,
    #[serde(default)]
    amount_total: Option<i64>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    payment_intent: Option<serde_json::Value>,
    #[serde(default)]
    expires_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct StripeRefundResponse {
    id: String,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StripeErrorEnvelope {
    error: Option<StripeErrorBody>,
}

#[derive(Debug, Deserialize)]
struct StripeErrorBody {
    #[serde(rename = "type")]
    error_type: Option<String>,
    code: Option<String>,
    message: Option<String>,
}

fn map_stripe_http_error(
    status: reqwest::StatusCode,
    raw_body: &str,
    operation: &str,
) -> GelyanError {
    let parsed = serde_json::from_str::<StripeErrorEnvelope>(raw_body).ok();
    let err_type = parsed
        .as_ref()
        .and_then(|e| e.error.as_ref())
        .and_then(|b| b.error_type.as_deref())
        .unwrap_or("");
    let err_code = parsed
        .as_ref()
        .and_then(|e| e.error.as_ref())
        .and_then(|b| b.code.as_deref())
        .unwrap_or("");
    let err_msg = parsed
        .as_ref()
        .and_then(|e| e.error.as_ref())
        .and_then(|b| b.message.as_deref())
        .unwrap_or("Stripe API rejected request");

    // Log full diagnostic internally, NEVER expose raw provider errors to external callers (`m2`).
    tracing::warn!(
        operation = operation,
        http_status = %status,
        stripe_error_type = err_type,
        stripe_error_code = err_code,
        stripe_error_message = err_msg,
        "Stripe API returned error response"
    );

    // Distinguish concurrent in-flight lock contention (`idempotency_key_in_use`, HTTP 409) from
    // parameter mismatch (`idempotency_error`, HTTP 400) so retry recovery NEVER voids an active
    // session (`M4`).
    if err_code == "idempotency_key_in_use" || status == reqwest::StatusCode::CONFLICT {
        return GelyanError::Conflict {
            code: "payment_attempt_in_progress".to_owned(),
            message: "a payment request is already in progress; please retry shortly".to_owned(),
        };
    }

    if err_type == "idempotency_error" {
        return GelyanError::Conflict {
            code: "idempotency_mismatch".to_owned(),
            message: "payment session parameters changed; allocating a fresh attempt".to_owned(),
        };
    }

    if status.is_client_error() && status != reqwest::StatusCode::TOO_MANY_REQUESTS {
        return GelyanError::Validation {
            code: "stripe_request_rejected".to_owned(),
            message: "payment provider rejected the request".to_owned(),
            fields: BTreeMap::new(),
        };
    }

    GelyanError::Internal {
        message: "payment provider is temporarily unavailable".to_owned(),
    }
}

fn extract_stripe_object_id(val: Option<&serde_json::Value>) -> Option<String> {
    match val {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Some(serde_json::Value::Object(map)) => map
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        _ => None,
    }
}

/// Minimal RFC 3986 / `application/x-www-form-urlencoded` encoder with zero external dependencies.
fn encode_form_urlencoded(pairs: &[(&str, String)]) -> String {
    let mut out = String::new();
    for (idx, (k, v)) in pairs.iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        percent_encode_component(k, &mut out);
        out.push('=');
        percent_encode_component(v, &mut out);
    }
    out
}

fn percent_encode_component(input: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(b >> 4)]));
            out.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
    }
}

impl GelyanModule for StripePaymentProvider {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn name(&self) -> &'static str {
        "Stripe Checkout"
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
        let fr = |label: &str, desc: Option<&str>| {
            BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
        };
        vec![ConfigSectionSchemaWithMetadata {
            module_id: MODULE_ID.to_owned(),
            section_id: "settings".to_owned(),
            label: "Stripe Checkout (EMI — see French fiscal notice)".to_owned(),
            description: Some(BOFIP_EMI_NOTICE.to_owned()),
            scope_level: ScopeLevel::Channel,
            category: ConfigSectionCategory::Payments,
            order: 20,
            i18n: fr(
                "Carte bancaire via Stripe",
                Some("Logiciel de caisse : à vérifier avec votre expert-comptable. Stripe est un établissement de monnaie électronique, pas un établissement de crédit. Les encaissements Stripe ne vous dispensent donc pas automatiquement de l’obligation de logiciel de caisse certifié (BOI-TVA-DECLA-30-10-30)."),
            ),
            fields: vec![
                ConfigFieldSchemaWithMetadata {
                    path: "enabled".to_owned(),
                    label: "Enable Stripe Checkout".to_owned(),
                    description: Some(BOFIP_EMI_NOTICE.to_owned()),
                    field_type: ConfigFieldType::Boolean,
                    required: false,
                    default_value: Some(json!(self.config.enabled)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Activé",
                        Some("Proposer le paiement par carte bancaire via Stripe pour ce canal."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "title".to_owned(),
                    label: "Storefront payment method label".to_owned(),
                    description: Some("Customer-facing payment method title.".to_owned()),
                    field_type: ConfigFieldType::Text,
                    required: true,
                    default_value: Some(json!(self.config.title)),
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
                    path: "publishable_key".to_owned(),
                    label: "Publishable key (pk_test_... / pk_live_...)".to_owned(),
                    description: Some(
                        "Live keys are strictly blocked whenever GELYAN_DEMO_MODE=true.".to_owned(),
                    ),
                    field_type: ConfigFieldType::Text,
                    required: false,
                    default_value: (!self.config.publishable_key.trim().is_empty())
                        .then(|| json!(self.config.publishable_key)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Clé publiable",
                        Some("Clé publique Stripe (pk_test_… ou pk_live_…). Les clés « live » sont refusées en mode démo."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "secret_key".to_owned(),
                    label: "Secret API key (encrypted at rest)".to_owned(),
                    description: Some(
                        "Stored encrypted with AES-256-GCM; live keys rejected in demo mode."
                            .to_owned(),
                    ),
                    field_type: ConfigFieldType::Secret,
                    required: false,
                    default_value: None,
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Clé secrète",
                        Some("Chiffrée au repos. Les clés « live » sont refusées en mode démo."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "webhook_secret".to_owned(),
                    label: "Webhook signing secret (whsec_..., encrypted at rest)".to_owned(),
                    description: Some(
                        "Used for constant-time HMAC-SHA256 verification of POST /api/webhooks/v1/stripe."
                            .to_owned(),
                    ),
                    field_type: ConfigFieldType::Secret,
                    required: false,
                    default_value: None,
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Secret de signature du webhook",
                        Some("Permet de vérifier la signature des notifications envoyées par Stripe (whsec_…)."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "session_expiry_minutes".to_owned(),
                    label: "Checkout Session expiry (minutes, 31–420)".to_owned(),
                    description: Some(
                        "Stripe requires at least 30 minutes; Gelyan enforces 31–420 minutes so session + buffer <= 480 min."
                            .to_owned(),
                    ),
                    field_type: ConfigFieldType::Integer,
                    required: true,
                    default_value: Some(json!(self.config.session_expiry_minutes)),
                    options: Vec::new(),
                    min: Some(31),
                    max: Some(420),
                    advanced: true,
                    unit: Some("min".to_owned()),
                    i18n: fr(
                        "Durée de la page de paiement",
                        Some("Durée de validité de la page Stripe (entre 31 et 420 minutes)."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "order_expiry_buffer_minutes".to_owned(),
                    label: "Order expiry buffer after session expiry (minutes, 3–60)".to_owned(),
                    description: Some(
                        "Guarantees session.expires_at <= orders.expires_at - buffer.".to_owned(),
                    ),
                    field_type: ConfigFieldType::Integer,
                    required: true,
                    default_value: Some(json!(self.config.order_expiry_buffer_minutes)),
                    options: Vec::new(),
                    min: Some(3),
                    max: Some(60),
                    advanced: true,
                    unit: Some("min".to_owned()),
                    i18n: fr(
                        "Marge avant expiration de la commande",
                        Some("Délai de sécurité entre la fin de la page de paiement et l'expiration de la commande (3 à 60 minutes)."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "max_reservation_minutes".to_owned(),
                    label: "Maximum total stock reservation window (minutes)".to_owned(),
                    description: Some(
                        "Caps cumulative order_expires_at extensions on retries from created_at."
                            .to_owned(),
                    ),
                    field_type: ConfigFieldType::Integer,
                    required: true,
                    default_value: Some(json!(self.config.max_reservation_minutes)),
                    options: Vec::new(),
                    min: Some(45),
                    max: Some(480),
                    advanced: true,
                    unit: Some("min".to_owned()),
                    i18n: fr(
                        "Réservation du stock, au total",
                        Some("Plafond si le client relance plusieurs fois le paiement (45 à 480 minutes)."),
                    ),
                },
            ],
        }]
    }

    fn validate_config(
        &self,
        _scope: Scope,
        merged_explicit: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), GelyanError> {
        self.apply_explicit_config(merged_explicit, None, None)
            .map(|_| ())
    }
}

#[async_trait]
impl PaymentProvider for StripePaymentProvider {
    fn code(&self) -> &'static str {
        PROVIDER_CODE
    }

    fn title(&self) -> &str {
        &self.config.title
    }

    fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    /// Stripe Checkout Sessions are hosted and expirable: a failed / abandoned session can be
    /// replaced through the serialized retry protocol (`§6.3`).
    fn supports_hosted_session_retry(&self) -> bool {
        true
    }

    async fn is_enabled_for_scope(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<bool, GelyanError> {
        let cfg = self
            .resolve_effective_config(Some(channel_id), Some(store_id))
            .await?;
        Ok(cfg.enabled)
    }

    fn recorded_defaults(&self) -> Option<(&'static str, serde_json::Value)> {
        // The secret key by its presence only.
        Some((
            MODULE_ID,
            serde_json::json!({
                "enabled": self.config.enabled,
                "secret_key": !self.config.secret_key.trim().is_empty(),
            }),
        ))
    }

    fn is_enabled_in_record(
        &self,
        settings: &gelyan_ext::RecordedSettings,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Option<bool> {
        // Saved settings decide; otherwise the startup values recorded at that instant, never the
        // running ones (review P14I-038).
        let startup = |path: &str| settings.startup(MODULE_ID)?.get(path)?.as_bool();
        let enabled = settings
            .values(MODULE_ID, channel_id, Some(store_id))
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            .or_else(|| startup("enabled"))?;
        let has_key = settings
            .is_set(MODULE_ID, channel_id, Some(store_id), "secret_key")
            .unwrap_or(false)
            || startup("secret_key")?;
        Some(enabled && has_key)
    }

    async fn service_mode(
        &self,
        channel_id: Option<Uuid>,
        store_id: Option<Uuid>,
    ) -> gelyan_ext::PaymentServiceMode {
        use gelyan_ext::PaymentServiceMode;

        let Ok(cfg) = self.resolve_effective_config(channel_id, store_id).await else {
            return PaymentServiceMode::Unavailable;
        };
        if !cfg.enabled {
            return PaymentServiceMode::Disabled;
        }
        let secret = cfg.secret_key.trim();
        let public = cfg.publishable_key.trim();
        if (secret.starts_with("sk_live_") || secret.starts_with("rk_live_"))
            && (public.is_empty() || public.starts_with("pk_live_"))
        {
            PaymentServiceMode::Live
        } else if (secret.starts_with("sk_test_") || secret.starts_with("rk_test_"))
            && (public.is_empty() || public.starts_with("pk_test_"))
        {
            PaymentServiceMode::Test
        } else {
            PaymentServiceMode::Unavailable
        }
    }

    async fn resolve_title(&self, channel_id: Uuid, store_id: Uuid) -> Result<String, GelyanError> {
        let cfg = self
            .resolve_effective_config(Some(channel_id), Some(store_id))
            .await?;
        Ok(cfg.title)
    }

    fn order_expiration_seconds(&self) -> i64 {
        self.config.order_expiration_seconds()
    }

    async fn resolve_order_expiration_seconds(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<i64, GelyanError> {
        let cfg = self
            .resolve_effective_config(Some(channel_id), Some(store_id))
            .await?;
        Ok(cfg.order_expiration_seconds())
    }

    async fn resolve_expiry_policy(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<PaymentExpiryPolicy, GelyanError> {
        let cfg = self
            .resolve_effective_config(Some(channel_id), Some(store_id))
            .await?;
        Ok(PaymentExpiryPolicy {
            session_expiry_minutes: Some(cfg.session_expiry_minutes),
            order_expiry_buffer_minutes: cfg.order_expiry_buffer_minutes,
            max_reservation_minutes: Some(cfg.max_reservation_minutes),
        })
    }

    fn supports_online_refund(&self) -> bool {
        true
    }

    async fn execute_refund(
        &self,
        ctx: &PaymentRefundContext,
    ) -> Result<PaymentRefundResult, GelyanError> {
        let amount_minor = ctx
            .amount
            .to_minor_units(ctx.currency_minor_units)
            .ok_or_else(|| GelyanError::Internal {
                message: "refund amount overflowed Stripe integer minor units".to_owned(),
            })?;
        let (provider_refund_id, status) = StripePaymentProvider::execute_refund_with_key(
            self,
            Some(ctx.channel_id),
            Some(ctx.store_id),
            ctx.payment_refund_id,
            ctx.order_id,
            ctx.payment_intent_id.as_deref(),
            ctx.charge_id.as_deref(),
            amount_minor,
            &ctx.reason,
            &ctx.idempotency_key,
        )
        .await?;
        Ok(PaymentRefundResult {
            provider_refund_id,
            status: status.clone(),
            metadata: json!({
                "stripe_refund_status": status,
                "idempotency_key": ctx.idempotency_key,
            }),
        })
    }

    async fn initiate_payment(
        &self,
        ctx: &PaymentInitiationContext,
    ) -> Result<PaymentInitiationResult, GelyanError> {
        let cfg = self
            .resolve_effective_config(Some(ctx.channel_id), Some(ctx.store_id))
            .await?;
        if !cfg.enabled {
            return Err(GelyanError::Conflict {
                code: "payment_provider_disabled".to_owned(),
                message: "Stripe payment provider is disabled for this channel".to_owned(),
            });
        }

        let amount_minor = ctx
            .grand_total
            .to_minor_units(ctx.currency_minor_units)
            .ok_or_else(|| GelyanError::Internal {
                message: "order total overflowed Stripe integer minor units".to_owned(),
            })?;
        let currency_lower = ctx.grand_total.currency.as_str().to_ascii_lowercase();
        let idempotency_key = format!("order:{}:attempt:{}", ctx.order_id, ctx.attempt_number);

        let success_url = ctx.success_url.clone().unwrap_or_else(|| {
            format!(
                "https://localhost/order-confirmation?order={}",
                ctx.order_number
            )
        });
        let cancel_url = ctx
            .cancel_url
            .clone()
            .unwrap_or_else(|| format!("https://localhost/checkout?retry_order={}", ctx.order_id));

        let mut form: Vec<(&str, String)> = vec![
            ("mode", "payment".to_owned()),
            // Pin explicit synchronous card payment method in P0 (`C1`) so asynchronous methods
            // (e.g. SEPA Direct Debit) are never silently enabled without explicit merchant opt-in.
            ("payment_method_types[0]", "card".to_owned()),
            ("success_url", success_url),
            ("cancel_url", cancel_url),
            ("client_reference_id", ctx.order_id.to_string()),
            ("line_items[0][quantity]", "1".to_owned()),
            ("line_items[0][price_data][currency]", currency_lower),
            (
                "line_items[0][price_data][unit_amount]",
                amount_minor.to_string(),
            ),
            (
                "line_items[0][price_data][product_data][name]",
                format_order_line_label(&ctx.store_locale, &ctx.order_number),
            ),
            ("metadata[order_id]", ctx.order_id.to_string()),
            ("metadata[order_number]", ctx.order_number.clone()),
            ("metadata[attempt_number]", ctx.attempt_number.to_string()),
            (
                "payment_intent_data[metadata][order_id]",
                ctx.order_id.to_string(),
            ),
            (
                "payment_intent_data[metadata][order_number]",
                ctx.order_number.clone(),
            ),
            (
                "payment_intent_data[metadata][attempt_number]",
                ctx.attempt_number.to_string(),
            ),
        ];
        if !ctx.customer_email.trim().is_empty() {
            form.push(("customer_email", ctx.customer_email.trim().to_owned()));
        }
        if let Some(exp_unix) = ctx.session_expires_at_unix {
            form.push(("expires_at", exp_unix.to_string()));
        }

        let url = format!(
            "{}/v1/checkout/sessions",
            cfg.api_base_url.trim_end_matches('/')
        );
        let body = encode_form_urlencoded(&form);

        let resp = self
            .http
            .post(&url)
            .bearer_auth(cfg.secret_key.trim())
            .header("Idempotency-Key", &idempotency_key)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|err| {
                tracing::error!(order_id = %ctx.order_id, error = %err, "Stripe Checkout Session HTTP request failed");
                GelyanError::Internal {
                    message: "payment provider is temporarily unavailable".to_owned(),
                }
            })?;

        let status = resp.status();
        let text = resp.text().await.map_err(|err| {
            tracing::error!(order_id = %ctx.order_id, error = %err, "failed reading Stripe Checkout Session response");
            GelyanError::Internal {
                message: "payment provider response could not be read".to_owned(),
            }
        })?;

        if !status.is_success() {
            return Err(map_stripe_http_error(
                status,
                &text,
                "create_checkout_session",
            ));
        }

        let session: StripeCheckoutSessionResponse = serde_json::from_str(&text).map_err(|err| {
            tracing::error!(order_id = %ctx.order_id, error = %err, "invalid Stripe Checkout Session JSON");
            GelyanError::Internal {
                message: "payment provider returned an invalid response".to_owned(),
            }
        })?;

        let payment_intent_id = extract_stripe_object_id(session.payment_intent.as_ref());

        Ok(PaymentInitiationResult {
            provider_transaction_id: Some(session.id.clone()),
            redirect_url: session.url,
            bank_transfer_instructions: None,
            metadata: json!({
                "stripe_session_id": session.id,
                "payment_intent_id": payment_intent_id,
                "expires_at": session.expires_at,
                "idempotency_key": idempotency_key,
            }),
        })
    }

    async fn expire_session(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
        provider_transaction_id: &str,
    ) -> Result<ExpireSessionOutcome, GelyanError> {
        let cfg = self
            .resolve_effective_config(Some(channel_id), Some(store_id))
            .await?;
        if cfg.secret_key.trim().is_empty() {
            tracing::error!(
                session_id = provider_transaction_id,
                "cannot expire Stripe session: secret_key missing"
            );
            return Err(GelyanError::Internal {
                message: "payment provider credentials are not configured".to_owned(),
            });
        }

        let base = cfg.api_base_url.trim_end_matches('/');
        let expire_url = format!("{base}/v1/checkout/sessions/{provider_transaction_id}/expire");
        let resp = self
            .http
            .post(&expire_url)
            .bearer_auth(cfg.secret_key.trim())
            .send()
            .await
            .map_err(|err| {
                tracing::error!(session_id = provider_transaction_id, error = %err, "Stripe expire session request failed");
                GelyanError::Internal {
                    message: "payment provider is temporarily unavailable".to_owned(),
                }
            })?;

        if resp.status().is_success() {
            return Ok(ExpireSessionOutcome::Expired);
        }

        let expire_status = resp.status();
        let expire_body = resp.text().await.unwrap_or_default();

        // If Stripe rejected expiration (e.g. session already expired, completed/paid, processing,
        // or 404 unknown), inspect the authoritative session state via `GET /v1/checkout/sessions/{id}` (`§6.3`).
        if expire_status.is_client_error() {
            let get_url = format!("{base}/v1/checkout/sessions/{provider_transaction_id}");
            let get_resp = self
                .http
                .get(&get_url)
                .bearer_auth(cfg.secret_key.trim())
                .send()
                .await
                .map_err(|err| {
                    tracing::error!(session_id = provider_transaction_id, error = %err, "Stripe get session fallback failed");
                    GelyanError::Internal {
                        message: "payment provider is temporarily unavailable".to_owned(),
                    }
                })?;

            // If both expire and GET return 404 (e.g. session belongs to a rotated/old key or
            // was deleted), treat it as Expired so retries are never permanently wedged (`m7`).
            if expire_status == reqwest::StatusCode::NOT_FOUND
                && get_resp.status() == reqwest::StatusCode::NOT_FOUND
            {
                tracing::warn!(
                    session_id = provider_transaction_id,
                    "Stripe Checkout Session returned 404 on expire and GET; treating prior session as expired"
                );
                return Ok(ExpireSessionOutcome::Expired);
            }

            if get_resp.status().is_success() {
                let get_text = get_resp.text().await.map_err(|err| {
                    tracing::error!(session_id = provider_transaction_id, error = %err, "failed reading Stripe get session body");
                    GelyanError::Internal {
                        message: "payment provider response could not be read".to_owned(),
                    }
                })?;
                let session: StripeCheckoutSessionResponse =
                    serde_json::from_str(&get_text).map_err(|err| {
                        tracing::error!(session_id = provider_transaction_id, error = %err, "invalid Stripe get session JSON");
                        GelyanError::Internal {
                            message: "payment provider returned an invalid response".to_owned(),
                        }
                    })?;

                // `C1`: NEVER treat `status == "complete"` alone as paid! Asynchronous payment
                // methods (SEPA Direct Debit, Sofort, etc.) report `status = "complete"` with
                // `payment_status = "unpaid"` while funds are still clearing.
                let is_paid = session.payment_status.as_deref().is_some_and(|s| {
                    s.eq_ignore_ascii_case("paid") || s.eq_ignore_ascii_case("no_payment_required")
                });
                if is_paid {
                    return Ok(ExpireSessionOutcome::AlreadyPaid {
                        provider_transaction_id: session.id,
                        amount_minor: session.amount_total.unwrap_or(0),
                        currency: session
                            .currency
                            .unwrap_or_else(|| "eur".to_owned())
                            .to_ascii_uppercase(),
                        payment_intent_id: extract_stripe_object_id(
                            session.payment_intent.as_ref(),
                        ),
                        charge_id: None,
                    });
                }
                if session
                    .status
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("complete"))
                {
                    return Ok(ExpireSessionOutcome::Processing);
                }
                if session
                    .status
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("expired"))
                {
                    return Ok(ExpireSessionOutcome::Expired);
                }
            }
        }

        Err(map_stripe_http_error(
            expire_status,
            &expire_body,
            "expire_checkout_session",
        ))
    }
}

// ============================================================================
// Constant-Time HMAC-SHA256 Webhook Verification & Parsing (`§6.5`)
// ============================================================================

/// Generate a valid `Stripe-Signature` header (`t=<ts>,v1=<hex>`) for tests and CLI tooling.
pub fn sign_stripe_webhook_payload(
    webhook_secret: &str,
    timestamp_unix: i64,
    raw_body: &[u8],
) -> Result<String, GelyanError> {
    let mut mac = HmacSha256::new_from_slice(webhook_secret.as_bytes()).map_err(|err| {
        GelyanError::Internal {
            message: format!("invalid HMAC key length: {err}"),
        }
    })?;
    mac.update(timestamp_unix.to_string().as_bytes());
    mac.update(b".");
    mac.update(raw_body);
    let sig_hex = hex::encode(mac.finalize().into_bytes());
    Ok(format!("t={timestamp_unix},v1={sig_hex}"))
}

/// Verify a `Stripe-Signature` header in constant time with replay tolerance (`|now - t| <= 300s`).
pub fn verify_stripe_signature(
    header_value: &str,
    raw_body: &[u8],
    webhook_secret: &str,
    now_unix: i64,
) -> Result<(), String> {
    if webhook_secret.trim().is_empty() {
        return Err("Stripe webhook secret is not configured".to_owned());
    }

    let mut timestamp: Option<i64> = None;
    let mut v1_signatures: Vec<&str> = Vec::new();

    for part in header_value.split(',') {
        let trimmed = part.trim();
        if let Some(t_str) = trimmed.strip_prefix("t=") {
            timestamp = t_str.trim().parse::<i64>().ok();
        } else if let Some(sig) = trimmed.strip_prefix("v1=") {
            let s = sig.trim();
            if !s.is_empty() {
                v1_signatures.push(s);
            }
        }
    }

    let ts = timestamp
        .ok_or_else(|| "missing or invalid timestamp 't' in Stripe-Signature".to_owned())?;
    if v1_signatures.is_empty() {
        return Err("missing 'v1' signature in Stripe-Signature".to_owned());
    }
    if (now_unix - ts).abs() > STRIPE_WEBHOOK_TOLERANCE_SECS {
        return Err(format!(
            "Stripe-Signature timestamp outside {STRIPE_WEBHOOK_TOLERANCE_SECS}s replay tolerance"
        ));
    }

    let mut mac = HmacSha256::new_from_slice(webhook_secret.as_bytes())
        .map_err(|err| format!("failed to initialize HMAC-SHA256: {err}"))?;
    mac.update(ts.to_string().as_bytes());
    mac.update(b".");
    mac.update(raw_body);
    let expected_bytes = mac.finalize().into_bytes();

    for candidate_hex in v1_signatures {
        if let Ok(decoded) = hex::decode(candidate_hex)
            && decoded.len() == expected_bytes.len()
            && bool::from(decoded.as_slice().ct_eq(expected_bytes.as_slice()))
        {
            return Ok(());
        }
    }

    Err("Stripe-Signature HMAC-SHA256 digest mismatch".to_owned())
}

/// Parse a verified Stripe webhook JSON body into a domain [`StripeWebhookEvent`].
pub fn parse_stripe_webhook_event(raw_body: &[u8]) -> Result<StripeWebhookEvent, String> {
    let raw_payload: serde_json::Value = serde_json::from_slice(raw_body)
        .map_err(|err| format!("invalid Stripe event JSON: {err}"))?;

    let external_event_id = raw_payload
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Stripe event missing 'id'".to_owned())?
        .to_owned();

    let event_type = raw_payload
        .get("type")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Stripe event missing 'type'".to_owned())?
        .to_owned();

    let obj = raw_payload
        .get("data")
        .and_then(|d| d.get("object"))
        .ok_or_else(|| "Stripe event missing 'data.object'".to_owned())?;

    let metadata = obj.get("metadata");
    let meta_order_id = metadata
        .and_then(|m| m.get("order_id"))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .or_else(|| {
            obj.get("client_reference_id")
                .and_then(serde_json::Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok())
        });
    let meta_attempt = metadata
        .and_then(|m| m.get("attempt_number"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .and_then(|n| i32::try_from(n).ok());

    let kind = match event_type.as_str() {
        "checkout.session.completed" => {
            let session_id = required_str(obj, "id")?;
            let payment_status = obj
                .get("payment_status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unpaid")
                .to_owned();
            let amount_total_minor = obj
                .get("amount_total")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let currency = obj
                .get("currency")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("eur")
                .to_ascii_uppercase();
            StripeWebhookEventKind::CheckoutSessionCompleted {
                session_id,
                payment_status,
                amount_total_minor,
                currency,
                order_id: meta_order_id,
                attempt_number: meta_attempt,
                payment_intent_id: extract_stripe_object_id(obj.get("payment_intent")),
                charge_id: extract_stripe_object_id(obj.get("latest_charge")),
            }
        }
        "checkout.session.async_payment_succeeded" => {
            let session_id = required_str(obj, "id")?;
            let amount_total_minor = obj
                .get("amount_total")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0);
            let currency = obj
                .get("currency")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("eur")
                .to_ascii_uppercase();
            StripeWebhookEventKind::CheckoutSessionAsyncPaymentSucceeded {
                session_id,
                amount_total_minor,
                currency,
                order_id: meta_order_id,
                attempt_number: meta_attempt,
                payment_intent_id: extract_stripe_object_id(obj.get("payment_intent")),
                charge_id: extract_stripe_object_id(obj.get("latest_charge")),
            }
        }
        "checkout.session.async_payment_failed" => {
            let session_id = required_str(obj, "id")?;
            StripeWebhookEventKind::CheckoutSessionAsyncPaymentFailed {
                session_id,
                order_id: meta_order_id,
                payment_intent_id: extract_stripe_object_id(obj.get("payment_intent")),
                failure_reason: Some("async_payment_failed".to_owned()),
            }
        }
        "payment_intent.payment_failed" => {
            let payment_intent_id = required_str(obj, "id")?;
            let failure_reason = obj
                .get("last_payment_error")
                .and_then(|e| {
                    e.get("decline_code")
                        .or_else(|| e.get("code"))
                        .or_else(|| e.get("message"))
                })
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            StripeWebhookEventKind::PaymentIntentFailed {
                payment_intent_id,
                order_id: meta_order_id,
                attempt_number: meta_attempt,
                failure_reason,
            }
        }
        "checkout.session.expired" => {
            let session_id = required_str(obj, "id")?;
            StripeWebhookEventKind::CheckoutSessionExpired {
                session_id,
                order_id: meta_order_id,
            }
        }
        "refund.created" | "refund.updated" | "charge.refund.updated" => {
            let provider_refund_id = required_str(obj, "id")?;
            let status = obj
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("pending")
                .to_owned();
            StripeWebhookEventKind::RefundUpdated {
                provider_refund_id,
                status,
            }
        }
        "charge.refunded" => {
            let first_refund = obj
                .get("refunds")
                .and_then(|r| r.get("data"))
                .and_then(serde_json::Value::as_array)
                .and_then(|arr| arr.first());
            match first_refund
                .and_then(|rf| rf.get("id"))
                .and_then(serde_json::Value::as_str)
            {
                Some(ref_id) => StripeWebhookEventKind::RefundUpdated {
                    provider_refund_id: ref_id.to_owned(),
                    status: first_refund
                        .and_then(|rf| rf.get("status"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("succeeded")
                        .to_owned(),
                },
                None => StripeWebhookEventKind::Unhandled,
            }
        }
        _ => StripeWebhookEventKind::Unhandled,
    };

    // GDPR PII minimization (`M15`): strip `customer_details`, `customer_email`, `billing_details`,
    // `shipping_details`, names, addresses, and phones before persisting into `webhook_events.payload`.
    let refund_object = match event_type.as_str() {
        "refund.created" | "refund.updated" | "charge.refund.updated" => Some(obj),
        "charge.refunded" => obj.pointer("/refunds/data/0"),
        _ => None,
    };
    let refund_metadata = refund_object.and_then(|refund| refund.get("metadata"));
    let minimized_payload = json!({
        "id": external_event_id,
        "type": event_type,
        "payment_refund_id": refund_metadata.and_then(|m| m.get("payment_refund_id")).and_then(serde_json::Value::as_str),
        "refund_attempt": refund_metadata.and_then(|m| m.get("gelyan_psp_attempt")).and_then(serde_json::Value::as_str),
        "refund_order_id": refund_metadata.and_then(|m| m.get("order_id")).and_then(serde_json::Value::as_str),
        "refund_amount": refund_object.and_then(|r| r.get("amount")).and_then(serde_json::Value::as_i64),
        "refund_currency": refund_object.and_then(|r| r.get("currency")).and_then(serde_json::Value::as_str),
        "object_id": obj.get("id").and_then(serde_json::Value::as_str),
        "status": obj.get("status").and_then(serde_json::Value::as_str),
        "payment_status": obj.get("payment_status").and_then(serde_json::Value::as_str),
        "amount_total": obj.get("amount_total").and_then(serde_json::Value::as_i64),
        "currency": obj.get("currency").and_then(serde_json::Value::as_str),
        "payment_intent": extract_stripe_object_id(obj.get("payment_intent")),
        "latest_charge": extract_stripe_object_id(obj.get("latest_charge")),
        "metadata": {
            "order_id": meta_order_id,
            "attempt_number": meta_attempt,
        },
    });

    Ok(StripeWebhookEvent {
        external_event_id,
        event_type,
        raw_payload: minimized_payload,
        kind,
    })
}

fn required_str(obj: &serde_json::Value, key: &str) -> Result<String, String> {
    obj.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("Stripe event data.object missing '{key}'"))
}

// ============================================================================
// ApiModuleExtension: POST /api/webhooks/v1/stripe (`§6.5`)
// ============================================================================

/// Axum HTTP extension mounting `POST /api/webhooks/v1/stripe` on the unified Gelyan router.
#[derive(Debug, Clone)]
pub struct StripeWebhookExtension {
    provider: Arc<StripePaymentProvider>,
}

impl StripeWebhookExtension {
    #[must_use]
    pub fn new(provider: Arc<StripePaymentProvider>) -> Self {
        Self { provider }
    }
}

impl ApiModuleExtension for StripeWebhookExtension {
    fn module_id(&self) -> &'static str {
        MODULE_ID
    }

    fn routes(&self) -> Router<AppState> {
        let provider = self.provider.clone();
        Router::new().route(
            "/api/webhooks/v1/stripe",
            post(
                move |State(state): State<AppState>, headers: HeaderMap, body: Bytes| {
                    let provider = provider.clone();
                    async move { handle_stripe_webhook(state, provider, headers, body).await }
                },
            ),
        )
    }
}

async fn handle_stripe_webhook(
    state: AppState,
    provider: Arc<StripePaymentProvider>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    const WEBHOOK_PATH: &str = "/api/webhooks/v1/stripe";
    const GENERIC_SIGNATURE_ERROR_DETAIL: &str = "invalid Stripe webhook signature";

    let candidate_secrets = provider
        .resolve_candidate_webhook_secrets()
        .await
        .map_err(|err| ApiError::from(err).with_instance(WEBHOOK_PATH))?;

    let sig_header = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            tracing::warn!("rejected Stripe webhook: missing Stripe-Signature header");
            ApiError::from_problem(
                ProblemDetails::new(
                    "invalid_webhook_signature",
                    "Invalid Webhook Signature",
                    400,
                )
                .with_detail(GENERIC_SIGNATURE_ERROR_DETAIL)
                .with_instance(WEBHOOK_PATH),
            )
        })?;

    if candidate_secrets.is_empty() {
        tracing::warn!("rejected Stripe webhook: no webhook_secret configured in env or Admin");
        return Err(ApiError::from_problem(
            ProblemDetails::new(
                "invalid_webhook_signature",
                "Invalid Webhook Signature",
                400,
            )
            .with_detail(GENERIC_SIGNATURE_ERROR_DETAIL)
            .with_instance(WEBHOOK_PATH),
        ));
    }

    let now_unix = OffsetDateTime::now_utc().unix_timestamp();
    let mut last_reason = "Stripe-Signature HMAC-SHA256 digest mismatch".to_owned();
    let mut verified = false;
    for secret in &candidate_secrets {
        match verify_stripe_signature(sig_header, &body, secret, now_unix) {
            Ok(()) => {
                verified = true;
                break;
            }
            Err(reason) => {
                last_reason = reason;
            }
        }
    }
    if !verified {
        tracing::warn!(reason = %last_reason, "rejected Stripe webhook signature");
        return Err(ApiError::from_problem(
            ProblemDetails::new(
                "invalid_webhook_signature",
                "Invalid Webhook Signature",
                400,
            )
            .with_detail(GENERIC_SIGNATURE_ERROR_DETAIL)
            .with_instance(WEBHOOK_PATH),
        ));
    }

    let event = parse_stripe_webhook_event(&body).map_err(|reason| {
        ApiError::from_problem(
            ProblemDetails::new("invalid_webhook_payload", "Invalid Webhook Payload", 400)
                .with_detail(reason)
                .with_instance(WEBHOOK_PATH),
        )
    })?;

    let outcome = process_stripe_webhook_event(&state.db, &event)
        .await
        .map_err(|err| ApiError::from(err).with_instance(WEBHOOK_PATH))?;

    tracing::info!(
        stripe_event_id = %event.external_event_id,
        event_type = %event.event_type,
        outcome = ?outcome,
        "processed verified Stripe webhook"
    );

    Ok((
        StatusCode::OK,
        axum::Json(json!({ "received": true, "event_id": event.external_event_id })),
    ))
}

// ============================================================================
// Asynchronous Worker Handlers (`stripe.execute_refund`, `stripe.expire_session`; `admin.alert_payment_anomaly` is
// persisted by `gelyan_core::PaymentAnomalyAlertHandler`)
// ============================================================================

/// Worker handler executing `stripe.execute_refund` jobs enqueued by the Anomaly Refund Guard (`§6.6`).
pub struct StripeExecuteRefundHandler {
    pool: PgPool,
    provider: Arc<StripePaymentProvider>,
}

impl StripeExecuteRefundHandler {
    #[must_use]
    pub fn new(pool: PgPool, provider: Arc<StripePaymentProvider>) -> Self {
        Self { pool, provider }
    }
}

#[async_trait]
impl AsyncJobHandler for StripeExecuteRefundHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let payment_refund_id = parse_payload_uuid(&job.payload, "payment_refund_id")?;
        let order_id = parse_payload_uuid(&job.payload, "order_id")?;
        let channel_id = parse_payload_opt_uuid(&job.payload, "channel_id");
        let store_id = parse_payload_opt_uuid(&job.payload, "store_id");
        let payment_intent_id = job
            .payload
            .get("payment_intent_id")
            .and_then(serde_json::Value::as_str);
        let charge_id = job
            .payload
            .get("charge_id")
            .and_then(serde_json::Value::as_str);
        let amount_minor = job
            .payload
            .get("amount_minor")
            .and_then(serde_json::Value::as_i64)
            .ok_or_else(|| GelyanError::Internal {
                message: "stripe.execute_refund payload missing amount_minor".to_owned(),
            })?;
        let reason = job
            .payload
            .get("reason")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("anomaly_refund");

        // Skip calling Stripe if this refund is no longer pending (`M12` — e.g. already settled
        // by an Admin action or an earlier webhook/worker delivery).
        if !is_payment_refund_pending(&self.pool, payment_refund_id).await? {
            tracing::info!(
                payment_refund_id = %payment_refund_id,
                order_id = %order_id,
                "skipping stripe.execute_refund because payment_refunds row is no longer pending"
            );
            return Ok(());
        }

        match self
            .provider
            .execute_refund(
                channel_id,
                store_id,
                payment_refund_id,
                order_id,
                payment_intent_id,
                charge_id,
                amount_minor,
                reason,
            )
            .await
        {
            Ok((refund_id, stripe_status)) => {
                let status_lower = stripe_status
                    .as_deref()
                    .map(str::to_ascii_lowercase)
                    .unwrap_or_else(|| "pending".to_owned());
                match status_lower.as_str() {
                    "succeeded" => {
                        mark_payment_refund_succeeded(
                            &self.pool,
                            payment_refund_id,
                            Some(&refund_id),
                        )
                        .await?;
                        tracing::info!(
                            payment_refund_id = %payment_refund_id,
                            provider_refund_id = %refund_id,
                            order_id = %order_id,
                            "executed and finalized automatic Stripe anomaly refund"
                        );
                    }
                    "failed" | "canceled" => {
                        record_payment_refund_provider_id(
                            &self.pool,
                            payment_refund_id,
                            &refund_id,
                        )
                        .await?;
                        mark_payment_refund_failed(
                            &self.pool,
                            payment_refund_id,
                            &format!("Stripe returned immediate refund status '{status_lower}'"),
                        )
                        .await?;
                    }
                    _ => {
                        // Refund is still pending/requires_action at Stripe (`M12`): persist
                        // `provider_refund_id` and wait for `refund.updated` webhook to settle!
                        record_payment_refund_provider_id(
                            &self.pool,
                            payment_refund_id,
                            &refund_id,
                        )
                        .await?;
                        tracing::info!(
                            payment_refund_id = %payment_refund_id,
                            provider_refund_id = %refund_id,
                            stripe_status = %status_lower,
                            order_id = %order_id,
                            "recorded pending Stripe anomaly refund; awaiting refund.updated webhook"
                        );
                    }
                }
                Ok(())
            }
            Err(err) => {
                if job.attempts >= job.max_attempts {
                    let _ =
                        mark_payment_refund_failed(&self.pool, payment_refund_id, &err.to_string())
                            .await;
                }
                Err(err)
            }
        }
    }
}

/// Worker handler executing `stripe.expire_session` jobs enqueued on order cancel/expiration (`§4.2`).
pub struct StripeExpireSessionHandler {
    pool: PgPool,
    provider: Arc<StripePaymentProvider>,
}

impl StripeExpireSessionHandler {
    #[must_use]
    pub fn new(pool: PgPool, provider: Arc<StripePaymentProvider>) -> Self {
        Self { pool, provider }
    }
}

#[async_trait]
impl AsyncJobHandler for StripeExpireSessionHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let order_id = parse_payload_uuid(&job.payload, "order_id")?;
        let channel_id = parse_payload_uuid(&job.payload, "channel_id")?;
        let store_id = parse_payload_uuid(&job.payload, "store_id")?;
        let session_id = job
            .payload
            .get("provider_transaction_id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| GelyanError::Internal {
                message: "stripe.expire_session payload missing provider_transaction_id".to_owned(),
            })?;

        match self
            .provider
            .expire_session(channel_id, store_id, session_id)
            .await?
        {
            ExpireSessionOutcome::Expired => {
                tracing::info!(
                    order_id = %order_id,
                    stripe_session_id = %session_id,
                    "expired Stripe Checkout Session asynchronously after order cancellation/expiration"
                );
            }
            ExpireSessionOutcome::Processing => {
                // Async payment (e.g. SEPA Debit) is clearing after cancellation (`C1`):
                // wait for `checkout.session.async_payment_succeeded` / `failed` webhook.
                tracing::warn!(
                    order_id = %order_id,
                    stripe_session_id = %session_id,
                    "Stripe Checkout Session is complete/unpaid (async payment processing); awaiting settlement webhook"
                );
            }
            ExpireSessionOutcome::AlreadyPaid {
                provider_transaction_id,
                amount_minor,
                currency,
                payment_intent_id,
                charge_id,
            } => {
                // Order is already canceled: feeding this into the atomic webhook processor routes
                // cleanly into the §6.6 Anomaly Refund Guard (`payment_refunds` + refund job + alert).
                let synthetic = StripeWebhookEvent {
                    external_event_id: format!("expire_reconcile:{provider_transaction_id}"),
                    event_type: "checkout.session.completed".to_owned(),
                    raw_payload: json!({
                        "reconciled_from": "async_expire_session_already_paid",
                        "session_id": provider_transaction_id,
                    }),
                    kind: StripeWebhookEventKind::CheckoutSessionCompleted {
                        session_id: provider_transaction_id,
                        payment_status: "paid".to_owned(),
                        amount_total_minor: amount_minor,
                        currency,
                        order_id: Some(order_id),
                        attempt_number: None,
                        payment_intent_id,
                        charge_id,
                    },
                };
                let _ = process_stripe_webhook_event(&self.pool, &synthetic).await?;
            }
        }
        Ok(())
    }
}

fn parse_payload_uuid(payload: &serde_json::Value, key: &str) -> Result<Uuid, GelyanError> {
    payload
        .get(key)
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .ok_or_else(|| GelyanError::Internal {
            message: format!("async job payload missing valid UUID '{key}'"),
        })
}

fn parse_payload_opt_uuid(payload: &serde_json::Value, key: &str) -> Option<Uuid> {
    payload
        .get(key)
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

/// Customer-facing Stripe Checkout line label for an order, localized from the store BCP 47
/// locale (`m8`): the hosted Stripe page shows this string verbatim, so a `fr-FR` store must
/// display « Commande ORD-… » rather than an English label. Matching is on the primary language
/// subtag, case-insensitive; unknown or empty locales fall back to English.
#[must_use]
pub fn format_order_line_label(store_locale: &str, order_number: &str) -> String {
    let language = store_locale
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let noun = match language.as_str() {
        "fr" => "Commande",
        "de" => "Bestellung",
        "es" => "Pedido",
        "it" => "Ordine",
        "nl" => "Bestelling",
        _ => "Order",
    };
    format!("{noun} {order_number}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_line_label_is_localized_from_store_locale() {
        assert_eq!(
            format_order_line_label("fr-FR", "ORD-2026-000042"),
            "Commande ORD-2026-000042"
        );
        assert_eq!(format_order_line_label("FR", "ORD-1"), "Commande ORD-1");
        assert_eq!(format_order_line_label("fr_BE", "ORD-1"), "Commande ORD-1");
        assert_eq!(
            format_order_line_label("de-DE", "ORD-1"),
            "Bestellung ORD-1"
        );
        assert_eq!(format_order_line_label("es-ES", "ORD-1"), "Pedido ORD-1");
        assert_eq!(format_order_line_label("it-IT", "ORD-1"), "Ordine ORD-1");
        assert_eq!(
            format_order_line_label("nl-BE", "ORD-1"),
            "Bestelling ORD-1"
        );
        assert_eq!(
            format_order_line_label("en-GB", "ORD-2026-000042"),
            "Order ORD-2026-000042"
        );
        assert_eq!(format_order_line_label("", "ORD-1"), "Order ORD-1");
        assert_eq!(format_order_line_label("pt-BR", "ORD-1"), "Order ORD-1");
        // A locale merely *starting* with "fr" letters but with another language subtag is English.
        assert_eq!(format_order_line_label("fry-NL", "ORD-1"), "Order ORD-1");
    }

    #[test]
    fn demo_mode_rejects_live_stripe_keys() {
        let mut cfg = StripeConfig::disabled(true);
        cfg.enabled = true;
        cfg.secret_key = "sk_live_forbidden".to_owned();
        cfg.webhook_secret = "whsec_test_123".to_owned();

        let err = StripePaymentProvider::new(cfg).unwrap_err();
        assert!(matches!(
            err,
            GelyanError::Validation { code, .. } if code == "stripe_live_key_in_demo_mode"
        ));

        let mut cfg_pk = StripeConfig::disabled(true);
        cfg_pk.publishable_key = "pk_live_forbidden".to_owned();
        let err_pk = StripePaymentProvider::new(cfg_pk).unwrap_err();
        assert!(matches!(
            err_pk,
            GelyanError::Validation { code, .. } if code == "stripe_live_key_in_demo_mode"
        ));
    }

    #[test]
    fn demo_mode_allows_test_stripe_keys() {
        let mut cfg = StripeConfig::disabled(true);
        cfg.enabled = true;
        cfg.publishable_key = "pk_test_demo".to_owned();
        cfg.secret_key = "sk_test_demo".to_owned();
        cfg.webhook_secret = "whsec_test_demo".to_owned();

        let provider = StripePaymentProvider::new(cfg).expect("test keys valid in demo mode");
        assert!(provider.is_enabled());
        assert_eq!(provider.order_expiration_seconds(), 40 * 60);
    }

    #[test]
    fn bofip_emi_notice_never_claims_cash_register_exemption() {
        let provider = StripePaymentProvider::new(StripeConfig::disabled(true)).unwrap();
        let sections = provider.config_sections_with_metadata();
        assert_eq!(sections.len(), 1);
        let desc = sections[0].description.as_deref().unwrap_or("");
        assert!(desc.contains("BOI-TVA-DECLA-30-10-30-20260325"));
        assert!(desc.contains("Electronic Money Institution"));
        assert!(desc.contains("do NOT automatically qualify"));
        let localized = sections[0].i18n["fr-FR"].description.as_deref().unwrap();
        assert!(localized.contains("BOI-TVA-DECLA-30-10-30"));
        assert!(localized.contains("établissement de monnaie électronique"));
        assert!(localized.contains("ne vous dispensent donc pas automatiquement"));
    }

    #[test]
    fn hmac_signature_verification_accepts_valid_and_rejects_tampered_or_stale() {
        let secret = "whsec_unit_test_secret";
        let body = br#"{"id":"evt_1","type":"checkout.session.completed","data":{"object":{"id":"cs_1"}}}"#;
        let now = 1_750_000_000_i64;

        let valid_sig = sign_stripe_webhook_payload(secret, now - 10, body).unwrap();
        assert!(verify_stripe_signature(&valid_sig, body, secret, now).is_ok());

        // Rotation header with multiple v1 entries must succeed if any matches.
        let rotated = format!(
            "t={},v1=0000000000000000000000000000000000000000000000000000000000000000,{}",
            now - 10,
            valid_sig.split_once(',').unwrap().1
        );
        assert!(verify_stripe_signature(&rotated, body, secret, now).is_ok());

        // Tampered body rejected.
        let tampered_body = br#"{"id":"evt_1","type":"checkout.session.completed","data":{"object":{"id":"cs_2"}}}"#;
        assert!(verify_stripe_signature(&valid_sig, tampered_body, secret, now).is_err());

        // Stale timestamp (> 300s) rejected.
        let stale_sig = sign_stripe_webhook_payload(secret, now - 301, body).unwrap();
        assert!(verify_stripe_signature(&stale_sig, body, secret, now).is_err());
    }

    #[test]
    fn debug_format_redacts_stripe_secrets() {
        let mut cfg = StripeConfig::disabled(true);
        cfg.secret_key = "sk_test_super_secret_value".to_owned();
        cfg.webhook_secret = "whsec_super_secret_value".to_owned();
        let formatted = format!("{cfg:?}");
        assert!(!formatted.contains("sk_test_super_secret_value"));
        assert!(!formatted.contains("whsec_super_secret_value"));
        assert!(formatted.contains("[REDACTED]"));
    }

    #[test]
    fn validate_config_blocks_live_keys_and_invalid_expiry_at_save_time() {
        let provider = StripePaymentProvider::new(StripeConfig::disabled(true)).unwrap();
        let mut live_map = BTreeMap::new();
        live_map.insert("secret_key".to_owned(), json!("sk_live_blocked"));
        assert!(matches!(
            provider.validate_config(Scope::Global, &live_map),
            Err(GelyanError::Validation { code, .. }) if code == "stripe_live_key_in_demo_mode"
        ));

        let mut bad_expiry = BTreeMap::new();
        bad_expiry.insert("session_expiry_minutes".to_owned(), json!(450));
        assert!(matches!(
            provider.validate_config(Scope::Global, &bad_expiry),
            Err(GelyanError::Validation { code, .. }) if code == "invalid_stripe_config"
        ));
    }

    #[test]
    fn maps_idempotency_key_in_use_to_attempt_in_progress_not_mismatch() {
        let in_use = map_stripe_http_error(
            reqwest::StatusCode::CONFLICT,
            r#"{"error":{"type":"idempotency_error","code":"idempotency_key_in_use","message":"Concurrent request"}}"#,
            "create_checkout_session",
        );
        assert!(matches!(
            in_use,
            GelyanError::Conflict { code, .. } if code == "payment_attempt_in_progress"
        ));

        let mismatch = map_stripe_http_error(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"type":"idempotency_error","message":"Keys for idempotent requests can only be used with the same parameters"}}"#,
            "create_checkout_session",
        );
        assert!(matches!(
            mismatch,
            GelyanError::Conflict { code, .. } if code == "idempotency_mismatch"
        ));
    }

    #[test]
    fn webhook_parser_strips_pii_and_accepts_refund_created() {
        let body = br#"{
            "id": "evt_pii_1",
            "type": "checkout.session.completed",
            "data": {
                "object": {
                    "id": "cs_test_pii",
                    "payment_status": "paid",
                    "amount_total": 7990,
                    "currency": "eur",
                    "customer_email": "alice@example.com",
                    "customer_details": {
                        "email": "alice@example.com",
                        "name": "Alice Dupont",
                        "phone": "+33612345678",
                        "address": {"line1": "10 rue de la Paix"}
                    },
                    "metadata": {"attempt_number": "1"}
                }
            }
        }"#;
        let parsed = parse_stripe_webhook_event(body).unwrap();
        let serialized = parsed.raw_payload.to_string();
        assert!(!serialized.contains("alice@example.com"));
        assert!(!serialized.contains("Alice Dupont"));
        assert!(!serialized.contains("10 rue de la Paix"));
        assert!(serialized.contains("cs_test_pii"));

        let refund_body = br#"{
            "id": "evt_ref_created",
            "type": "refund.created",
            "data": { "object": { "id": "re_test_1", "status": "succeeded" } }
        }"#;
        let refund_evt = parse_stripe_webhook_event(refund_body).unwrap();
        assert!(matches!(
            refund_evt.kind,
            StripeWebhookEventKind::RefundUpdated { provider_refund_id, status }
                if provider_refund_id == "re_test_1" && status == "succeeded"
        ));
    }
}
