#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

//! Official Gelyan Chronopost Pickup shipping module (`gelyan-shipping-chronopost`, zero Axum).
//!
//! Implements `GelyanModule` + `ShippingCarrier` for one method, `pickup` (Chrono Relais):
//! - point search with `recherchePointChronopostInter` and lookup with
//!   `rechercheDetailPointChronopost`, on the fixed official HTTPS endpoint;
//! - weight-band pricing, 20 kg per parcel, mainland France and Corsica;
//! - the method disappears from checkout, without any error, when the account or the contract
//!   product is missing or refused by the carrier.
//!
//! This crate never calls a service that creates a shipment, a label or an invoice.

pub mod config;
pub mod shipping;
pub mod soap;

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use gelyan_ext::{
    CancelLabelRequest, CarrierErrorCategory, ConfigResolver, DeliveryMethodSummary, GelyanModule,
    LabelError, LabelFailureReason, LabelParty, LabelReadiness, LabelReadinessStatus, LabelRequest,
    LabelResult, LabelSettings, PickupCarrierStatus, PickupConnectionOutcome, PickupPoint,
    PickupPointSearch, PickupSearchProfile, ProfileSecret, RecordedSettings, ShippingCarrier,
    ShippingRateQuote, ShippingRateRequest, carrier_error, is_closed_for_coming_week,
};
use gelyan_shipping_support::{
    BoundedHttpFailure, Clock, MAX_CHRONOPOST_SOAP_ANSWER_BYTES, REQUEST_TIMEOUT, SoapReply,
    XmlPostRequest, build_http_client, build_loopback_http_client, demo_label_pdf,
    is_safe_parcel_number, origin_of, paris_date_of, paris_hour, post_soap, post_xml_bounded,
    sort_by_distance,
};
use gelyan_types::{
    ConfigSectionSchema, ConfigSectionSchemaWithMetadata, GelyanError, Money, Scope,
};
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

pub use config::{
    AccountNumber, AccountPassword, CHRONOPOST_CARRIER_CODE, CHRONOPOST_MODULE_ID,
    CONFIG_LABEL_FORMAT, CONFIG_LABEL_SENDER_CITY, CONFIG_LABEL_SENDER_COMPANY,
    CONFIG_LABEL_SENDER_COUNTRY_CODE, CONFIG_LABEL_SENDER_EMAIL, CONFIG_LABEL_SENDER_FIRST_NAME,
    CONFIG_LABEL_SENDER_LAST_NAME, CONFIG_LABEL_SENDER_PHONE, CONFIG_LABEL_SENDER_POSTCODE,
    CONFIG_LABEL_SENDER_STREET_LINE1, CONFIG_LABEL_SENDER_STREET_LINE2, ChronopostConfig,
    Credentials, LabelSenderConfig, LabelSenderState, METHOD_PICKUP, PointId, ProductCode,
    WeightBandRow, is_valid_chronopost_party,
};
pub use shipping::{
    CANCELLATION_LANGUAGE, CancelRequest, LabelSuccess, MAX_CHRONOPOST_WEIGHT_GRAMS,
    OFFICIAL_SHIPPING_ENDPOINT, OFFICIAL_TRACKING_ENDPOINT, SHIPPING_NAMESPACE, SOAP_ACTION,
    ShippingRequest, TRACKING_NAMESPACE, build_cancel_envelope, build_shipping_envelope,
    classify_label_http_status, parse_cancel_reply, parse_shipping_reply, weight_kg,
};
pub use soap::{OFFICIAL_ENDPOINT, Refusal, TEST_ORIGIN_ENV, parse_loopback_test_endpoint};

/// Public postcode of the Admin connection test (zero customer data).
const PROBE_POSTCODE: &str = "75001";
const PROBE_WEIGHT_GRAMS: i64 = 1_000;

/// How long a refusal by the carrier keeps the method out of checkout without a new attempt.
/// Saving other credentials or a successful connection test lifts it at once.
pub const REFUSAL_TTL: Duration = Duration::HOUR;
/// Same, when even the synthetic search is refused for an unknown reason. Shorter: the reason may
/// be a passing one.
pub const UNKNOWN_REFUSAL_TTL: Duration = Duration::minutes(10);
/// At most one synthetic search per account in this interval to confirm refusals seen by shoppers.
pub const CONFIRMATION_INTERVAL: Duration = Duration::MINUTE;
/// How long a search accepted with an account and its contract product proves that the product
/// may be used, for a point chosen without searching again. Same as the search cache.
pub const CONTRACT_PROOF_TTL: Duration = Duration::minutes(15);
const MAX_REMEMBERED_ACCOUNTS: usize = 64;

/// SHA-256 of one (account, password, product) combination: the memory never holds a secret.
type Fingerprint = [u8; 32];

#[derive(Default)]
struct RefusalMemory(Mutex<RefusalState>);

/// State of the last automatic synthetic search of one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
    /// Still running. Only the search holding this token may record its result.
    Running(u64),
    /// Finished, or overtaken by an Admin test: `true` when the carrier accepted the account.
    Done(bool),
}

#[derive(Default)]
struct RefusalState {
    refused: HashMap<Fingerprint, (Refusal, OffsetDateTime)>,
    /// Start of the last automatic synthetic search per account, and its state. An Admin test
    /// never resets it: the one-a-minute pace holds for automatic searches (P14C-014).
    checks: HashMap<Fingerprint, (OffsetDateTime, Check)>,
    /// Last time the carrier accepted a search sent with this account and product.
    accepted: HashMap<Fingerprint, OffsetDateTime>,
    next_token: u64,
}

/// What to do about a refusal seen by a shopper's request.
enum Confirmation {
    /// Run the synthetic search now, holding this token.
    Run(u64),
    /// One started less than a minute ago; `true` when the carrier accepted it.
    Recent(bool),
}

/// Insert one entry. When the map is full, expired entries go first, then only the oldest one:
/// a busy shop never forgets every other account at once (P14C-013).
fn insert_bounded<V>(
    map: &mut HashMap<Fingerprint, V>,
    key: Fingerprint,
    value: V,
    since: impl Fn(&V) -> OffsetDateTime,
    expired: impl Fn(&V) -> bool,
) {
    if map.len() >= MAX_REMEMBERED_ACCOUNTS && !map.contains_key(&key) {
        map.retain(|_, v| !expired(v));
        if map.len() >= MAX_REMEMBERED_ACCOUNTS
            && let Some(oldest) = map.iter().min_by_key(|(_, v)| since(v)).map(|(k, _)| *k)
        {
            map.remove(&oldest);
        }
    }
    map.insert(key, value);
}

fn refusal_ttl(refusal: Refusal) -> Duration {
    match refusal {
        Refusal::Rejected(_) => UNKNOWN_REFUSAL_TTL,
        _ => REFUSAL_TTL,
    }
}

