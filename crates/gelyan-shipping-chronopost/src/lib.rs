#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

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
pub mod soap;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use gelyan_ext::{
    CarrierErrorCategory, ConfigResolver, GelyanModule, PickupCarrierStatus,
    PickupConnectionOutcome, PickupPoint, PickupPointSearch, ShippingCarrier, ShippingRateQuote,
    ShippingRateRequest, carrier_error, is_closed_for_coming_week,
};
use gelyan_shipping_support::{
    Clock, REQUEST_TIMEOUT, SoapReply, build_http_client, build_loopback_http_client,
    paris_date_of, post_soap, sort_by_distance,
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
    ChronopostConfig, Credentials, METHOD_PICKUP, PointId, ProductCode, WeightBandRow,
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
const MAX_REMEMBERED_REFUSALS: usize = 64;

/// SHA-256 of one (account, password, product) combination: the memory never holds a secret.
type Fingerprint = [u8; 32];

#[derive(Default)]
struct RefusalMemory(Mutex<RefusalState>);

#[derive(Default)]
struct RefusalState {
    refused: HashMap<Fingerprint, (Refusal, OffsetDateTime)>,
    /// Last synthetic search a shopper's refusal caused per account, and whether the carrier
    /// accepted it (`false` while it runs).
    confirmations: HashMap<Fingerprint, (OffsetDateTime, bool)>,
    /// Finished Admin tests per account: a confirmation started before one of them is outdated.
    admin_tests: HashMap<Fingerprint, u64>,
}

/// What to do about a refusal seen by a shopper's request.
enum Confirmation {
    /// Run the synthetic search now. Holds the number of Admin tests finished so far for the
    /// account.
    Run(u64),
    /// One started less than a minute ago; `true` when the carrier accepted it.
    Recent(bool),
}

fn insert_bounded<V>(map: &mut HashMap<Fingerprint, V>, key: Fingerprint, value: V) {
    if map.len() >= MAX_REMEMBERED_REFUSALS && !map.contains_key(&key) {
        map.clear();
    }
    map.insert(key, value);
}

impl RefusalState {
    /// Only a synthetic search decides whether the method is offered. A refusal is remembered, a
    /// success forgets it, an outage proves nothing.
    fn record(&mut self, key: Fingerprint, refusal: Option<Refusal>, now: OffsetDateTime) {
        match refusal {
            None => {
                self.refused.remove(&key);
            }
            Some(Refusal::Unavailable) => {}
            Some(refusal) => insert_bounded(&mut self.refused, key, (refusal, now)),
        }
    }
}

impl RefusalMemory {
    fn get(&self, key: &Fingerprint, now: OffsetDateTime) -> Option<Refusal> {
        let state = self.0.lock().ok()?;
        let (refusal, at) = state.refused.get(key)?;
        let ttl = match refusal {
            Refusal::Rejected(_) => UNKNOWN_REFUSAL_TTL,
            _ => REFUSAL_TTL,
        };
        (now - *at < ttl).then_some(*refusal)
    }

    /// An Admin test has the last word: it starts the confirmations afresh.
    fn record_admin_test(&self, key: Fingerprint, refusal: Option<Refusal>, now: OffsetDateTime) {
        if let Ok(mut state) = self.0.lock() {
            state.record(key, refusal, now);
            state.confirmations.remove(&key);
            let tests = state.admin_tests.get(&key).copied().unwrap_or(0) + 1;
            insert_bounded(&mut state.admin_tests, key, tests);
        }
    }

    fn claim_confirmation(&self, key: Fingerprint, now: OffsetDateTime) -> Confirmation {
        let Ok(mut state) = self.0.lock() else {
            return Confirmation::Recent(false);
        };
        match state.confirmations.get(&key) {
            Some((at, accepted)) if now - *at < CONFIRMATION_INTERVAL => {
                Confirmation::Recent(*accepted)
            }
            _ => {
                insert_bounded(&mut state.confirmations, key, (now, false));
                Confirmation::Run(state.admin_tests.get(&key).copied().unwrap_or(0))
            }
        }
    }

    /// Record a confirmation, unless an Admin test finished while it was running.
    fn settle_confirmation(
        &self,
        key: Fingerprint,
        started_after: u64,
        refusal: Option<Refusal>,
        now: OffsetDateTime,
    ) {
        if let Ok(mut state) = self.0.lock()
            && state.admin_tests.get(&key).copied().unwrap_or(0) == started_after
        {
            state.record(key, refusal, now);
            insert_bounded(&mut state.confirmations, key, (now, refusal.is_none()));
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
}

impl std::fmt::Debug for ChronopostCarrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronopostCarrier")
            .field("config", &self.config)
            .field("has_config_resolver", &self.config_resolver.is_some())
            .field("network_enabled", &self.endpoint.is_some())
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
        })
    }

    /// Construct with safe disabled defaults (awaiting the merchant's account in the Admin).
    pub fn with_defaults() -> Result<Self, GelyanError> {
        Self::new(ChronopostConfig::default())
    }

    /// Target a literal loopback address instead of the official endpoint (local tests only).
    pub fn with_loopback_test_origin(mut self, origin: &str) -> Result<Self, GelyanError> {
        self.endpoint = Some(parse_loopback_test_endpoint(origin)?);
        self.http = build_loopback_http_client()?;
        Ok(self)
    }

    /// Switch every carrier call off. The public sources give no usable test account or test
    /// endpoint, so a demo shop without a local test origin must never reach the production service.
    #[must_use]
    pub fn with_network_disabled(mut self) -> Self {
        self.endpoint = None;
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

    async fn resolve_config(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<ChronopostConfig, GelyanError> {
        let Some(resolver) = &self.config_resolver else {
            return Ok(self.config.clone());
        };
        let mut overrides = resolver
            .get_module_values(Scope::Store(store_id), CHRONOPOST_MODULE_ID)
            .await?;
        for path in [config::CONFIG_ACCOUNT_NUMBER, config::CONFIG_PASSWORD] {
            for scope in [Scope::Store(store_id), Scope::Channel(channel_id)] {
                if let Some(secret) = resolver
                    .get_secret(scope, CHRONOPOST_MODULE_ID, path)
                    .await?
                {
                    overrides.insert(path.to_owned(), serde_json::Value::String(secret));
                    break;
                }
            }
        }
        Ok(self.config.apply_overrides(&overrides).unwrap_or_else(|_| {
            // Invalid stored overrides disable the method instead of failing checkout.
            ChronopostConfig {
                enabled: false,
                ..self.config.clone()
            }
        }))
    }

    /// Configuration usable for shoppers: enabled, complete, network on, not refused lately.
    fn ready(&self, config: ChronopostConfig) -> Option<ReadyConfig> {
        if !config.enabled || self.endpoint.is_none() {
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

    fn today_paris(&self) -> time::Date {
        paris_date_of((self.clock)())
    }

    async fn call(&self, envelope: String, deadline: Instant) -> Result<SoapReply, Refusal> {
        let endpoint = self.endpoint.as_deref().ok_or(Refusal::Unavailable)?;
        post_soap(
            &self.http,
            endpoint,
            soap::SOAP_ACTION,
            envelope,
            deadline.saturating_duration_since(Instant::now()),
            soap::SERVICE_LABEL,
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

    /// Decide what a refusal of a shopper's request means.
    ///
    /// The shopper controls the postcode, the city and the point id, and a firewall or an echoed
    /// text can make one request look like an account refusal. Only the synthetic search, which
    /// holds no shopper input, may withdraw the method for everybody. It runs on its own with its
    /// own time limit, so a slow carrier or a shopper who leaves cannot cancel it. The shopper
    /// waits for it only within the time limit of the request it explains.
    async fn confirm(&self, ready: &ReadyConfig, seen: Refusal, deadline: Instant) -> Refusal {
        if seen == Refusal::Unavailable {
            return seen;
        }
        let key = ready.fingerprint;
        let accepted = match self.refusals.claim_confirmation(key, (self.clock)()) {
            Confirmation::Recent(accepted) => accepted,
            Confirmation::Run(started_after) => {
                let carrier = self.clone();
                let credentials = ready.credentials.clone();
                let product_code = ready.product_code.clone();
                let check = tokio::spawn(async move {
                    let request =
                        carrier.synthetic_request(Some(&credentials), Some(&product_code));
                    let refusal = carrier
                        .search(&request, Instant::now() + REQUEST_TIMEOUT)
                        .await
                        .err();
                    let now = (carrier.clock)();
                    carrier
                        .refusals
                        .settle_confirmation(key, started_after, refusal, now);
                    refusal
                });
                match tokio::time::timeout_at(deadline.into(), check).await {
                    Ok(Ok(None)) => true,
                    // Confirmed: the method is withdrawn.
                    Ok(Ok(Some(refusal))) if refusal != Refusal::Unavailable => {
                        return Refusal::Credentials;
                    }
                    _ => false,
                }
            }
        };
        match seen {
            // The account works: the carrier refused this request only.
            Refusal::Credentials | Refusal::Product if accepted => Refusal::Rejected(None),
            _ => seen,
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
        if !config.allows_country(&request.destination_country) {
            return Ok(Vec::new());
        }
        let Some((_, price)) =
            config.matching_band(&request.destination_country, request.total_weight_grams)
        else {
            return Ok(Vec::new());
        };
        let order_amount = if request.channel_tax_included {
            request.subtotal_incl_tax
        } else {
            request.subtotal_excl_tax
        };
        let is_free = config
            .free_shipping_threshold
            .is_some_and(|threshold| order_amount >= threshold);

        Ok(vec![ShippingRateQuote {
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
            estimated_days_min: Some(1),
            estimated_days_max: Some(2),
            is_pickup_point: true,
            pickup_countries: config.eligible_countries(request.total_weight_grams),
        }])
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
            Ok(points) => points,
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
        Ok(points
            .into_iter()
            .find(|pt| pt.id == id.as_str() && pt.country_code == country)
            .map(|mut pt| {
                pt.max_weight_grams = Some(pt.max_weight_grams.map_or(cap, |w| w.min(cap)));
                pt
            })
            .filter(|pt| {
                pt.max_weight_grams
                    .is_none_or(|max| total_weight_grams <= max)
            }))
    }

    async fn pickup_weight_band_key(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
        _method_code: &str,
        country_code: &str,
        total_weight_grams: i64,
    ) -> Result<i64, GelyanError> {
        // Points differ in capacity: fine tiers keep a light cart from missing a small point.
        const TIERS: [i64; 6] = [1_000, 3_000, 5_000, 10_000, 15_000, 20_000];
        let config = self.resolve_config(channel_id, store_id).await?;
        let cap = config.weight_cap_grams();
        let band = config
            .matching_band(country_code, total_weight_grams)
            .map_or(cap, |(up_to, _)| up_to);
        let tier = TIERS
            .into_iter()
            .find(|t| total_weight_grams <= *t)
            .unwrap_or(cap);
        Ok(band.min(tier).min(cap).max(total_weight_grams))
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

    fn pickup_config_module_id(&self) -> Option<&'static str> {
        Some(CHRONOPOST_MODULE_ID)
    }

    async fn pickup_max_results(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<u8, GelyanError> {
        let config = self.resolve_config(channel_id, store_id).await?;
        Ok(config.max_results.clamp(1, config::MAX_ALLOWED_RESULTS))
    }

    async fn pickup_connection_status(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> PickupCarrierStatus {
        let Ok(config) = self.resolve_config(channel_id, store_id).await else {
            return PickupCarrierStatus::Unavailable;
        };
        if !config.enabled {
            return PickupCarrierStatus::Disabled;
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
        if self.endpoint.is_none() {
            return Ok(PickupConnectionOutcome::NetworkDisabled);
        }
        let config = self.resolve_config(channel_id, store_id).await?;
        let credentials = config.valid_credentials();
        let has_stored_credentials = config.account_number.is_some() && config.password.is_some();
        if has_stored_credentials && credentials.is_none() {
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
}

#[cfg(test)]
mod tests;
