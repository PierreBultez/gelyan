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

use async_trait::async_trait;
use gelyan_ext::{
    CarrierErrorCategory, ConfigResolver, GelyanModule, PickupCarrierStatus,
    PickupConnectionOutcome, PickupPoint, PickupPointSearch, ShippingCarrier, ShippingRateQuote,
    ShippingRateRequest, carrier_error,
};
use gelyan_shipping_support::{
    Clock, SoapReply, build_http_client, is_closed_for_coming_week, paris_date_of, post_soap,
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
    ChronopostConfig, Credentials, METHOD_PICKUP, PointId, ProductCode, WeightBandRow,
};
pub use soap::{OFFICIAL_ENDPOINT, Refusal, TEST_ORIGIN_ENV, parse_loopback_test_endpoint};

/// Public postcode of the Admin connection test (zero customer data).
const PROBE_POSTCODE: &str = "75001";
const PROBE_WEIGHT_GRAMS: i64 = 1_000;

/// How long a refusal by the carrier keeps the method out of checkout without a new attempt.
/// Saving other credentials or a successful connection test lifts it at once.
pub const REFUSAL_TTL: Duration = Duration::HOUR;
const MAX_REMEMBERED_REFUSALS: usize = 64;

/// SHA-256 of one (account, password, product) combination: the memory never holds a secret.
type Fingerprint = [u8; 32];

#[derive(Default)]
struct RefusalMemory(Mutex<HashMap<Fingerprint, (Refusal, OffsetDateTime)>>);

impl RefusalMemory {
    fn get(&self, key: &Fingerprint, now: OffsetDateTime) -> Option<Refusal> {
        let map = self.0.lock().ok()?;
        map.get(key)
            .filter(|(_, at)| now - *at < REFUSAL_TTL)
            .map(|(refusal, _)| *refusal)
    }

    /// Remember a credential or product refusal; forget it on success. Outages and refusals of
    /// the request itself say nothing about the account and change nothing.
    fn record(&self, key: Fingerprint, refusal: Option<Refusal>, now: OffsetDateTime) {
        let Ok(mut map) = self.0.lock() else {
            return;
        };
        match refusal {
            None => {
                map.remove(&key);
            }
            Some(refusal @ (Refusal::Credentials | Refusal::Product)) => {
                map.retain(|_, (_, at)| now - *at < REFUSAL_TTL);
                if map.len() >= MAX_REMEMBERED_REFUSALS {
                    map.clear();
                }
                map.insert(key, (refusal, now));
            }
            Some(Refusal::Rejected(_) | Refusal::Unavailable) => {}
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
        Ok(self)
    }

    /// Switch every carrier call off. Chronopost publishes no test account or test endpoint, so a
    /// demo shop without a local test origin must never reach the production service.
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

    async fn call(&self, envelope: String) -> Result<SoapReply, Refusal> {
        let endpoint = self.endpoint.as_deref().ok_or(Refusal::Unavailable)?;
        post_soap(
            &self.http,
            endpoint,
            soap::SOAP_ACTION,
            envelope,
            soap::SERVICE_LABEL,
        )
        .await
        .map_err(|_| Refusal::Unavailable)
    }

    async fn search(&self, request: &soap::SearchRequest<'_>) -> Result<Vec<PickupPoint>, Refusal> {
        let envelope = request.envelope().map_err(|_| Refusal::Unavailable)?;
        let reply = self.call(envelope).await?;
        let points = soap::read_reply(&reply, self.today_paris(), request.city);
        log_refusal(points.as_ref().err());
        points
    }

    /// Error number (`0` = accepted) of one synthetic search, for the live diagnostic test only.
    /// `None` means a refusal without number or no usable answer.
    pub async fn probe_error_code(
        &self,
        postcode: &str,
    ) -> Result<Option<i32>, CarrierErrorCategory> {
        let credentials = self.config.valid_credentials();
        let request = soap::SearchRequest {
            credentials: credentials.as_ref(),
            product_code: self.config.product_code.as_ref(),
            postcode,
            city: None,
            country_code: "FR",
            weight_grams: PROBE_WEIGHT_GRAMS,
            shipping_date: self.today_paris(),
            max_points: 1,
        };
        match self.search(&request).await {
            Ok(_) => Ok(Some(0)),
            Err(Refusal::Rejected(code)) => Ok(code),
            Err(refusal) => Err(refusal.category()),
        }
    }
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
        let found = self
            .search(&soap::SearchRequest {
                credentials: Some(&ready.credentials),
                product_code: Some(&ready.product_code),
                postcode,
                city: search.city.as_deref(),
                country_code: &country,
                weight_grams: weight,
                shipping_date: today,
                max_points,
            })
            .await;
        self.refusals.record(
            ready.fingerprint,
            found.as_ref().err().copied(),
            (self.clock)(),
        );
        let mut points = found.map_err(|refusal| carrier_error(refusal.category()))?;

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
        let found = match self.call(envelope).await {
            Ok(reply) => soap::read_reply(&reply, self.today_paris(), Some(id.as_str())),
            Err(refusal) => Err(refusal),
        };
        log_refusal(found.as_ref().err());
        // A refusal is not remembered here: the id comes from the shopper, and a single odd answer
        // must not withdraw the method for everybody. The next search or Admin test decides.
        let points = found.map_err(|refusal| carrier_error(refusal.category()))?;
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
            .search(&soap::SearchRequest {
                credentials: credentials.as_ref(),
                product_code: config.product_code.as_ref(),
                postcode: PROBE_POSTCODE,
                city: None,
                country_code: "FR",
                weight_grams: PROBE_WEIGHT_GRAMS,
                shipping_date: self.today_paris(),
                max_points: 5,
            })
            .await;
        if let (Some(credentials), Some(product_code)) = (&credentials, &config.product_code) {
            self.refusals.record(
                fingerprint(credentials, product_code),
                found.as_ref().err().copied(),
                (self.clock)(),
            );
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