impl RefusalState {
    /// Only a synthetic search decides whether the method is offered. A refusal is remembered, a
    /// success forgets it, an outage proves nothing.
    fn record(&mut self, key: Fingerprint, refusal: Option<Refusal>, now: OffsetDateTime) {
        match refusal {
            None => {
                self.refused.remove(&key);
                self.note_accepted(key, now);
            }
            Some(Refusal::Unavailable) => {}
            Some(refusal) => insert_bounded(
                &mut self.refused,
                key,
                (refusal, now),
                |(_, at)| *at,
                |(r, at)| now - *at >= refusal_ttl(*r),
            ),
        }
    }

    fn note_accepted(&mut self, key: Fingerprint, now: OffsetDateTime) {
        insert_bounded(
            &mut self.accepted,
            key,
            now,
            |at| *at,
            |at| now - *at >= CONTRACT_PROOF_TTL,
        );
    }

    fn set_check(
        &mut self,
        key: Fingerprint,
        at: OffsetDateTime,
        check: Check,
        now: OffsetDateTime,
    ) {
        insert_bounded(
            &mut self.checks,
            key,
            (at, check),
            |(at, _)| *at,
            |(at, _)| now - *at >= CONFIRMATION_INTERVAL,
        );
    }
}

impl RefusalMemory {
    fn get(&self, key: &Fingerprint, now: OffsetDateTime) -> Option<Refusal> {
        let state = self.0.lock().ok()?;
        let (refusal, at) = state.refused.get(key)?;
        (now - *at < refusal_ttl(*refusal)).then_some(*refusal)
    }

    /// Whether the carrier accepted a search with this account and product lately.
    fn contract_proven(&self, key: &Fingerprint, now: OffsetDateTime) -> bool {
        self.0.lock().is_ok_and(|state| {
            state
                .accepted
                .get(key)
                .is_some_and(|at| now - *at < CONTRACT_PROOF_TTL)
        })
    }

    /// A shopper's search was accepted: the account and its product work.
    fn note_accepted(&self, key: Fingerprint, now: OffsetDateTime) {
        if let Ok(mut state) = self.0.lock() {
            state.note_accepted(key, now);
        }
    }

    /// An Admin test has the last word: an automatic search still running can no longer change
    /// the decision, but the pace of automatic searches is kept.
    fn record_admin_test(&self, key: Fingerprint, refusal: Option<Refusal>, now: OffsetDateTime) {
        if let Ok(mut state) = self.0.lock() {
            state.record(key, refusal, now);
            if let Some((at, Check::Running(_))) = state.checks.get(&key).copied() {
                state.set_check(key, at, Check::Done(refusal.is_none()), now);
            }
        }
    }

    fn claim_confirmation(&self, key: Fingerprint, now: OffsetDateTime) -> Confirmation {
        let Ok(mut state) = self.0.lock() else {
            return Confirmation::Recent(false);
        };
        match state.checks.get(&key) {
            Some((at, check)) if now - *at < CONFIRMATION_INTERVAL => {
                Confirmation::Recent(*check == Check::Done(true))
            }
            _ => {
                state.next_token += 1;
                let token = state.next_token;
                state.set_check(key, now, Check::Running(token), now);
                Confirmation::Run(token)
            }
        }
    }

    /// Record a synthetic search, unless an Admin test overtook it or its entry was evicted.
    fn settle_confirmation(
        &self,
        key: Fingerprint,
        token: u64,
        refusal: Option<Refusal>,
        now: OffsetDateTime,
    ) {
        if let Ok(mut state) = self.0.lock()
            && let Some((at, Check::Running(running))) = state.checks.get(&key).copied()
            && running == token
        {
            state.record(key, refusal, now);
            state.set_check(key, at, Check::Done(refusal.is_none()), now);
        }
    }
}

/// Configuration complete enough to call the carrier for a shopper.
struct ReadyConfig {
    config: ChronopostConfig,
    credentials: Credentials,
    product_code: ProductCode,
    fingerprint: Fingerprint,
}

fn fingerprint(credentials: &Credentials, product_code: &ProductCode) -> Fingerprint {
    let mut hasher = Sha256::new();
    for part in [
        credentials.account.expose(),
        credentials.password.expose(),
        product_code.as_str(),
    ] {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher.finalize().into()
}

/// Official Chronopost Pickup carrier (`chronopost`).
#[derive(Clone)]
pub struct ChronopostCarrier {
    config: ChronopostConfig,
    config_resolver: Option<Arc<dyn ConfigResolver>>,
    http: reqwest::Client,
    /// `None` switches every carrier call off (demo mode without a local test origin).
    endpoint: Option<String>,
    clock: Clock,
    refusals: Arc<RefusalMemory>,
    /// Per-process key that turns an account fingerprint into a search-cache version.
    cache_versions: RandomState,
    /// Exact loopback origin when the local test mock is enabled (search + shipping + tracking).
    test_origin: Option<String>,
    /// Server-injected label credentials read from environment variables. Admin configuration
    /// secrets stay reserved for point search and are never used for labels (P1.4h).
    label_credentials: Option<LabelCredentials>,
    /// Demo mode without a loopback mock: synthetic label and no carrier network at all.
    demo_synthetic_labels: bool,
    /// Label operations are disabled for this runtime (preproduction without a loopback mock):
    /// readiness is unavailable and no shipping or cancellation call may be made.
    labels_disabled: bool,
}

/// Server-injected Chronopost label credentials. `Debug` never reveals a value.
#[derive(Clone, PartialEq, Eq)]
struct LabelCredentials {
    account_number: String,
    password: String,
}

impl std::fmt::Debug for LabelCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LabelCredentials")
            .field(
                "account_number_configured",
                &!self.account_number.trim().is_empty(),
            )
            .field("password_configured", &!self.password.trim().is_empty())
            .finish()
    }
}

/// State of the server-injected label credentials. There is intentionally no fallback to the
/// Admin configuration secrets: `credentials.account_number` / `credentials.password` belong to
/// the P1.4c point search only.
enum LabelCredentialsState {
    Missing,
    Invalid,
    Valid(Credentials),
}

/// Configuration of one scope, and whether a stored secret could not be decrypted.
struct Resolved {
    config: ChronopostConfig,
    unreadable_secret: bool,
    invalid_config: bool,
}

impl std::fmt::Debug for ChronopostCarrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronopostCarrier")
            .field("config", &self.config)
            .field("has_config_resolver", &self.config_resolver.is_some())
            .field("network_enabled", &self.endpoint.is_some())
            .field("loopback_test_origin", &self.test_origin.is_some())
            .field("label_credentials", &self.label_credentials)
            .field("demo_synthetic_labels", &self.demo_synthetic_labels)
            .field("labels_disabled", &self.labels_disabled)
            .finish_non_exhaustive()
    }
}

impl ChronopostCarrier {
    /// Construct a carrier targeting the fixed official HTTPS endpoint.
    pub fn new(config: ChronopostConfig) -> Result<Self, GelyanError> {
        config.validate()?;
        Ok(Self {
            config,
            config_resolver: None,
            http: build_http_client()?,
            endpoint: Some(OFFICIAL_ENDPOINT.to_owned()),
            clock: Arc::new(OffsetDateTime::now_utc),
            refusals: Arc::default(),
            cache_versions: RandomState::new(),
            test_origin: None,
            label_credentials: None,
            demo_synthetic_labels: false,
            labels_disabled: false,
        })
    }

    /// Construct with safe disabled defaults (awaiting the merchant's account in the Admin).
    pub fn with_defaults() -> Result<Self, GelyanError> {
        Self::new(ChronopostConfig::default())
    }

    /// Target a literal loopback address instead of the official endpoint (local tests only).
    pub fn with_loopback_test_origin(mut self, origin: &str) -> Result<Self, GelyanError> {
        let endpoint = parse_loopback_test_endpoint(origin)?;
        self.test_origin = origin_of(&endpoint);
        self.endpoint = Some(endpoint);
        self.http = build_loopback_http_client()?;
        Ok(self)
    }

    /// Switch every carrier call off. The public sources give no usable test account or test
    /// endpoint, so a demo shop without a local test origin must never reach the production service.
    #[must_use]
    pub fn with_network_disabled(mut self) -> Self {
        self.endpoint = None;
        self.test_origin = None;
        self
    }

    /// Inject the server-held label credentials (8-digit contract number, 6-digit password).
    ///
    /// These are read from environment variables by the server and are never taken from Admin
    /// configuration: the merchant module secrets remain reserved for point search.
    #[must_use]
    pub fn with_label_credentials(
        mut self,
        account_number: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.label_credentials = Some(LabelCredentials {
            account_number: account_number.into(),
            password: password.into(),
        });
        self
    }

    /// Enable demo-synthetic labels and disable every carrier network call (search, shipping and
    /// tracking) for this carrier. The label PDF is a shared « DÉMO » document and cancellation
    /// succeeds locally. The server enables it in demo mode without a loopback mock.
    #[must_use]
    pub fn with_demo_synthetic_labels(mut self) -> Self {
        self.demo_synthetic_labels = true;
        self.endpoint = None;
        self.test_origin = None;
        self
    }

    /// Disable label shipping and cancellation while keeping point search unchanged.
    ///
    /// The server uses it in preproduction without a loopback mock (P14H-012): a real Chronopost
    /// label could be billable, so label readiness is `Unavailable`, creation/cancellation fail
    /// before any network call and the carrier cancellation capability is not advertised.
    #[must_use]
    pub fn with_labels_disabled(mut self) -> Self {
        self.labels_disabled = true;
        self
    }

    /// Attach a live multi-scope [`ConfigResolver`].
    #[must_use]
    pub fn with_config_resolver(mut self, resolver: Arc<dyn ConfigResolver>) -> Self {
        self.config_resolver = Some(resolver);
        self
    }

    /// Override the clock for deterministic closure, shipping-date and refusal tests.
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    fn label_credentials_state(&self) -> LabelCredentialsState {
        let Some(credentials) = &self.label_credentials else {
            return LabelCredentialsState::Missing;
        };
        let account = credentials.account_number.trim();
        let password = credentials.password.trim();
        if account.is_empty() || password.is_empty() {
            return LabelCredentialsState::Missing;
        }
        match (
            AccountNumber::parse(account),
            AccountPassword::parse(password),
        ) {
            (Some(account), Some(password)) => {
                LabelCredentialsState::Valid(Credentials { account, password })
            }
            _ => LabelCredentialsState::Invalid,
        }
    }

    fn label_credentials_present(&self) -> bool {
        self.label_credentials.as_ref().is_some_and(|credentials| {
            !credentials.account_number.trim().is_empty() || !credentials.password.trim().is_empty()
        })
    }

    fn shipping_endpoint(&self) -> Option<String> {
        if let Some(origin) = &self.test_origin {
            return Some(format!("{origin}/shipping-cxf/ShippingServiceWS"));
        }
        self.endpoint
            .as_ref()
            .map(|_| OFFICIAL_SHIPPING_ENDPOINT.to_owned())
    }

    fn tracking_endpoint(&self) -> Option<String> {
        if let Some(origin) = &self.test_origin {
            return Some(format!("{origin}/tracking-cxf/TrackingServiceWS"));
        }
        self.endpoint
            .as_ref()
            .map(|_| OFFICIAL_TRACKING_ENDPOINT.to_owned())
    }

    /// Synthetic sender used only when a demo-synthetic label is requested without a configured
    /// sender. It is never sent to any carrier and never printed on the demo PDF.
    fn demo_sender() -> LabelParty {
        LabelParty {
            first_name: "Gelyan".to_owned(),
            last_name: "Démonstration".to_owned(),
            company: Some("Gelyan — démonstration".to_owned()),
            street_line1: "1 rue de la Démonstration".to_owned(),
            street_line2: None,
            postcode: "75001".to_owned(),
            city: "Paris".to_owned(),
            country_code: "FR".to_owned(),
            phone: None,
            email: None,
        }
    }

    fn demo_label_result(&self, request: &LabelRequest) -> Result<LabelResult, LabelError> {
        let parcel_number = format!("DEMO-{}", request.label_id.simple());
        let pdf = demo_label_pdf("Chronopost", &request.carrier_reference, &parcel_number)
            .map_err(|_| LabelError::Misconfigured {
                reason: LabelFailureReason::InvalidPdf,
            })?;
        Ok(LabelResult {
            parcel_number,
            pdf,
            format: request.format,
            carrier_reference: request.carrier_reference.clone(),
        })
    }

    /// Read the whole configuration of a scope in one consistent read (P14C-012). A secret that
    /// cannot be decrypted takes this method out of checkout, never the other delivery modes
    /// (P14C-004).
    async fn resolve_config(
        &self,
        _channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<Resolved, GelyanError> {
        let Some(resolver) = &self.config_resolver else {
            return Ok(Resolved {
                config: self.config.clone(),
                unreadable_secret: false,
                invalid_config: false,
            });
        };
        let profile = resolver
            .get_module_profile(
                Scope::Store(store_id),
                CHRONOPOST_MODULE_ID,
                &[config::CONFIG_ACCOUNT_NUMBER, config::CONFIG_PASSWORD],
            )
            .await?;
        let mut overrides = profile.values;
        let mut unreadable_secret = false;
        for (path, secret) in profile.secrets {
            match secret {
                ProfileSecret::Present(value) => {
                    overrides.insert(path, serde_json::Value::String(value));
                }
                ProfileSecret::Unreadable => unreadable_secret = true,
            }
        }
        let (config, invalid_config) = match self.config.apply_overrides(&overrides) {
            Ok(config) => (config, false),
            Err(_) => (
                // Invalid stored overrides disable the method instead of failing checkout.
                ChronopostConfig {
                    enabled: false,
                    ..self.config.clone()
                },
                true,
            ),
        };
        Ok(Resolved {
            config,
            unreadable_secret,
            invalid_config,
        })
    }

    /// Configuration usable for shoppers: enabled, readable, complete, network on, not refused
    /// lately.
    fn ready(&self, resolved: Resolved) -> Option<ReadyConfig> {
        let Resolved {
            config,
            unreadable_secret,
            invalid_config: _,
        } = resolved;
        if !config.enabled
            || unreadable_secret
            || self.endpoint.is_none()
            || self.demo_synthetic_labels
        {
            return None;
        }
        let credentials = config.valid_credentials()?;
        let product_code = config.product_code.clone()?;
        let fingerprint = fingerprint(&credentials, &product_code);
        if self.refusals.get(&fingerprint, (self.clock)()).is_some() {
            return None;
        }
        Some(ReadyConfig {
            config,
            credentials,
            product_code,
            fingerprint,
        })
    }

    async fn ready_for_scope(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<Option<ReadyConfig>, GelyanError> {
        Ok(self.ready(self.resolve_config(channel_id, store_id).await?))
    }

    /// Startup values the price history records: everything [`Self::recorded_config`] and
    /// [`Self::quotes_for`] read, credentials by presence only (review P14I-038).
    fn startup_record(&self) -> RecordedStartup {
        let c = &self.config;
        RecordedStartup {
            network: self.endpoint.is_some() && !self.demo_synthetic_labels,
            enabled: c.enabled,
            account_number: c.account_number.is_some(),
            password: c.password.is_some(),
            product_code: c.product_code.is_some(),
            allowed_countries: c.allowed_countries.clone(),
            free_shipping_threshold: c.free_shipping_threshold,
            max_weight_grams: c.max_weight_grams,
            max_results: c.max_results,
            weight_bands: c.weight_bands.clone(),
        }
    }

    /// Settings recorded for the price history, on top of the startup values recorded with them:
    /// `None` when none were recorded (the record cannot tell), `Some(None)` when the method could
    /// not be offered.
    fn recorded_config(
        settings: &RecordedSettings,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Option<Option<ChronopostConfig>> {
        let startup: RecordedStartup =
            serde_json::from_value(settings.startup(CHRONOPOST_MODULE_ID)?.clone()).ok()?;
        if !startup.network {
            return Some(None);
        }
        let base = ChronopostConfig {
            enabled: startup.enabled,
            allowed_countries: startup.allowed_countries.clone(),
            free_shipping_threshold: startup.free_shipping_threshold,
            max_weight_grams: startup.max_weight_grams,
            max_results: startup.max_results,
            weight_bands: startup.weight_bands.clone(),
            ..ChronopostConfig::default()
        };
        let Ok(config) = base.apply_overrides(&settings.values(
            CHRONOPOST_MODULE_ID,
            channel_id,
            Some(store_id),
        )) else {
            return Some(None);
        };
        let filled = |path: &str, startup: bool| {
            settings
                .is_set(CHRONOPOST_MODULE_ID, channel_id, Some(store_id), path)
                .unwrap_or(startup)
        };
        let complete = filled(config::CONFIG_ACCOUNT_NUMBER, startup.account_number)
            && filled(config::CONFIG_PASSWORD, startup.password)
            && filled(config::CONFIG_PRODUCT_CODE, startup.product_code);
        Some((config.enabled && complete).then_some(config))
    }

    fn quotes_for(
        &self,
        config: &ChronopostConfig,
        request: &ShippingRateRequest,
    ) -> Vec<ShippingRateQuote> {
        if !config.allows_country(&request.destination_country) {
            return Vec::new();
        }
        let Some((_, price)) =
            config.matching_band(&request.destination_country, request.total_weight_grams)
        else {
            return Vec::new();
        };
        let order_amount = if request.channel_tax_included {
            request.subtotal_incl_tax
        } else {
            request.subtotal_excl_tax
        };
        let is_free = config
            .free_shipping_threshold
            .is_some_and(|threshold| order_amount >= threshold);

        vec![ShippingRateQuote {
            carrier_code: CHRONOPOST_CARRIER_CODE.to_owned(),
            method_code: METHOD_PICKUP.to_owned(),
            carrier_title: self.title().to_owned(),
            method_title: config.title.clone(),
            description: Some("Retrait en relais Pickup Chronopost.".to_owned()),
            amount: Money::rounded(
                if is_free { Decimal::ZERO } else { price },
                request.currency,
                request.currency_minor_units,
            ),
            price_tax_included: request.channel_tax_included,
            // No source gives a delivery time for the merchant's contract (P14C-023).
            estimated_days_min: None,
            estimated_days_max: None,
            is_pickup_point: true,
            pickup_countries: config.eligible_countries(request.total_weight_grams),
        }]
    }

    fn today_paris(&self) -> time::Date {
        paris_date_of((self.clock)())
    }

    async fn call(&self, envelope: String, deadline: Instant) -> Result<SoapReply, Refusal> {
        if self.demo_synthetic_labels {
            return Err(Refusal::Unavailable);
        }
        let endpoint = self.endpoint.as_deref().ok_or(Refusal::Unavailable)?;
        post_soap(
            &self.http,
            endpoint,
            soap::SOAP_ACTION,
            envelope,
            deadline.saturating_duration_since(Instant::now()),
            soap::SERVICE_LABEL,
            // A SOAP fault arrives with an HTTP 500 or 403 and says who refused the request.
            true,
        )
        .await
        .map_err(|_| Refusal::Unavailable)
    }

    async fn search(
        &self,
        request: &soap::SearchRequest<'_>,
        deadline: Instant,
    ) -> Result<Vec<PickupPoint>, Refusal> {
        let envelope = request.envelope().map_err(|_| Refusal::Unavailable)?;
        let reply = self.call(envelope, deadline).await?;
        let points = soap::read_reply(
            &reply,
            self.today_paris(),
            soap::Operation::Search,
            request.city,
        );
        log_refusal(points.as_ref().err());
        points
    }

    /// Synthetic search: public postcode, 1 kg, no customer data.
    fn synthetic_request<'a>(
        &self,
        credentials: Option<&'a Credentials>,
        product_code: Option<&'a ProductCode>,
    ) -> soap::SearchRequest<'a> {
        soap::SearchRequest {
            credentials,
            product_code,
            postcode: PROBE_POSTCODE,
            city: None,
            country_code: "FR",
            weight_grams: PROBE_WEIGHT_GRAMS,
            shipping_date: self.today_paris(),
            max_points: 5,
        }
    }

    /// Run the synthetic search of this account on its own, with its own time limit, so a slow
    /// carrier or a shopper who leaves cannot cancel it. Waits for it until `deadline` only.
    /// `None` when it did not finish in time.
    async fn run_check(
        &self,
        ready: &ReadyConfig,
        token: u64,
        deadline: Instant,
    ) -> Option<Option<Refusal>> {
        let key = ready.fingerprint;
        let carrier = self.clone();
        let credentials = ready.credentials.clone();
        let product_code = ready.product_code.clone();
        let check = tokio::spawn(async move {
            let request = carrier.synthetic_request(Some(&credentials), Some(&product_code));
            let refusal = carrier
                .search(&request, Instant::now() + REQUEST_TIMEOUT)
                .await
                .err();
            let now = (carrier.clock)();
            carrier
                .refusals
                .settle_confirmation(key, token, refusal, now);
            refusal
        });
        tokio::time::timeout_at(deadline.into(), check)
            .await
            .ok()?
            .ok()
    }

    /// Decide what a refusal of a shopper's request means.
    ///
    /// The shopper controls the postcode, the city and the point id, and a firewall or an echoed
    /// text can make one request look like an account refusal. Only the synthetic search, which
    /// holds no shopper input, may withdraw the method for everybody.
    async fn confirm(&self, ready: &ReadyConfig, seen: Refusal, deadline: Instant) -> Refusal {
        if seen == Refusal::Unavailable {
            return seen;
        }
        let accepted = match self
            .refusals
            .claim_confirmation(ready.fingerprint, (self.clock)())
        {
            Confirmation::Recent(accepted) => accepted,
            Confirmation::Run(token) => match self.run_check(ready, token, deadline).await {
                Some(None) => true,
                // Confirmed: the method is withdrawn.
                Some(Some(refusal)) if refusal != Refusal::Unavailable => {
                    return Refusal::Credentials;
                }
                _ => false,
            },
        };
        match seen {
            // The account works: the carrier refused this request only.
            Refusal::Credentials | Refusal::Product if accepted => Refusal::Rejected(None),
            _ => seen,
        }
    }

    /// The detail lookup sends neither the contract product nor a weight: a point chosen
    /// without a search, or long after it, needs a recent search accepted with the current
    /// account and product (P14C-001).
    async fn prove_contract(&self, ready: &ReadyConfig, deadline: Instant) -> Result<(), Refusal> {
        let now = (self.clock)();
        if self.refusals.contract_proven(&ready.fingerprint, now) {
            return Ok(());
        }
        match self.refusals.claim_confirmation(ready.fingerprint, now) {
            Confirmation::Recent(true) => Ok(()),
            Confirmation::Recent(false) => Err(Refusal::Unavailable),
            Confirmation::Run(token) => match self.run_check(ready, token, deadline).await {
                Some(None) => Ok(()),
                Some(Some(Refusal::Unavailable)) | None => Err(Refusal::Unavailable),
                // This search is the confirmation itself: the method is withdrawn.
                Some(Some(refusal)) => Err(refusal),
            },
        }
    }

    /// One synthetic search described for the live diagnostic test: numbers only, never a text.
    pub async fn diagnose(&self) -> LiveDiagnostic {
        let credentials = self.config.valid_credentials();
        let request =
            self.synthetic_request(credentials.as_ref(), self.config.product_code.as_ref());
        let reply = match request.envelope() {
            Ok(envelope) => self.call(envelope, Instant::now() + REQUEST_TIMEOUT).await,
            Err(_) => Err(Refusal::Unavailable),
        };
        match reply {
            Ok(reply) => {
                let (is_soap, error_code, raw_max_weight) = soap::describe_reply(&reply);
                LiveDiagnostic {
                    http_status: Some(reply.status),
                    is_soap,
                    error_code,
                    raw_max_weight,
                    result: soap::read_reply(
                        &reply,
                        self.today_paris(),
                        soap::Operation::Search,
                        None,
                    )
                    .map(|points| points.len()),
                }
            }
            Err(refusal) => LiveDiagnostic {
                http_status: None,
                is_soap: false,
                error_code: None,
                raw_max_weight: None,
                result: Err(refusal),
            },
        }
    }
}

/// What the real service answered. `http_status` is `None` without any usable HTTP answer, and
/// `is_soap` is `false` for an answer in another format or encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveDiagnostic {
    pub http_status: Option<u16>,
    pub is_soap: bool,
    pub error_code: Option<i32>,
    /// `poidsMaxi` of the first point as sent, before Gelyan reads a unit into it.
    pub raw_max_weight: Option<i64>,
    /// Number of usable points, or how Gelyan classifies the refusal.
    pub result: Result<usize, Refusal>,
}

/// The only trace of a carrier refusal: its kind and number, never its text.
fn log_refusal(refusal: Option<&Refusal>) {
    match refusal {
        Some(Refusal::Credentials) => tracing::warn!("chronopost refused the account"),
        Some(Refusal::Product) => tracing::warn!("chronopost refused the contract product"),
        Some(Refusal::Rejected(code)) => {
            tracing::warn!(error_code = ?code, "chronopost refused the request");
        }
        Some(Refusal::Unavailable) => tracing::warn!("chronopost answer unusable"),
        None => {}
    }
}

impl GelyanModule for ChronopostCarrier {
    fn id(&self) -> &'static str {
        CHRONOPOST_MODULE_ID
    }

    fn name(&self) -> &'static str {
        "Chronopost"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn config_sections(&self) -> Vec<ConfigSectionSchema> {
        vec![config::config_section_schema_with_defaults(&self.config).into()]
    }

    fn config_sections_with_metadata(&self) -> Vec<ConfigSectionSchemaWithMetadata> {
        vec![config::config_section_schema_with_defaults(&self.config)]
    }

    fn validate_config(
        &self,
        _scope: Scope,
        merged_explicit: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), GelyanError> {
        self.config.apply_overrides(merged_explicit).map(|_| ())
    }
}

#[async_trait]
impl ShippingCarrier for ChronopostCarrier {
    fn code(&self) -> &'static str {
        CHRONOPOST_CARRIER_CODE
    }

    fn title(&self) -> &'static str {
        "Chronopost"
    }

    fn supports_pickup_points(&self) -> bool {
        true
    }

    fn method_supports_pickup_points(&self, method_code: &str) -> bool {
        method_code == METHOD_PICKUP
    }

    async fn is_enabled_for_scope(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<bool, GelyanError> {
        Ok(self.ready_for_scope(channel_id, store_id).await?.is_some())
    }

    async fn delivery_methods(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<Vec<DeliveryMethodSummary>, GelyanError> {
        let Some(ReadyConfig { config, .. }) = self.ready_for_scope(channel_id, store_id).await?
        else {
            return Ok(Vec::new());
        };
        if !config.is_complete() {
            return Ok(Vec::new());
        }
        Ok(vec![DeliveryMethodSummary {
            title: config.title.clone(),
            countries: config.eligible_countries(0),
        }])
    }

    async fn quote_rates(
        &self,
        request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        if request.item_count == 0 || request.total_weight_grams <= 0 {
            return Ok(Vec::new());
        }
        let Some(ReadyConfig { config, .. }) = self
            .ready_for_scope(request.channel_id, request.store_id)
            .await?
        else {
            return Ok(Vec::new());
        };
        Ok(self.quotes_for(&config, request))
    }

    fn recorded_defaults(&self) -> Option<(&'static str, serde_json::Value)> {
        serde_json::to_value(self.startup_record())
            .ok()
            .map(|values| (CHRONOPOST_MODULE_ID, values))
    }

    fn quote_rates_in_record(
        &self,
        settings: &RecordedSettings,
        request: &ShippingRateRequest,
    ) -> Option<Vec<ShippingRateQuote>> {
        if request.item_count == 0 || request.total_weight_grams <= 0 {
            return Some(Vec::new());
        }
        Some(
            Self::recorded_config(settings, request.channel_id, request.store_id)?
                .map(|config| self.quotes_for(&config, request))
                .unwrap_or_default(),
        )
    }

    fn destination_key_in_record(
        &self,
        settings: &RecordedSettings,
        channel_id: Uuid,
        store_id: Uuid,
        country_code: &str,
        _is_eu_vat_territory: bool,
    ) -> String {
        let Some(config) = Self::recorded_config(settings, channel_id, store_id) else {
            // Unknown conditions: the country stays a market of its own.
            return format!("?{country_code}");
        };
        config
            .filter(|config| config.allows_country(country_code))
            .map(|config| {
                config
                    .weight_bands
                    .iter()
                    .filter(|band| band.country_code.trim().eq_ignore_ascii_case(country_code))
                    .map(|band| format!("{}:{};", band.up_to_grams, band.price))
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn search_pickup_points(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
        search: &PickupPointSearch,
    ) -> Result<Vec<PickupPoint>, GelyanError> {
        let Some(ready) = self.ready_for_scope(channel_id, store_id).await? else {
            return Err(carrier_error(CarrierErrorCategory::Misconfigured));
        };
        let country = search.country_code.trim().to_ascii_uppercase();
        if search.method_code != METHOD_PICKUP || !ready.config.allows_country(&country) {
            return Err(carrier_error(CarrierErrorCategory::Rejected));
        }
        let cap = ready.config.weight_cap_grams();
        let weight = search.total_weight_grams;
        let postcode = search.postcode.trim();
        if weight < 0 || weight > cap || !soap::is_served_postcode(&country, postcode) {
            return Ok(Vec::new());
        }
        if search
            .city
            .as_deref()
            .is_some_and(|city| !soap::is_plain_text(city))
        {
            return Err(carrier_error(CarrierErrorCategory::Rejected));
        }
        let max_points = search
            .max_results
            .min(ready.config.max_results)
            .clamp(1, 20);

        let today = self.today_paris();
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let request = soap::SearchRequest {
            credentials: Some(&ready.credentials),
            product_code: Some(&ready.product_code),
            postcode,
            city: search.city.as_deref(),
            country_code: &country,
            weight_grams: weight,
            shipping_date: today,
            max_points,
        };
        let mut points = match self.search(&request, deadline).await {
            Ok(points) => {
                self.refusals
                    .note_accepted(ready.fingerprint, (self.clock)());
                points
            }
            Err(seen) => {
                let refusal = self.confirm(&ready, seen, deadline).await;
                return Err(carrier_error(refusal.category()));
            }
        };

        points.retain(|pt| pt.country_code == country);
        for pt in &mut points {
            pt.max_weight_grams = Some(pt.max_weight_grams.map_or(cap, |w| w.min(cap)));
        }
        points.retain(|pt| {
            pt.max_weight_grams.is_none_or(|max| weight <= max)
                && !is_closed_for_coming_week(&pt.closures, today)
        });
        sort_by_distance(&mut points);
        points.truncate(usize::from(max_points));
        Ok(points)
    }

    async fn get_pickup_point(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
        method_code: &str,
        country_code: &str,
        id: &str,
        total_weight_grams: i64,
    ) -> Result<Option<PickupPoint>, GelyanError> {
        let Some(ready) = self.ready_for_scope(channel_id, store_id).await? else {
            return Err(carrier_error(CarrierErrorCategory::Misconfigured));
        };
        let country = country_code.trim().to_ascii_uppercase();
        let cap = ready.config.weight_cap_grams();
        let Some(id) = PointId::parse(id) else {
            return Ok(None);
        };
        if method_code != METHOD_PICKUP
            || !ready.config.allows_country(&country)
            || total_weight_grams < 0
            || total_weight_grams > cap
        {
            return Ok(None);
        }

        let envelope = soap::detail_envelope(&ready.credentials, &id)?;
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let found = match self.call(envelope, deadline).await {
            Ok(reply) => soap::read_reply(
                &reply,
                self.today_paris(),
                soap::Operation::Detail,
                Some(id.as_str()),
            ),
            Err(refusal) => Err(refusal),
        };
        log_refusal(found.as_ref().err());
        let points = match found {
            Ok(points) => points,
            // An unknown or removed point is an ordinary refusal: nothing to confirm.
            Err(refusal @ Refusal::Rejected(_)) => {
                return Err(carrier_error(refusal.category()));
            }
            Err(seen) => {
                let refusal = self.confirm(&ready, seen, deadline).await;
                return Err(carrier_error(refusal.category()));
            }
        };
        let Some(mut point) = points
            .into_iter()
            .find(|pt| pt.id == id.as_str() && pt.country_code == country)
        else {
            return Ok(None);
        };

        if let Some(capacity) = point.max_weight_grams {
            // The published capacity proves the weight; the product still needs its proof.
            if let Err(refusal) = self.prove_contract(&ready, deadline).await {
                return Err(carrier_error(refusal.category()));
            }
            point.max_weight_grams = Some(capacity.min(cap));
            return Ok((total_weight_grams <= capacity.min(cap)).then_some(point));
        }

        // Unknown capacity: only a search sent with this weight and this product proves that
        // the point takes the parcel (P14C-002). It holds no shopper text.
        let request = soap::SearchRequest {
            credentials: Some(&ready.credentials),
            product_code: Some(&ready.product_code),
            postcode: &point.postcode,
            city: Some(&point.city),
            country_code: &country,
            weight_grams: total_weight_grams,
            shipping_date: self.today_paris(),
            max_points: config::MAX_ALLOWED_RESULTS,
        };
        match self.search(&request, deadline).await {
            Ok(nearby) => {
                self.refusals
                    .note_accepted(ready.fingerprint, (self.clock)());
                if !nearby.iter().any(|pt| pt.id == id.as_str()) {
                    return Ok(None);
                }
            }
            Err(seen) => {
                let refusal = self.confirm(&ready, seen, deadline).await;
                return Err(carrier_error(refusal.category()));
            }
        }
        // The search proved this weight only. The merchant's limit bounds any other one, which
        // is checked again by the carrier before an order.
        point.max_weight_grams = Some(cap);
        Ok(Some(point))
    }

    /// The exact weight: Chronopost publishes no capacity tiers, and a rounded weight could hide
    /// a point that takes the real parcel (P14C-010).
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

    async fn pickup_eligible_countries(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
        method_code: &str,
        total_weight_grams: i64,
    ) -> Result<Vec<String>, GelyanError> {
        if method_code != METHOD_PICKUP {
            return Ok(Vec::new());
        }
        Ok(self
            .ready_for_scope(channel_id, store_id)
            .await?
            .map(|ready| ready.config.eligible_countries(total_weight_grams))
            .unwrap_or_default())
    }

    /// One configuration read for the whole search (P14C-022). The cache version follows the
    /// account and the contract product (P14C-001).
    async fn pickup_search_profile(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
        method_code: &str,
        _country_code: &str,
        total_weight_grams: i64,
    ) -> Result<PickupSearchProfile, GelyanError> {
        let ready = self.ready_for_scope(channel_id, store_id).await?;
        Ok(match ready {
            Some(ready) if method_code == METHOD_PICKUP => PickupSearchProfile {
                enabled: true,
                eligible_countries: ready.config.eligible_countries(total_weight_grams),
                weight_band_grams: total_weight_grams,
                max_results: ready
                    .config
                    .max_results
                    .clamp(1, config::MAX_ALLOWED_RESULTS),
                config_version: Some(self.cache_versions.hash_one(ready.fingerprint)),
            },
            other => PickupSearchProfile {
                enabled: other.is_some(),
                eligible_countries: Vec::new(),
                weight_band_grams: total_weight_grams,
                max_results: 1,
                config_version: None,
            },
        })
    }

    fn pickup_config_module_id(&self) -> Option<&'static str> {
        Some(CHRONOPOST_MODULE_ID)
    }

    async fn pickup_max_results(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<u8, GelyanError> {
        let config = self.resolve_config(channel_id, store_id).await?.config;
        Ok(config.max_results.clamp(1, config::MAX_ALLOWED_RESULTS))
    }

    async fn pickup_connection_status(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> PickupCarrierStatus {
        let Ok(Resolved {
            config,
            unreadable_secret,
            invalid_config: _,
        }) = self.resolve_config(channel_id, store_id).await
        else {
            return PickupCarrierStatus::Unavailable;
        };
        if !config.enabled {
            return PickupCarrierStatus::Disabled;
        }
        if unreadable_secret {
            return PickupCarrierStatus::Unavailable;
        }
        if self.demo_synthetic_labels {
            return PickupCarrierStatus::NetworkDisabled;
        }
        if self.endpoint.is_none() {
            return PickupCarrierStatus::NetworkDisabled;
        }
        if config.account_number.is_none() || config.password.is_none() {
            return PickupCarrierStatus::MissingCredentials;
        }
        let Some(credentials) = config.valid_credentials() else {
            return PickupCarrierStatus::InvalidCredentials;
        };
        let Some(product_code) = &config.product_code else {
            return PickupCarrierStatus::MissingProductCode;
        };
        match self
            .refusals
            .get(&fingerprint(&credentials, product_code), (self.clock)())
        {
            Some(Refusal::Product) => PickupCarrierStatus::ProductCodeRefused,
            Some(Refusal::Rejected(_)) => PickupCarrierStatus::RequestRefused,
            Some(_) => PickupCarrierStatus::CredentialsRefused,
            None => PickupCarrierStatus::Ready,
        }
    }

    /// The test also runs after a refusal (to retry at once) and without an account, where it
    /// tells whether the service answers without one.
    fn can_test_pickup_connection(&self, status: PickupCarrierStatus) -> bool {
        matches!(
            status,
            PickupCarrierStatus::Ready
                | PickupCarrierStatus::MissingCredentials
                | PickupCarrierStatus::CredentialsRefused
                | PickupCarrierStatus::ProductCodeRefused
                | PickupCarrierStatus::RequestRefused
        )
    }

    async fn test_pickup_connection(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<PickupConnectionOutcome, GelyanError> {
        if self.endpoint.is_none() || self.demo_synthetic_labels {
            return Ok(PickupConnectionOutcome::NetworkDisabled);
        }
        let Resolved {
            config,
            unreadable_secret,
            invalid_config: _,
        } = self.resolve_config(channel_id, store_id).await?;
        let credentials = config.valid_credentials();
        let has_stored_credentials = config.account_number.is_some() && config.password.is_some();
        if unreadable_secret || (has_stored_credentials && credentials.is_none()) {
            return Err(carrier_error(CarrierErrorCategory::Misconfigured));
        }
        let found = self
            .search(
                &self.synthetic_request(credentials.as_ref(), config.product_code.as_ref()),
                Instant::now() + REQUEST_TIMEOUT,
            )
            .await;
        if let (Some(credentials), Some(product_code)) = (&credentials, &config.product_code) {
            let key = fingerprint(credentials, product_code);
            self.refusals
                .record_admin_test(key, found.as_ref().err().copied(), (self.clock)());
        }
        Ok(match (found, credentials.is_some()) {
            (Ok(points), true) => PickupConnectionOutcome::Ready {
                points_found: points.len(),
            },
            (Ok(points), false) => PickupConnectionOutcome::ReachableWithoutAccount {
                points_found: points.len(),
            },
            (Err(Refusal::Credentials), true) => PickupConnectionOutcome::CredentialsRefused,
            (Err(Refusal::Credentials), false) => PickupConnectionOutcome::AccountRequired,
            (Err(Refusal::Product), _) => PickupConnectionOutcome::ProductCodeRefused,
            (Err(Refusal::Rejected(reason_code)), _) => {
                PickupConnectionOutcome::Rejected { reason_code }
            }
            (Err(Refusal::Unavailable), _) => PickupConnectionOutcome::Unavailable,
        })
    }

    fn supports_labels(&self) -> bool {
        true
    }

    async fn label_readiness(&self, channel_id: Uuid, store_id: Uuid) -> LabelReadiness {
        let credentials_present = self.label_credentials_present();
        let unavailable = |format: Option<gelyan_ext::LabelFormat>,
                           product_code_configured: bool,
                           sender_configured: bool| LabelReadiness {
            status: LabelReadinessStatus::Unavailable,
            format,
            product_code_configured,
            credentials_present,
            sender_configured,
        };
        let Resolved {
            config,
            unreadable_secret: _,
            invalid_config,
        } = match self.resolve_config(channel_id, store_id).await {
            Ok(resolved) => resolved,
            Err(_) => return unavailable(None, false, false),
        };
        if invalid_config {
            return unavailable(None, false, false);
        }
        let format = Some(config.label_format);
        let sender_state = config.label_sender_state();
        let sender_configured = matches!(sender_state, LabelSenderState::Complete(_));
        let product_code_configured = config.product_code.is_some();
        if self.labels_disabled {
            return unavailable(format, product_code_configured, sender_configured);
        }
        if self.demo_synthetic_labels {
            return LabelReadiness {
                status: LabelReadinessStatus::Demo,
                format,
                product_code_configured,
                credentials_present,
                sender_configured,
            };
        }
        if self.shipping_endpoint().is_none() {
            return unavailable(format, product_code_configured, sender_configured);
        }
        let credentials_status = match self.label_credentials_state() {
            LabelCredentialsState::Valid(_) => None,
            LabelCredentialsState::Missing => Some(LabelReadinessStatus::MissingCredentials),
            LabelCredentialsState::Invalid => Some(LabelReadinessStatus::InvalidCredentials),
        };
        if let Some(status) = credentials_status {
            return LabelReadiness {
                status,
                format,
                product_code_configured,
                credentials_present,
                sender_configured,
            };
        }
        if !product_code_configured {
            return LabelReadiness {
                status: LabelReadinessStatus::MissingProductCode,
                format,
                product_code_configured,
                credentials_present,
                sender_configured,
            };
        }
        let status = match sender_state {
            LabelSenderState::Complete(_) => LabelReadinessStatus::Ready,
            LabelSenderState::Missing => LabelReadinessStatus::MissingSender,
            LabelSenderState::Invalid => LabelReadinessStatus::InvalidSender,
        };
        LabelReadiness {
            status,
            format,
            product_code_configured,
            credentials_present,
            sender_configured,
        }
    }

    async fn label_settings(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<LabelSettings, LabelError> {
        if self.labels_disabled {
            return Err(LabelError::Misconfigured {
                reason: LabelFailureReason::InvalidRequest,
            });
        }
        let Resolved {
            config,
            unreadable_secret: _,
            invalid_config,
        } = self
            .resolve_config(channel_id, store_id)
            .await
            .map_err(|_| LabelError::Misconfigured {
                reason: LabelFailureReason::Unknown,
            })?;
        if invalid_config {
            return Err(LabelError::Misconfigured {
                reason: LabelFailureReason::InvalidRequest,
            });
        }
        let sender = match config.label_sender_state() {
            LabelSenderState::Complete(party) => *party,
            LabelSenderState::Missing | LabelSenderState::Invalid if self.demo_synthetic_labels => {
                Self::demo_sender()
            }
            LabelSenderState::Missing | LabelSenderState::Invalid => {
                return Err(LabelError::Misconfigured {
                    reason: LabelFailureReason::InvalidSender,
                });
            }
        };
        Ok(LabelSettings {
            format: config.label_format,
            sender,
        })
    }

    async fn create_label(&self, request: &LabelRequest) -> Result<LabelResult, LabelError> {
        if self.labels_disabled {
            return Err(LabelError::Misconfigured {
                reason: LabelFailureReason::InvalidRequest,
            });
        }
        if self.demo_synthetic_labels {
            return self.demo_label_result(request);
        }
        if request.method_code != METHOD_PICKUP {
            return Err(LabelError::Rejected {
                reason: LabelFailureReason::InvalidRequest,
            });
        }
        let Resolved {
            config,
            unreadable_secret: _,
            invalid_config,
        } = self
            .resolve_config(request.channel_id, request.store_id)
            .await
            .map_err(|_| LabelError::UnavailableBeforeSend)?;
        if invalid_config {
            return Err(LabelError::Misconfigured {
                reason: LabelFailureReason::InvalidRequest,
            });
        }
        let credentials = match self.label_credentials_state() {
            LabelCredentialsState::Valid(credentials) => credentials,
            LabelCredentialsState::Missing | LabelCredentialsState::Invalid => {
                return Err(LabelError::Misconfigured {
                    reason: LabelFailureReason::CredentialsRefused,
                });
            }
        };
        let Some(product_code) = config.product_code.as_ref() else {
            return Err(LabelError::Misconfigured {
                reason: LabelFailureReason::ProductRefused,
            });
        };
        let Some(endpoint) = self.shipping_endpoint() else {
            return Err(LabelError::UnavailableBeforeSend);
        };
        let Some(pickup_point) = request.pickup_point.as_ref() else {
            return Err(LabelError::Rejected {
                reason: LabelFailureReason::PickupPointUnknown,
            });
        };
        let envelope = build_shipping_envelope(&ShippingRequest {
            credentials: &credentials,
            product_code,
            carrier_reference: &request.carrier_reference,
            weight_grams: request.weight_grams,
            ship_hour: paris_hour((self.clock)()),
            sender: &request.sender,
            recipient: &request.recipient,
            pickup_point_id: &pickup_point.point_id,
        })?;
        let reply = post_xml_bounded(
            &self.http,
            XmlPostRequest {
                endpoint: &endpoint,
                body: envelope,
                timeout: REQUEST_TIMEOUT,
                max_bytes: MAX_CHRONOPOST_SOAP_ANSWER_BYTES,
                service: "chronopost ShippingServiceWS",
                soap_action: Some(SOAP_ACTION),
                // CXF reports SOAP faults (invalid account, product or server failure) with HTTP
                // 500 or 403: the fault text is the only way to tell a client refusal from an
                // outage, so the error body must be read.
                read_error_body: true,
            },
        )
        .await
        .map_err(map_label_post_failure)?;
        let success = parse_shipping_reply(reply.status, &reply.body)?;
        Ok(LabelResult {
            parcel_number: success.skybill_number,
            pdf: success.pdf,
            format: request.format,
            carrier_reference: request.carrier_reference.clone(),
        })
    }

    fn supports_label_cancellation(&self) -> bool {
        !self.labels_disabled
    }

    async fn cancel_label(&self, request: &CancelLabelRequest) -> Result<(), LabelError> {
        if self.labels_disabled {
            return Err(LabelError::Misconfigured {
                reason: LabelFailureReason::InvalidRequest,
            });
        }
        if self.demo_synthetic_labels {
            // A synthetic demo label never exists at the carrier: cancel locally without network.
            return Ok(());
        }
        let credentials = match self.label_credentials_state() {
            LabelCredentialsState::Valid(credentials) => credentials,
            LabelCredentialsState::Missing | LabelCredentialsState::Invalid => {
                return Err(LabelError::Misconfigured {
                    reason: LabelFailureReason::CredentialsRefused,
                });
            }
        };
        let Some(endpoint) = self.tracking_endpoint() else {
            return Err(LabelError::UnavailableBeforeSend);
        };
        let envelope = build_cancel_envelope(&CancelRequest {
            credentials: &credentials,
            skybill_number: &request.parcel_number,
        })?;
        let reply = post_xml_bounded(
            &self.http,
            XmlPostRequest {
                endpoint: &endpoint,
                body: envelope,
                timeout: REQUEST_TIMEOUT,
                max_bytes: MAX_CHRONOPOST_SOAP_ANSWER_BYTES,
                service: "chronopost TrackingServiceWS",
                soap_action: Some(SOAP_ACTION),
                read_error_body: true,
            },
        )
        .await
        .map_err(map_label_post_failure)?;
        parse_cancel_reply(reply.status, &reply.body)
    }

    fn label_tracking_url(&self, parcel_number: &str) -> Option<String> {
        is_safe_parcel_number(parcel_number).then(|| {
            format!("https://www.chronopost.fr/tracking-no-cms/suivi-page?listeNumerosLT={parcel_number}")
        })
    }

    fn label_portal_url(&self) -> Option<&'static str> {
        Some("https://www.chronopost.fr/")
    }
}

fn map_label_post_failure(failure: BoundedHttpFailure) -> LabelError {
    match failure {
        BoundedHttpFailure::BeforeSend | BoundedHttpFailure::Refused => {
            LabelError::UnavailableBeforeSend
        }
        BoundedHttpFailure::Ambiguous => LabelError::Uncertain {
            reason: LabelFailureReason::CarrierUnavailable,
        },
    }
}

/// Startup values of the carrier as the price history records them: no credential, only whether
/// each one was filled in (review P14I-038).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct RecordedStartup {
    /// Live quotes were possible: a network endpoint without synthetic demo labels.
    network: bool,
    enabled: bool,
    account_number: bool,
    password: bool,
    product_code: bool,
    allowed_countries: Vec<String>,
    free_shipping_threshold: Option<Decimal>,
    max_weight_grams: i64,
    max_results: u8,
    weight_bands: Vec<config::WeightBandRow>,
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod label_tests;
