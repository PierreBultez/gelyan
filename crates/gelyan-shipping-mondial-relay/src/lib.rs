#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

//! Official Gelyan Mondial Relay Pick-Up Point Shipping Module (`gelyan-shipping-mondial-relay`, zero Axum).
//!
//! Implements `GelyanModule` + `ShippingCarrier` from `gelyan-ext`:
//! - Methods: `relay` (`24R`, standard Point Relais®) and optional `relay_xl` (`24L`, disabled by default).
//! - Weight-band pricing per enabled destination country (`FR` default; `BE` & `LU` opt-in), with
//!   optional free-shipping threshold and `tax_included` matching the active channel.
//! - API1 SOAP `WSI4_PointRelais_Recherche` over the fixed official HTTPS endpoint (or a test-only
//!   loopback stub), uppercase MD5 `Security` signature, `quick-xml`, 3 s connect / 6 s total timeout,
//!   zero automatic retries, zero redirects, bounded response body, and sanitized error categories.

pub mod api2;
pub mod config;
pub mod soap;

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_ext::{
    CancelLabelRequest, CarrierErrorCategory, ConfigResolver, DeliveryMethodSummary, GelyanModule,
    LabelError, LabelFailureReason, LabelParty, LabelReadiness, LabelReadinessStatus, LabelRequest,
    LabelResult, LabelSettings, PickupCarrierStatus, PickupConnectionOutcome, PickupPoint,
    PickupPointSearch, RecordedSettings, ShippingCarrier, ShippingRateQuote, ShippingRateRequest,
    carrier_error,
};
use gelyan_shipping_support::{
    BoundedHttpFailure, MAX_LABEL_PDF_BYTES, MAX_MONDIAL_RELAY_API2_XML_BYTES, REQUEST_TIMEOUT,
    XmlPostRequest, demo_label_pdf, get_bounded_bytes, is_safe_parcel_number, is_xml_safe_text,
    origin_of, post_xml_bounded, resolve_mondial_relay_pdf_url, validate_label_pdf,
};
use gelyan_types::{
    ConfigSectionSchema, ConfigSectionSchemaWithMetadata, GelyanError, Money, Scope,
};
use rust_decimal::Decimal;
use time::OffsetDateTime;
use uuid::Uuid;

pub use api2::{
    API2_REQUEST_NAMESPACE, API2_RESPONSE_NAMESPACE, Api2Environment, MAX_LOCATION_LEN,
    MAX_ORDER_NO_LEN, OFFICIAL_API2_PRODUCTION_ENDPOINT, OFFICIAL_API2_SANDBOX_ENDPOINT,
    ShipmentRequest, ShipmentSuccess, build_shipment_request, classify_api2_http_status,
    delivery_mode, parse_shipment_response, split_house_number,
};
pub use config::{
    CONFIG_ALLOWED_COUNTRIES, CONFIG_CREDENTIALS_ENSEIGNE, CONFIG_CREDENTIALS_PRIVATE_KEY,
    CONFIG_ENABLED, CONFIG_FREE_SHIPPING_THRESHOLD, CONFIG_LABEL_FORMAT, CONFIG_LABEL_SENDER_CITY,
    CONFIG_LABEL_SENDER_COMPANY, CONFIG_LABEL_SENDER_COUNTRY_CODE, CONFIG_LABEL_SENDER_EMAIL,
    CONFIG_LABEL_SENDER_FIRST_NAME, CONFIG_LABEL_SENDER_LAST_NAME, CONFIG_LABEL_SENDER_PHONE,
    CONFIG_LABEL_SENDER_POSTCODE, CONFIG_LABEL_SENDER_STREET_LINE1,
    CONFIG_LABEL_SENDER_STREET_LINE2, CONFIG_MAX_RESULTS, CONFIG_MAX_WEIGHT_GRAMS,
    CONFIG_RELAY_ENABLED, CONFIG_RELAY_TITLE, CONFIG_RELAY_XL_ENABLED, CONFIG_RELAY_XL_TITLE,
    CONFIG_WEIGHT_BANDS, DEFAULT_MAX_RESULTS, DEFAULT_MAX_WEIGHT_GRAMS, LabelSenderConfig,
    LabelSenderState, METHOD_RELAY, METHOD_RELAY_XL, MONDIAL_RELAY_CARRIER_CODE,
    MONDIAL_RELAY_MODULE_ID, MondialRelayConfig, WeightBandRow,
    config_section_schema_with_defaults, default_weight_bands, is_valid_api2_customer_id,
    is_valid_api2_party,
};
/// Kept for callers of P1.4b, which imported them from this crate (P14C-028). They now live in
/// `gelyan-shipping-support`, shared by every carrier.
pub use gelyan_shipping_support::{CONNECT_TIMEOUT, MAX_RESPONSE_BYTES};
pub use gelyan_shipping_support::{Clock, is_closed_for_coming_week, paris_date_of};
pub use soap::{
    OFFICIAL_API1_ENDPOINT, Wsi4Outcome, Wsi4SearchParams, build_wsi4_soap_envelope,
    parse_loopback_test_endpoint, parse_wsi4_response,
};

/// Official Mondial Relay shipping carrier (`mondial_relay`).
#[derive(Clone)]
pub struct MondialRelayCarrier {
    config: MondialRelayConfig,
    config_resolver: Option<Arc<dyn ConfigResolver>>,
    http: reqwest::Client,
    endpoint: String,
    clock: Clock,
    /// Server-injected API2 credentials (never merchant configuration, never printed).
    api2_credentials: Option<Api2Credentials>,
    /// API2 environment selected by the server; sandbox unless production is explicit.
    api2_environment: Api2Environment,
    /// Exact loopback origin (`scheme://host:port`) when the local test mock is enabled.
    test_origin: Option<String>,
    /// Demo mode without a loopback mock: labels are synthetic PDFs, with no network call.
    demo_synthetic_labels: bool,
    /// Label operations are disabled for this runtime (preproduction without a mock, or sandbox in
    /// production): readiness is unavailable and no carrier call may be made.
    labels_disabled: bool,
}

/// Server-injected API2 credentials. `Debug` never reveals a value.
#[derive(Clone, PartialEq, Eq)]
struct Api2Credentials {
    login: String,
    password: String,
    customer_id: String,
}

impl std::fmt::Debug for Api2Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api2Credentials")
            .field("login_configured", &!self.login.trim().is_empty())
            .field("password_configured", &!self.password.trim().is_empty())
            .field(
                "customer_id_configured",
                &!self.customer_id.trim().is_empty(),
            )
            .finish()
    }
}

enum Api2CredentialsState<'a> {
    Missing,
    Invalid,
    Valid(&'a Api2Credentials),
}

impl std::fmt::Debug for MondialRelayCarrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MondialRelayCarrier")
            .field("config", &self.config)
            .field("has_config_resolver", &self.config_resolver.is_some())
            .field(
                "endpoint_is_official",
                &(self.endpoint == OFFICIAL_API1_ENDPOINT),
            )
            .field("api2_environment", &self.api2_environment)
            .field("api2_credentials", &self.api2_credentials)
            .field("loopback_test_origin", &self.test_origin.is_some())
            .field("demo_synthetic_labels", &self.demo_synthetic_labels)
            .field("labels_disabled", &self.labels_disabled)
            .finish()
    }
}

impl MondialRelayCarrier {
    /// Construct a Mondial Relay carrier targeting the fixed official HTTPS endpoint.
    pub fn new(config: MondialRelayConfig) -> Result<Self, GelyanError> {
        config.validate()?;
        let http = gelyan_shipping_support::build_http_client()?;
        Ok(Self {
            config,
            config_resolver: None,
            http,
            endpoint: OFFICIAL_API1_ENDPOINT.to_owned(),
            clock: Arc::new(OffsetDateTime::now_utc),
            api2_credentials: None,
            api2_environment: Api2Environment::Sandbox,
            test_origin: None,
            demo_synthetic_labels: false,
            labels_disabled: false,
        })
    }

    /// Construct with safe disabled defaults (awaiting merchant API1 credentials in Admin).
    pub fn with_defaults() -> Result<Self, GelyanError> {
        Self::new(MondialRelayConfig::default())
    }

    /// Override the endpoint ONLY with a validated literal loopback URL for local/E2E mock tests.
    pub fn with_loopback_test_origin(mut self, origin: &str) -> Result<Self, GelyanError> {
        self.endpoint = parse_loopback_test_endpoint(origin)?;
        self.test_origin = origin_of(&self.endpoint);
        self.http = gelyan_shipping_support::build_loopback_http_client()?;
        Ok(self)
    }

    /// Inject the server-held API2 credentials used for label creation.
    ///
    /// They are never read from merchant configuration and never logged or returned. The server
    /// reads them from its environment and calls this builder during start-up.
    #[must_use]
    pub fn with_api2_credentials(
        mut self,
        login: impl Into<String>,
        password: impl Into<String>,
        customer_id: impl Into<String>,
    ) -> Self {
        self.api2_credentials = Some(Api2Credentials {
            login: login.into(),
            password: password.into(),
            customer_id: customer_id.into(),
        });
        self
    }

    /// Select the API2 environment. Sandbox is the default; production must be explicit.
    ///
    /// A configured loopback test origin always takes precedence over this switch, so a demo or
    /// preproduction shop can never reach production API2 even if the switch is misconfigured.
    #[must_use]
    pub fn with_api2_environment(mut self, environment: Api2Environment) -> Self {
        self.api2_environment = environment;
        self
    }

    /// Enable demo-synthetic labels: no network at all, a shared « DÉMO » PDF and a synthetic
    /// parcel number. The server enables it only in demo mode without a loopback mock.
    #[must_use]
    pub fn with_demo_synthetic_labels(mut self) -> Self {
        self.demo_synthetic_labels = true;
        self
    }

    /// Disable label operations for this carrier without changing point search.
    ///
    /// The server uses it in preproduction without a loopback mock and in production while the
    /// API2 origin is still the sandbox default (P14H-012, P14H-013). Readiness is `Unavailable`,
    /// label settings and creation fail before any network call, and no sandbox parcel can become
    /// the tracking number of a live shop.
    #[must_use]
    pub fn with_labels_disabled(mut self) -> Self {
        self.labels_disabled = true;
        self
    }

    /// Attach a shared `reqwest::Client` (caller must configure timeouts and no-redirect policy).
    #[must_use]
    pub fn with_http_client(mut self, client: reqwest::Client) -> Self {
        self.http = client;
        self
    }

    /// Attach a live multi-scope [`ConfigResolver`].
    #[must_use]
    pub fn with_config_resolver(mut self, resolver: Arc<dyn ConfigResolver>) -> Self {
        self.config_resolver = Some(resolver);
        self
    }

    /// Override the clock for deterministic closure-window tests.
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// Startup values the price history records: everything [`Self::recorded_config`] and
    /// [`Self::quotes_for`] read, credentials by presence only (review P14I-038).
    fn startup_record(&self) -> RecordedStartup {
        let c = &self.config;
        RecordedStartup {
            enabled: c.enabled,
            enseigne: c.enseigne.is_some(),
            private_key: c.private_key.is_some(),
            relay_enabled: c.relay_enabled,
            relay_xl_enabled: c.relay_xl_enabled,
            allowed_countries: c.allowed_countries.clone(),
            max_weight_grams: c.max_weight_grams,
            relay_xl_max_weight_grams: c.relay_xl_max_weight_grams,
            max_results: c.max_results,
            free_shipping_threshold: c.free_shipping_threshold,
            weight_bands: c.weight_bands.clone(),
        }
    }

    /// Settings recorded for the price history, on top of the startup values recorded with them:
    /// `None` when none were recorded (the record cannot tell), `Some(None)` when no method could
    /// be offered.
    fn recorded_config(
        settings: &RecordedSettings,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Option<Option<MondialRelayConfig>> {
        let startup: RecordedStartup =
            serde_json::from_value(settings.startup(MONDIAL_RELAY_MODULE_ID)?.clone()).ok()?;
        let base = MondialRelayConfig {
            enabled: startup.enabled,
            relay_enabled: startup.relay_enabled,
            relay_xl_enabled: startup.relay_xl_enabled,
            allowed_countries: startup.allowed_countries.clone(),
            max_weight_grams: startup.max_weight_grams,
            relay_xl_max_weight_grams: startup.relay_xl_max_weight_grams,
            max_results: startup.max_results,
            free_shipping_threshold: startup.free_shipping_threshold,
            weight_bands: startup.weight_bands.clone(),
            ..MondialRelayConfig::default()
        };
        let Ok(cfg) = base.apply_overrides(&settings.values(
            MONDIAL_RELAY_MODULE_ID,
            channel_id,
            Some(store_id),
        )) else {
            return Some(None);
        };
        let filled = |path: &str, startup: bool| {
            settings
                .is_set(MONDIAL_RELAY_MODULE_ID, channel_id, Some(store_id), path)
                .unwrap_or(startup)
        };
        let complete = filled(CONFIG_CREDENTIALS_ENSEIGNE, startup.enseigne)
            && filled(CONFIG_CREDENTIALS_PRIVATE_KEY, startup.private_key);
        Some(
            (cfg.enabled && complete && (cfg.relay_enabled || cfg.relay_xl_enabled)).then_some(cfg),
        )
    }

    fn quotes_for(
        &self,
        cfg: &MondialRelayConfig,
        request: &ShippingRateRequest,
    ) -> Vec<ShippingRateQuote> {
        let dest_country = request.destination_country.trim().to_ascii_uppercase();
        if !cfg.allows_country(&dest_country) {
            return Vec::new();
        }

        let order_amount = if request.channel_tax_included {
            request.subtotal_incl_tax
        } else {
            request.subtotal_excl_tax
        };
        let is_free = cfg
            .free_shipping_threshold
            .is_some_and(|threshold| order_amount >= threshold);
        let d = request.currency_minor_units;

        let mut quotes = Vec::new();
        let candidates: [(&str, bool, &str, &str); 2] = [
            (
                METHOD_RELAY,
                cfg.relay_enabled,
                &cfg.relay_title,
                "Retrait en Point Relais Mondial Relay.",
            ),
            (
                METHOD_RELAY_XL,
                cfg.relay_xl_enabled,
                &cfg.relay_xl_title,
                "Retrait en Point Relais XL Mondial Relay.",
            ),
        ];

        for (method_code, enabled, title, desc) in candidates {
            if !enabled {
                continue;
            }
            let Some((_, band_price)) =
                cfg.matching_band(&dest_country, method_code, request.total_weight_grams)
            else {
                continue;
            };
            let amount_val = if is_free { Decimal::ZERO } else { band_price };
            let pickup_countries = cfg.eligible_countries(method_code, request.total_weight_grams);
            quotes.push(ShippingRateQuote {
                carrier_code: MONDIAL_RELAY_CARRIER_CODE.to_owned(),
                method_code: method_code.to_owned(),
                carrier_title: self.title().to_owned(),
                method_title: title.to_owned(),
                description: Some(desc.to_owned()),
                amount: Money::rounded(amount_val, request.currency, d),
                price_tax_included: request.channel_tax_included,
                estimated_days_min: Some(3),
                estimated_days_max: Some(5),
                is_pickup_point: true,
                pickup_countries,
            });
        }

        quotes
    }

    async fn resolve_config_for_scope(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<MondialRelayConfig, GelyanError> {
        Ok(self.resolve_config_detailed(channel_id, store_id).await?.0)
    }

    /// Resolve the scope configuration and report whether stored overrides were invalid (and
    /// therefore fell back to a disabled default). Searches ignore the flag; label readiness and
    /// label settings use it to report `Unavailable`/`Misconfigured` instead of trusting defaults.
    async fn resolve_config_detailed(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<(MondialRelayConfig, bool), GelyanError> {
        let Some(resolver) = &self.config_resolver else {
            return Ok((self.config.clone(), false));
        };
        let scope = Scope::Store(store_id);
        let mut overrides = resolver
            .get_module_values(scope, MONDIAL_RELAY_MODULE_ID)
            .await?;

        // Secrets are resolved separately via `get_secret` (Channel/Global inheritance).
        if let Some(enseigne) = resolver
            .get_secret(scope, MONDIAL_RELAY_MODULE_ID, CONFIG_CREDENTIALS_ENSEIGNE)
            .await?
        {
            overrides.insert(
                CONFIG_CREDENTIALS_ENSEIGNE.to_owned(),
                serde_json::Value::String(enseigne),
            );
        } else if let Some(enseigne) = resolver
            .get_secret(
                Scope::Channel(channel_id),
                MONDIAL_RELAY_MODULE_ID,
                CONFIG_CREDENTIALS_ENSEIGNE,
            )
            .await?
        {
            overrides.insert(
                CONFIG_CREDENTIALS_ENSEIGNE.to_owned(),
                serde_json::Value::String(enseigne),
            );
        }

        if let Some(private_key) = resolver
            .get_secret(
                scope,
                MONDIAL_RELAY_MODULE_ID,
                CONFIG_CREDENTIALS_PRIVATE_KEY,
            )
            .await?
        {
            overrides.insert(
                CONFIG_CREDENTIALS_PRIVATE_KEY.to_owned(),
                serde_json::Value::String(private_key),
            );
        } else if let Some(private_key) = resolver
            .get_secret(
                Scope::Channel(channel_id),
                MONDIAL_RELAY_MODULE_ID,
                CONFIG_CREDENTIALS_PRIVATE_KEY,
            )
            .await?
        {
            overrides.insert(
                CONFIG_CREDENTIALS_PRIVATE_KEY.to_owned(),
                serde_json::Value::String(private_key),
            );
        }

        match self.config.apply_overrides(&overrides) {
            Ok(cfg) => Ok((cfg, false)),
            Err(_) => {
                // Invalid stored overrides fail closed (disabled) rather than crashing checkout.
                let mut disabled = self.config.clone();
                disabled.enabled = false;
                Ok((disabled, true))
            }
        }
    }

    fn api2_endpoint(&self) -> String {
        if let Some(origin) = &self.test_origin {
            return format!("{origin}/api/shipment");
        }
        self.api2_environment.endpoint().to_owned()
    }

    fn api2_credentials_state(&self) -> Api2CredentialsState<'_> {
        let Some(credentials) = &self.api2_credentials else {
            return Api2CredentialsState::Missing;
        };
        let present = !credentials.login.trim().is_empty()
            && !credentials.password.trim().is_empty()
            && !credentials.customer_id.trim().is_empty();
        if !present {
            return Api2CredentialsState::Missing;
        }
        let well_formed = is_xml_safe_text(&credentials.login)
            && is_xml_safe_text(&credentials.password)
            && is_valid_api2_customer_id(&credentials.customer_id);
        if well_formed {
            Api2CredentialsState::Valid(credentials)
        } else {
            Api2CredentialsState::Invalid
        }
    }

    fn api2_credentials_present(&self) -> bool {
        !matches!(self.api2_credentials_state(), Api2CredentialsState::Missing)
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
        let pdf = demo_label_pdf("Mondial Relay", &request.carrier_reference, &parcel_number)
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

    fn today_paris(&self) -> time::Date {
        paris_date_of((self.clock)())
    }

    /// Diagnostic probe returning only the numeric global API1 `STAT` of a synthetic search
    /// (no carrier text, no signature, no body). Used by the separate live diagnostic test so a
    /// refused signature (`97`) is never confused with an inactive account (`95`) (P14B-028).
    pub async fn probe_api1_stat(
        &self,
        country_code: &str,
        postcode: &str,
    ) -> Result<Option<u16>, GelyanError> {
        let Some((enseigne, private_key)) = self.config.valid_credentials() else {
            return Err(carrier_error(CarrierErrorCategory::Misconfigured));
        };
        let params = Wsi4SearchParams::for_postcode_search(
            enseigne,
            country_code,
            postcode,
            None,
            1_000,
            METHOD_RELAY,
            1,
        );
        let envelope = build_wsi4_soap_envelope(&params, private_key)?;
        let body = soap::send_wsi4_request(&self.http, &self.endpoint, envelope).await?;
        Ok(soap::extract_global_stat(&body))
    }
}

impl GelyanModule for MondialRelayCarrier {
    fn id(&self) -> &'static str {
        MONDIAL_RELAY_MODULE_ID
    }

    fn name(&self) -> &'static str {
        "Mondial Relay"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn config_sections(&self) -> Vec<ConfigSectionSchema> {
        vec![config_section_schema_with_defaults(&self.config).into()]
    }

    fn config_sections_with_metadata(&self) -> Vec<ConfigSectionSchemaWithMetadata> {
        vec![config_section_schema_with_defaults(&self.config)]
    }

    fn validate_config(
        &self,
        _scope: Scope,
        merged_explicit: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), GelyanError> {
        let _ = self.config.apply_overrides(merged_explicit)?;
        Ok(())
    }
}

#[async_trait]
impl ShippingCarrier for MondialRelayCarrier {
    fn code(&self) -> &'static str {
        MONDIAL_RELAY_CARRIER_CODE
    }

    fn title(&self) -> &'static str {
        "Mondial Relay"
    }

    fn supports_pickup_points(&self) -> bool {
        true
    }

    fn method_supports_pickup_points(&self, method_code: &str) -> bool {
        matches!(method_code, METHOD_RELAY | METHOD_RELAY_XL)
    }

    async fn is_enabled_for_scope(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<bool, GelyanError> {
        let cfg = self.resolve_config_for_scope(channel_id, store_id).await?;
        Ok(cfg.is_effectively_enabled())
    }

    async fn delivery_methods(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<Vec<DeliveryMethodSummary>, GelyanError> {
        let cfg = self.resolve_config_for_scope(channel_id, store_id).await?;
        if !cfg.is_effectively_enabled() {
            return Ok(Vec::new());
        }
        let mut methods = Vec::new();
        if cfg.relay_enabled {
            methods.push(DeliveryMethodSummary {
                title: cfg.relay_title.clone(),
                countries: cfg.eligible_countries(METHOD_RELAY, 0),
            });
        }
        if cfg.relay_xl_enabled {
            methods.push(DeliveryMethodSummary {
                title: cfg.relay_xl_title.clone(),
                countries: cfg.eligible_countries(METHOD_RELAY_XL, 0),
            });
        }
        Ok(methods)
    }

    async fn quote_rates(
        &self,
        request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        if request.item_count == 0 || request.total_weight_grams <= 0 {
            return Ok(Vec::new());
        }
        let cfg = self
            .resolve_config_for_scope(request.channel_id, request.store_id)
            .await?;
        if !cfg.is_effectively_enabled() {
            return Ok(Vec::new());
        }
        Ok(self.quotes_for(&cfg, request))
    }

    fn recorded_defaults(&self) -> Option<(&'static str, serde_json::Value)> {
        serde_json::to_value(self.startup_record())
            .ok()
            .map(|values| (MONDIAL_RELAY_MODULE_ID, values))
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
                .map(|cfg| self.quotes_for(&cfg, request))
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
            .filter(|cfg| cfg.allows_country(country_code))
            .map(|cfg| {
                cfg.weight_bands
                    .iter()
                    .filter(|band| band.country_code.trim().eq_ignore_ascii_case(country_code))
                    .map(|band| {
                        format!("{}:{}:{};", band.method_code, band.up_to_grams, band.price)
                    })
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
        let cfg = self.resolve_config_for_scope(channel_id, store_id).await?;
        if !cfg.enabled || !cfg.is_method_enabled(&search.method_code) {
            return Err(carrier_error(CarrierErrorCategory::Rejected));
        }
        let Some((enseigne, private_key)) = cfg.valid_credentials() else {
            return Err(carrier_error(CarrierErrorCategory::Misconfigured));
        };
        let country = search.country_code.trim().to_ascii_uppercase();
        if !cfg.allows_country(&country) {
            return Err(carrier_error(CarrierErrorCategory::Rejected));
        }
        let method_cap = cfg.effective_max_weight_grams(&search.method_code);
        if search.total_weight_grams < 0 || search.total_weight_grams > method_cap {
            return Ok(Vec::new());
        }

        let max_results = search.max_results.min(cfg.max_results).clamp(1, 20);
        let params = Wsi4SearchParams::for_postcode_search(
            enseigne,
            &country,
            &search.postcode,
            search.city.as_deref(),
            search.total_weight_grams,
            &search.method_code,
            max_results,
        );
        let envelope = build_wsi4_soap_envelope(&params, private_key)?;
        let body = soap::send_wsi4_request(&self.http, &self.endpoint, envelope).await?;

        match parse_wsi4_response(
            &body,
            &search.method_code,
            search.total_weight_grams,
            self.today_paris(),
            true,
        )? {
            Wsi4Outcome::Points(mut pts) => {
                let cap = cfg.effective_max_weight_grams(&search.method_code);
                // A point answered for another country than the one searched is never offered.
                pts.retain(|pt| pt.country_code == country);
                for pt in &mut pts {
                    pt.max_weight_grams = Some(pt.max_weight_grams.map_or(cap, |w| w.min(cap)));
                }
                pts.retain(|pt| {
                    pt.max_weight_grams
                        .is_none_or(|max_w| search.total_weight_grams <= max_w)
                });
                pts.truncate(usize::from(max_results));
                Ok(pts)
            }
            Wsi4Outcome::PointNotFound => Ok(Vec::new()),
        }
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
        let cfg = self.resolve_config_for_scope(channel_id, store_id).await?;
        if !cfg.enabled || !cfg.is_method_enabled(method_code) {
            return Ok(None);
        }
        let Some((enseigne, private_key)) = cfg.valid_credentials() else {
            return Err(carrier_error(CarrierErrorCategory::Misconfigured));
        };
        let country = country_code.trim().to_ascii_uppercase();
        if !cfg.allows_country(&country) {
            return Ok(None);
        }
        let clean_id = id.trim();
        if clean_id.is_empty() || clean_id.len() > 32 {
            return Ok(None);
        }
        let cap = cfg.effective_max_weight_grams(method_code);
        if total_weight_grams < 0 || total_weight_grams > cap {
            return Ok(None);
        }

        // The parcel weight is sent so the carrier confirms this point for THIS parcel (P14B-002).
        let params = Wsi4SearchParams::for_point_lookup(
            enseigne,
            &country,
            clean_id,
            method_code,
            total_weight_grams,
        );
        let envelope = build_wsi4_soap_envelope(&params, private_key)?;
        let body = soap::send_wsi4_request(&self.http, &self.endpoint, envelope).await?;

        match parse_wsi4_response(
            &body,
            method_code,
            total_weight_grams,
            self.today_paris(),
            false,
        )? {
            Wsi4Outcome::Points(pts) => Ok(pts
                .into_iter()
                // Both the id AND the requested country must match (P14B-030).
                .find(|p| p.id == clean_id && p.country_code == country)
                .map(|mut pt| {
                    pt.max_weight_grams = Some(pt.max_weight_grams.map_or(cap, |w| w.min(cap)));
                    pt
                })
                .filter(|pt| {
                    pt.max_weight_grams
                        .is_none_or(|max_w| total_weight_grams <= max_w)
                })),
            Wsi4Outcome::PointNotFound => Ok(None),
        }
    }

    async fn pickup_weight_band_key(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
        method_code: &str,
        country_code: &str,
        total_weight_grams: i64,
    ) -> Result<i64, GelyanError> {
        // Intersect configured pricing bands with fine carrier point-capacity thresholds (1, 3, 5,
        // 10, 15, 20, 25, 30 kg) so lockers (15 kg) and shops (25/30 kg) never collide in cache.
        const CARRIER_WEIGHT_TIERS: [i64; 8] =
            [1_000, 3_000, 5_000, 10_000, 15_000, 20_000, 25_000, 30_000];
        let cfg = self.resolve_config_for_scope(channel_id, store_id).await?;
        let cap = cfg.effective_max_weight_grams(method_code);
        let pricing_bound = cfg
            .matching_band(country_code, method_code, total_weight_grams)
            .map_or(cap, |(up_to, _)| up_to);
        let tier_bound = CARRIER_WEIGHT_TIERS
            .iter()
            .copied()
            .find(|&t| total_weight_grams <= t)
            .unwrap_or(cap);
        Ok(pricing_bound
            .min(tier_bound)
            .min(cap)
            .max(total_weight_grams))
    }

    async fn pickup_eligible_countries(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
        method_code: &str,
        total_weight_grams: i64,
    ) -> Result<Vec<String>, GelyanError> {
        let cfg = self.resolve_config_for_scope(channel_id, store_id).await?;
        Ok(cfg.eligible_countries(method_code, total_weight_grams))
    }

    fn pickup_config_module_id(&self) -> Option<&'static str> {
        Some(MONDIAL_RELAY_MODULE_ID)
    }

    async fn pickup_max_results(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<u8, GelyanError> {
        let cfg = self.resolve_config_for_scope(channel_id, store_id).await?;
        Ok(cfg.max_results.clamp(1, config::MAX_ALLOWED_RESULTS))
    }

    async fn pickup_connection_status(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> PickupCarrierStatus {
        let Ok(cfg) = self.resolve_config_for_scope(channel_id, store_id).await else {
            return PickupCarrierStatus::Unavailable;
        };
        if !cfg.enabled {
            return PickupCarrierStatus::Disabled;
        }
        match (&cfg.enseigne, &cfg.private_key) {
            (None, _) | (_, None) => PickupCarrierStatus::MissingCredentials,
            (Some(e), Some(k))
                if !config::is_valid_enseigne(e) || !config::is_valid_private_key(k) =>
            {
                PickupCarrierStatus::InvalidCredentials
            }
            _ => PickupCarrierStatus::Ready,
        }
    }

    async fn test_pickup_connection(
        &self,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Result<PickupConnectionOutcome, GelyanError> {
        let cfg = self.resolve_config_for_scope(channel_id, store_id).await?;
        let Some((enseigne, private_key)) = cfg.valid_credentials() else {
            return Err(carrier_error(CarrierErrorCategory::Misconfigured));
        };
        // Synthetic query using a public postcode in the first configured destination country (zero customer data).
        let (probe_country, probe_postcode) = cfg
            .allowed_countries
            .iter()
            .find_map(|c| match c.trim().to_ascii_uppercase().as_str() {
                "FR" => Some(("FR", "75001")),
                "BE" => Some(("BE", "1000")),
                "LU" => Some(("LU", "1111")),
                _ => None,
            })
            .unwrap_or(("FR", "75001"));
        let probe_method = if cfg.relay_enabled {
            METHOD_RELAY
        } else {
            METHOD_RELAY_XL
        };
        let params = Wsi4SearchParams::for_postcode_search(
            enseigne,
            probe_country,
            probe_postcode,
            None,
            1_000,
            probe_method,
            5,
        );
        let envelope = build_wsi4_soap_envelope(&params, private_key)?;
        let body = soap::send_wsi4_request(&self.http, &self.endpoint, envelope).await?;
        match parse_wsi4_response(&body, probe_method, 1_000, self.today_paris(), true)? {
            Wsi4Outcome::Points(pts) => Ok(PickupConnectionOutcome::Ready {
                points_found: pts.len(),
            }),
            Wsi4Outcome::PointNotFound => Ok(PickupConnectionOutcome::Ready { points_found: 0 }),
        }
    }

    fn supports_labels(&self) -> bool {
        true
    }

    async fn label_readiness(&self, channel_id: Uuid, store_id: Uuid) -> LabelReadiness {
        let unknown = |credentials_present: bool| LabelReadiness {
            status: LabelReadinessStatus::Unavailable,
            format: None,
            product_code_configured: false,
            credentials_present,
            sender_configured: false,
        };
        let credentials_present = self.api2_credentials_present();
        let (cfg, invalid) = match self.resolve_config_detailed(channel_id, store_id).await {
            Ok(resolved) => resolved,
            Err(_) => return unknown(credentials_present),
        };
        if invalid {
            return unknown(credentials_present);
        }
        let format = Some(cfg.label_format);
        let sender_state = cfg.label_sender_state();
        let sender_configured = matches!(sender_state, LabelSenderState::Complete(_));
        if self.labels_disabled {
            return LabelReadiness {
                status: LabelReadinessStatus::Unavailable,
                format,
                product_code_configured: false,
                credentials_present,
                sender_configured,
            };
        }
        if self.demo_synthetic_labels {
            return LabelReadiness {
                status: LabelReadinessStatus::Demo,
                format,
                product_code_configured: false,
                credentials_present,
                sender_configured,
            };
        }
        let credentials_valid = matches!(
            self.api2_credentials_state(),
            Api2CredentialsState::Valid(_)
        );
        if !credentials_valid {
            return LabelReadiness {
                status: if credentials_present {
                    LabelReadinessStatus::InvalidCredentials
                } else {
                    LabelReadinessStatus::MissingCredentials
                },
                format,
                product_code_configured: false,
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
            product_code_configured: false,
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
        let (cfg, invalid) = self
            .resolve_config_detailed(channel_id, store_id)
            .await
            .map_err(|_| LabelError::Misconfigured {
                reason: LabelFailureReason::Unknown,
            })?;
        if invalid {
            return Err(LabelError::Misconfigured {
                reason: LabelFailureReason::InvalidRequest,
            });
        }
        let sender = match cfg.label_sender_state() {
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
            format: cfg.label_format,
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
        let (_, invalid) = self
            .resolve_config_detailed(request.channel_id, request.store_id)
            .await
            .map_err(|_| LabelError::UnavailableBeforeSend)?;
        if invalid {
            return Err(LabelError::Misconfigured {
                reason: LabelFailureReason::InvalidRequest,
            });
        }
        let credentials = match self.api2_credentials_state() {
            Api2CredentialsState::Valid(credentials) => credentials,
            Api2CredentialsState::Missing | Api2CredentialsState::Invalid => {
                return Err(LabelError::Misconfigured {
                    reason: LabelFailureReason::CredentialsRefused,
                });
            }
        };
        let Some(pickup_point) = request.pickup_point.as_ref() else {
            return Err(LabelError::Rejected {
                reason: LabelFailureReason::PickupPointUnknown,
            });
        };
        let xml = build_shipment_request(&ShipmentRequest {
            login: &credentials.login,
            password: &credentials.password,
            customer_id: &credentials.customer_id,
            carrier_reference: &request.carrier_reference,
            format: request.format,
            method_code: &request.method_code,
            weight_grams: request.weight_grams,
            sender: &request.sender,
            recipient: &request.recipient,
            pickup_point,
        })?;
        let endpoint = self.api2_endpoint();
        let reply = post_xml_bounded(
            &self.http,
            XmlPostRequest {
                endpoint: &endpoint,
                body: xml,
                timeout: REQUEST_TIMEOUT,
                max_bytes: MAX_MONDIAL_RELAY_API2_XML_BYTES,
                service: "mondial_relay API2",
                soap_action: None,
                read_error_body: false,
            },
        )
        .await
        .map_err(|failure| match failure {
            BoundedHttpFailure::BeforeSend | BoundedHttpFailure::Refused => {
                LabelError::UnavailableBeforeSend
            }
            BoundedHttpFailure::Ambiguous => LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            },
        })?;
        if !reply.is_success() {
            return Err(classify_api2_http_status(reply.status));
        }
        let success = parse_shipment_response(&reply.body)?;
        let pdf_url = resolve_mondial_relay_pdf_url(&success.pdf_url, self.test_origin.as_deref())
            .map_err(|_| LabelError::Uncertain {
                reason: LabelFailureReason::InvalidPdf,
            })?;
        let pdf_reply = get_bounded_bytes(
            &self.http,
            &pdf_url,
            REQUEST_TIMEOUT,
            MAX_LABEL_PDF_BYTES,
            "mondial_relay API2 PDF",
        )
        .await
        .map_err(|failure| match failure {
            BoundedHttpFailure::Refused => LabelError::Uncertain {
                reason: LabelFailureReason::InvalidPdf,
            },
            BoundedHttpFailure::BeforeSend | BoundedHttpFailure::Ambiguous => {
                LabelError::Uncertain {
                    reason: LabelFailureReason::CarrierUnavailable,
                }
            }
        })?;
        if !pdf_reply.is_success() {
            return Err(LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable,
            });
        }
        validate_label_pdf(&pdf_reply.body, MAX_LABEL_PDF_BYTES).map_err(|_| {
            LabelError::Uncertain {
                reason: LabelFailureReason::InvalidPdf,
            }
        })?;
        Ok(LabelResult {
            parcel_number: success.shipment_number,
            pdf: pdf_reply.body,
            format: request.format,
            carrier_reference: request.carrier_reference.clone(),
        })
    }

    fn supports_label_cancellation(&self) -> bool {
        false
    }

    async fn cancel_label(&self, _request: &CancelLabelRequest) -> Result<(), LabelError> {
        // No published cancellation service exists in the approved Mondial Relay sources.
        Err(LabelError::Rejected {
            reason: LabelFailureReason::CancelNotSupported,
        })
    }

    fn label_tracking_url(&self, parcel_number: &str) -> Option<String> {
        is_safe_parcel_number(parcel_number).then(|| {
            format!("https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition={parcel_number}")
        })
    }

    fn label_portal_url(&self) -> Option<&'static str> {
        Some("https://connect.mondialrelay.com")
    }
}

/// Startup values of the carrier as the price history records them: no credential, only whether
/// each one was filled in (review P14I-038).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct RecordedStartup {
    enabled: bool,
    enseigne: bool,
    private_key: bool,
    relay_enabled: bool,
    relay_xl_enabled: bool,
    allowed_countries: Vec<String>,
    max_weight_grams: i64,
    relay_xl_max_weight_grams: i64,
    max_results: u8,
    free_shipping_threshold: Option<Decimal>,
    weight_bands: Vec<config::WeightBandRow>,
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;
    use gelyan_ext::{PickupPointKind, classify_carrier_error};
    use gelyan_types::CurrencyCode;
    use md5::Digest;
    use proptest::prelude::*;
    use time::macros::date;

    fn sample_xml_response() -> &'static [u8] {
        br#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
  <soap:Body>
    <WSI4_PointRelais_RechercheResponse xmlns="http://www.mondialrelay.fr/webservice/">
      <WSI4_PointRelais_RechercheResult>
        <STAT>0</STAT>
        <PointsRelais>
          <PointRelais_Details>
            <Num>000202</Num>
            <LgAdr1>LOCKER PARMENTIER 24/7</LgAdr1>
            <LgAdr2></LgAdr2>
            <LgAdr3>88 AVENUE PARMENTIER</LgAdr3>
            <LgAdr4></LgAdr4>
            <CP>75011</CP>
            <Ville>PARIS</Ville>
            <Pays>FR</Pays>
            <Latitude>48,8654321</Latitude>
            <Longitude>2,3745678</Longitude>
            <TypeActivite>APM</TypeActivite>
            <PoidsMaxi>15000</PoidsMaxi>
            <Distance>950</Distance>
            <Information>ACCES PMR</Information>
            <Horaires_Lundi><string>0000</string><string>2400</string><string>0000</string><string>0000</string></Horaires_Lundi>
            <Horaires_Mardi><string>0000</string><string>2400</string><string>0000</string><string>0000</string></Horaires_Mardi>
            <Horaires_Mercredi><string>0000</string><string>2400</string><string>0000</string><string>0000</string></Horaires_Mercredi>
            <Horaires_Jeudi><string>0000</string><string>2400</string><string>0000</string><string>0000</string></Horaires_Jeudi>
            <Horaires_Vendredi><string>0000</string><string>2400</string><string>0000</string><string>0000</string></Horaires_Vendredi>
            <Horaires_Samedi><string>0000</string><string>2400</string><string>0000</string><string>0000</string></Horaires_Samedi>
            <Horaires_Dimanche><string>0000</string><string>2400</string><string>0000</string><string>0000</string></Horaires_Dimanche>
          </PointRelais_Details>
          <PointRelais_Details>
            <Num>000101</Num>
            <LgAdr1>LIBRAIRIE VOLTAIRE</LgAdr1>
            <LgAdr2>ANGLE RUE OBERKAMPF</LgAdr2>
            <LgAdr3>14 BOULEVARD VOLTAIRE</LgAdr3>
            <LgAdr4></LgAdr4>
            <CP>75011</CP>
            <Ville>PARIS</Ville>
            <Pays>FR</Pays>
            <Latitude>48.8610000</Latitude>
            <Longitude>2.3701000</Longitude>
            <TypeActivite>5942</TypeActivite>
            <PoidsMaxi>25000</PoidsMaxi>
            <Distance>320</Distance>
            <Horaires_Lundi><string>0900</string><string>1230</string><string>1400</string><string>1900</string></Horaires_Lundi>
            <Horaires_Mardi><string>0900</string><string>1900</string><string>0000</string><string>0000</string></Horaires_Mardi>
            <Horaires_Dimanche><string>0000</string><string>0000</string><string>0000</string><string>0000</string></Horaires_Dimanche>
            <Informations_Dispo>
              <Periode><Debut>24/12/2026</Debut><Fin>26/12/2026</Fin></Periode>
            </Informations_Dispo>
          </PointRelais_Details>
          <PointRelais_Details>
            <Num>000303</Num>
            <LgAdr1>PRESSING FERME SEMAINE</LgAdr1>
            <LgAdr3>2 RUE DE LA ROQUETTE</LgAdr3>
            <CP>75011</CP>
            <Ville>PARIS</Ville>
            <Pays>FR</Pays>
            <PoidsMaxi>25000</PoidsMaxi>
            <Distance>100</Distance>
            <Informations_Dispo>
              <Periode><Debut>12/12/2026</Debut><Fin>25/12/2026</Fin></Periode>
            </Informations_Dispo>
          </PointRelais_Details>
        </PointsRelais>
      </WSI4_PointRelais_RechercheResult>
    </WSI4_PointRelais_RechercheResponse>
  </soap:Body>
</soap:Envelope>"#
    }

    /// Per weekday: `None` not provided, `Some(true)` closed, `Some(false)` open.
    fn day_states(days: &[gelyan_ext::OpeningDay]) -> Vec<Option<bool>> {
        (1..=7_u8)
            .map(|w| {
                days.iter()
                    .find(|d| d.weekday == w)
                    .map(|d| d.slots.is_empty())
            })
            .collect()
    }

    #[test]
    fn md5_security_key_matches_documented_concatenation_order() {
        let params = Wsi4SearchParams::for_postcode_search(
            "BDTEST13",
            "FR",
            "75011",
            None,
            1000,
            METHOD_RELAY,
            10,
        );
        // Concatenation: "BDTEST13" + "FR" + "" + "" + "75011" + "" + "" + "" + "1000" + "24R" + "0" + "" + "" + "" + "10" + "PrivateK"
        let expected_concat = "BDTEST13FR75011100024R010PrivateK";
        let expected = hex::encode_upper(md5::Md5::digest(expected_concat.as_bytes()));
        assert_eq!(params.compute_security_key("PrivateK"), expected);
        assert_eq!(params.compute_security_key("PrivateK").len(), 32);
        assert!(
            params
                .compute_security_key("PrivateK")
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        );

        // Verify MD5 against RFC 1321 + V-5.14 p. 7 example (originally computed with "PrivateK")
        assert_eq!(
            hex::encode_upper(md5::Md5::digest(b"BDTEST1312345678FRPrivateK")),
            "33DA5F122DAA40241087CC7845BEA4B1"
        );
        assert_eq!(
            hex::encode_upper(md5::Md5::digest(b"BDTEST1312345678FRTestAPI1key")),
            "C3CE60FD2CE00764A00CEF8175E8D51D"
        );

        // V-5.14 requires Poids >= 15 g when positive weight is supplied.
        let light = Wsi4SearchParams::for_postcode_search(
            "BDTEST13",
            "FR",
            "75011",
            None,
            5,
            METHOD_RELAY,
            10,
        );
        assert_eq!(light.poids, "15");
    }

    #[test]
    fn soap_envelope_escapes_xml_special_characters() {
        let params = Wsi4SearchParams::for_postcode_search(
            "BDTEST13",
            "FR",
            "75011",
            Some("Saint-<Denis>&Co"),
            500,
            METHOD_RELAY,
            10,
        );
        let xml = build_wsi4_soap_envelope(&params, "PrivateK").unwrap();
        assert!(xml.contains("Saint-&lt;Denis&gt;&amp;Co"));
        assert!(!xml.contains("PrivateK"));
    }

    #[test]
    fn parse_response_filters_weight_and_week_closures_and_sorts_by_distance() {
        let today = date!(2026 - 12 - 14);
        let Wsi4Outcome::Points(pts) =
            parse_wsi4_response(sample_xml_response(), METHOD_RELAY, 1000, today, true).unwrap()
        else {
            panic!("expected points");
        };
        // Point 000303 (closed 12..25 Dec) is excluded; remaining sorted by distance (320 m then 950 m).
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0].id, "000101");
        assert_eq!(pts[0].name, "LIBRAIRIE VOLTAIRE");
        assert_eq!(
            pts[0].street_lines,
            vec!["14 BOULEVARD VOLTAIRE", "ANGLE RUE OBERKAMPF"]
        );
        assert_eq!(pts[0].distance_meters, Some(320));
        assert_eq!(pts[0].point_kind, PickupPointKind::Shop);
        assert_eq!(pts[0].opening_hours[0].slots.len(), 2);
        // P14C-011: only the days the carrier gave; the others are "not provided", not closed.
        let given: Vec<u8> = pts[0].opening_hours.iter().map(|d| d.weekday).collect();
        assert_eq!(given, [1, 2, 7]);
        assert!(pts[0].opening_hours[2].slots.is_empty());
        let shown = day_states(&pts[0].opening_hours);
        assert_eq!(shown[2], None, "Wednesday is not provided");
        assert_eq!(shown[6], Some(true), "Sunday is given and closed");
        assert_eq!(pts[0].closures.len(), 1);
        assert_eq!(pts[0].closures[0].from, date!(2026 - 12 - 24));
        assert_eq!(pts[0].closures[0].to, date!(2026 - 12 - 26));

        assert_eq!(pts[1].id, "000202");
        assert_eq!(pts[1].point_kind, PickupPointKind::Locker);
        assert_eq!(pts[1].wheelchair_accessible, Some(true));
        assert_eq!(
            pts[1].latitude,
            Some(Decimal::from_str("48.8654321").unwrap())
        );
        assert_eq!(
            pts[1].longitude,
            Some(Decimal::from_str("2.3745678").unwrap())
        );

        // Weight 20 000 g excludes locker 000202 (max 15 000 g) and keeps shop 000101 (max 25 000 g).
        let Wsi4Outcome::Points(heavy) =
            parse_wsi4_response(sample_xml_response(), METHOD_RELAY, 20_000, today, true).unwrap()
        else {
            panic!("expected points");
        };
        assert_eq!(heavy.len(), 1);
        assert_eq!(heavy[0].id, "000101");
    }

    #[test]
    fn stat_error_codes_map_to_sanitized_categories() {
        let make = |stat: &str| {
            format!(
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><WSI4_PointRelais_RechercheResponse xmlns="http://api.mondialrelay.com/"><WSI4_PointRelais_RechercheResult><STAT>{stat}</STAT></WSI4_PointRelais_RechercheResult></WSI4_PointRelais_RechercheResponse></soap:Body></soap:Envelope>"#
            )
        };
        let today = date!(2026 - 12 - 14);
        for stat in ["1", "2", "8", "69", "91", "95", "96", "97"] {
            let err = parse_wsi4_response(make(stat).as_bytes(), METHOD_RELAY, 1000, today, true)
                .unwrap_err();
            assert_eq!(
                classify_carrier_error(&err),
                Some(CarrierErrorCategory::Misconfigured)
            );
        }
        // Explicit refusals — and unknown codes — are never treated as an outage (P14B-001).
        for stat in ["9", "20", "24", "26", "27", "29", "74", "79", "98", "42"] {
            let err = parse_wsi4_response(make(stat).as_bytes(), METHOD_RELAY, 1000, today, true)
                .unwrap_err();
            assert_eq!(
                classify_carrier_error(&err),
                Some(CarrierErrorCategory::Rejected)
            );
        }
        assert_eq!(
            parse_wsi4_response(make("70").as_bytes(), METHOD_RELAY, 1000, today, false).unwrap(),
            Wsi4Outcome::PointNotFound
        );
        let err = parse_wsi4_response(make("99").as_bytes(), METHOD_RELAY, 1000, today, true)
            .unwrap_err();
        assert_eq!(
            classify_carrier_error(&err),
            Some(CarrierErrorCategory::Unavailable)
        );
    }

    #[test]
    fn xml_rejects_doctype_and_external_entities() {
        let xxe = br#"<?xml version="1.0"?><!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><root>&xxe;</root>"#;
        let err =
            parse_wsi4_response(xxe, METHOD_RELAY, 1000, date!(2026 - 12 - 14), true).unwrap_err();
        assert_eq!(
            classify_carrier_error(&err),
            Some(CarrierErrorCategory::Unavailable)
        );
    }

    #[test]
    fn config_schema_has_complete_french_i18n_and_no_secret_defaults() {
        let schema = config_section_schema_with_defaults(&MondialRelayConfig::default());
        schema.validate().expect("schema must be valid");
        schema
            .assert_has_locale("fr-FR")
            .expect("schema must have complete fr-FR translations");
        for field in &schema.fields {
            if field.field_type == gelyan_types::ConfigFieldType::Secret {
                assert!(field.default_value.is_none());
            }
        }
    }

    #[test]
    fn debug_formatting_never_exposes_credentials() {
        let cfg = MondialRelayConfig {
            enabled: true,
            enseigne: Some("SECRETENS1".to_owned()),
            private_key: Some("SUPERSECRETKEY99".to_owned()),
            ..MondialRelayConfig::default()
        };
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("SECRETENS1"));
        assert!(!rendered.contains("SUPERSECRETKEY99"));
    }

    #[test]
    fn loopback_override_rejects_non_loopback_hosts() {
        assert!(parse_loopback_test_endpoint("http://127.0.0.1:12113").is_ok());
        assert!(parse_loopback_test_endpoint("http://[::1]:12113").is_ok());
        assert!(parse_loopback_test_endpoint("https://evil.example.com").is_err());
        assert!(parse_loopback_test_endpoint("http://localhost:12113").is_err());
        assert!(parse_loopback_test_endpoint("http://user:pass@127.0.0.1:12113").is_err());
    }

    #[tokio::test]
    async fn quote_rates_respects_credentials_countries_weight_and_free_threshold() {
        let mut cfg = MondialRelayConfig {
            enabled: true,
            enseigne: Some("BDTEST13".to_owned()),
            private_key: Some("PrivateK".to_owned()),
            free_shipping_threshold: Some(Decimal::new(8000, 2)),
            ..MondialRelayConfig::default()
        };
        let carrier = MondialRelayCarrier::new(cfg.clone()).unwrap();
        let make_req = |country: &str, weight: i64, subtotal: Decimal| ShippingRateRequest {
            channel_id: Uuid::now_v7(),
            store_id: Uuid::now_v7(),
            store_locale: "fr-FR".to_owned(),
            destination_country: country.to_owned(),
            destination_postcode: Some("75011".to_owned()),
            destination_is_eu_member: true,
            destination_is_eu_vat_territory: true,
            currency: CurrencyCode::EUR,
            currency_minor_units: 2,
            subtotal_excl_tax: subtotal,
            subtotal_incl_tax: subtotal,
            total_weight_grams: weight,
            item_count: 1,
            channel_tax_included: true,
        };

        // 1 kg FR -> 4.40 EUR, is_pickup_point = true
        let q = carrier
            .quote_rates(&make_req("FR", 1000, Decimal::new(5000, 2)))
            .await
            .unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].method_code, METHOD_RELAY);
        assert_eq!(q[0].amount.amount, Decimal::new(440, 2));
        assert!(q[0].is_pickup_point);

        // Above free threshold -> 0.00 EUR
        let q_free = carrier
            .quote_rates(&make_req("FR", 1000, Decimal::new(9000, 2)))
            .await
            .unwrap();
        assert_eq!(q_free[0].amount.amount, Decimal::ZERO);

        // Above max weight (25 001 g) -> empty
        assert!(
            carrier
                .quote_rates(&make_req("FR", 25_001, Decimal::new(5000, 2)))
                .await
                .unwrap()
                .is_empty()
        );

        // BE disabled by default -> empty
        assert!(
            carrier
                .quote_rates(&make_req("BE", 1000, Decimal::new(5000, 2)))
                .await
                .unwrap()
                .is_empty()
        );

        // Missing credentials -> disabled cleanly
        cfg.private_key = None;
        let unconfigured = MondialRelayCarrier::new(cfg).unwrap();
        assert!(
            !unconfigured
                .is_enabled_for_scope(Uuid::now_v7(), Uuid::now_v7())
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn mr10_cdata_disabled_order_relay_xl_cap_and_24l_point_kind() {
        // 1. CDATA inside LgAdr1 + TypeActivite=24L -> Shop (not Locker) + 2400 -> 23:59:59
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
  <soap:Body>
    <WSI4_PointRelais_RechercheResponse xmlns="http://www.mondialrelay.fr/webservice/">
      <WSI4_PointRelais_RechercheResult>
        <STAT>0</STAT>
        <PointsRelais>
          <PointRelais_Details>
            <STAT>0</STAT>
            <Num>099001</Num>
            <LgAdr1><![CDATA[BOUTIQUE XL & CO]]></LgAdr1>
            <LgAdr3>12 RUE DES HALLES</LgAdr3>
            <CP>75001</CP>
            <Ville>PARIS</Ville>
            <Pays>FR</Pays>
            <Distance>420</Distance>
            <TypeActivite>24L</TypeActivite>
            <Horaires_Lundi><string>0000</string><string>2400</string><string>0000</string><string>0000</string></Horaires_Lundi>
          </PointRelais_Details>
        </PointsRelais>
      </WSI4_PointRelais_RechercheResult>
    </WSI4_PointRelais_RechercheResponse>
  </soap:Body>
</soap:Envelope>"#;
        let today = time::Date::from_calendar_date(2026, time::Month::December, 14).unwrap();
        let Wsi4Outcome::Points(pts) =
            parse_wsi4_response(xml.as_bytes(), METHOD_RELAY_XL, 1_000, today, true).unwrap()
        else {
            panic!("expected parsed points");
        };
        assert_eq!(pts.len(), 1);
        assert_eq!(pts[0].name, "BOUTIQUE XL & CO");
        assert_eq!(pts[0].point_kind, PickupPointKind::Shop);
        assert_eq!(
            pts[0].opening_hours[0].slots[0].closes,
            time::Time::from_hms(23, 59, 59).unwrap()
        );

        // 2. Disabled carrier without credentials returns Rejected (search) / Ok(None) (lookup), NOT Misconfigured
        let disabled = MondialRelayCarrier::new(MondialRelayConfig::default()).unwrap();
        let err = disabled
            .search_pickup_points(
                Uuid::now_v7(),
                Uuid::now_v7(),
                &PickupPointSearch {
                    carrier_code: MONDIAL_RELAY_CARRIER_CODE.to_owned(),
                    method_code: METHOD_RELAY.to_owned(),
                    country_code: "FR".to_owned(),
                    postcode: "75011".to_owned(),
                    city: None,
                    total_weight_grams: 1_000,
                    max_results: 10,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(
            classify_carrier_error(&err),
            Some(CarrierErrorCategory::Rejected)
        );
        let lookup = disabled
            .get_pickup_point(
                Uuid::now_v7(),
                Uuid::now_v7(),
                METHOD_RELAY,
                "FR",
                "099001",
                1_000,
            )
            .await
            .unwrap();
        assert!(lookup.is_none());

        // 3. relay_xl quotes parcels up to 30 000 g even while relay caps at 25 000 g
        let xl_cfg = MondialRelayConfig {
            enabled: true,
            enseigne: Some("BDTEST13".to_owned()),
            private_key: Some("TestAPI1key".to_owned()),
            relay_enabled: true,
            relay_xl_enabled: true,
            ..MondialRelayConfig::default()
        };
        let xl_carrier = MondialRelayCarrier::new(xl_cfg).unwrap();
        let quotes = xl_carrier
            .quote_rates(&ShippingRateRequest {
                channel_id: Uuid::now_v7(),
                store_id: Uuid::now_v7(),
                store_locale: "fr-FR".to_owned(),
                destination_country: "FR".to_owned(),
                destination_postcode: Some("75011".to_owned()),
                subtotal_excl_tax: Decimal::new(5000, 2),
                subtotal_incl_tax: Decimal::new(6000, 2),
                total_weight_grams: 28_000,
                item_count: 1,
                currency: CurrencyCode::EUR,
                currency_minor_units: 2,
                channel_tax_included: true,
                destination_is_eu_member: true,
                destination_is_eu_vat_territory: true,
            })
            .await
            .unwrap();
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].method_code, METHOD_RELAY_XL);
        assert_eq!(quotes[0].amount.amount, Decimal::new(2290, 2));

        // 4. Each mode has its own merchant cap, never above its carrier ceiling (P14B-003).
        let capped_cfg = MondialRelayConfig {
            enabled: true,
            enseigne: Some("BDTEST13".to_owned()),
            private_key: Some("TestAPI1key".to_owned()),
            relay_enabled: true,
            relay_xl_enabled: true,
            max_weight_grams: 10_000,
            relay_xl_max_weight_grams: 26_000,
            ..MondialRelayConfig::default()
        };
        assert_eq!(capped_cfg.effective_max_weight_grams(METHOD_RELAY), 10_000);
        assert_eq!(
            capped_cfg.effective_max_weight_grams(METHOD_RELAY_XL),
            26_000
        );
    }

    #[test]
    fn p14b_003_weight_caps_never_exceed_the_mode_ceiling() {
        // 24R never above 25 kg, even if a stale override slipped through validation.
        let over = MondialRelayConfig {
            max_weight_grams: 26_000,
            ..MondialRelayConfig::default()
        };
        assert_eq!(over.effective_max_weight_grams(METHOD_RELAY), 25_000);
        assert!(over.validate().is_err(), "26 000 g is refused for relay");

        // 24L defaults to 30 kg, but an explicit 26 kg XL cap is honoured.
        let xl_default = MondialRelayConfig::default();
        assert_eq!(
            xl_default.effective_max_weight_grams(METHOD_RELAY_XL),
            30_000
        );
        let xl_capped = MondialRelayConfig {
            relay_xl_max_weight_grams: 26_000,
            ..MondialRelayConfig::default()
        };
        assert_eq!(
            xl_capped.effective_max_weight_grams(METHOD_RELAY_XL),
            26_000
        );
        assert!(
            xl_capped
                .matching_band("FR", METHOD_RELAY_XL, 26_001)
                .is_none(),
            "no XL quote above the explicit 26 kg cap"
        );
        assert!(
            xl_default
                .matching_band("FR", METHOD_RELAY, 25_001)
                .is_none(),
            "no 24R quote above 25 kg"
        );

        // A 24R band above 25 kg is refused; a 24L band at 30 kg is accepted.
        let bad_band = MondialRelayConfig {
            weight_bands: vec![WeightBandRow {
                country_code: "FR".to_owned(),
                method_code: METHOD_RELAY.to_owned(),
                up_to_grams: 30_000,
                price: "9.90".to_owned(),
            }],
            ..MondialRelayConfig::default()
        };
        assert!(bad_band.validate().is_err());
        assert!(MondialRelayConfig::default().validate().is_ok());
    }

    #[test]
    fn p14b_013_enseigne_follows_the_api1_eight_position_contract() {
        for ok in ["BDTEST13", "AB CD123", "CC      ", "12345678"] {
            assert!(config::is_valid_enseigne(ok), "{ok:?} must be accepted");
        }
        for bad in [
            "AB",
            "bdtest13",
            "BDTEST1",
            "BDTEST133",
            " BDTEST1",
            "AB-CD123",
            "AB\tCD123",
        ] {
            assert!(!config::is_valid_enseigne(bad), "{bad:?} must be refused");
        }
        // Spaces are preserved verbatim in the signed value.
        let overrides = std::collections::BTreeMap::from([
            (CONFIG_ENABLED.to_owned(), serde_json::json!(true)),
            (
                CONFIG_CREDENTIALS_ENSEIGNE.to_owned(),
                serde_json::json!("AB CD123\n"),
            ),
            (
                CONFIG_CREDENTIALS_PRIVATE_KEY.to_owned(),
                serde_json::json!("PrivateK"),
            ),
        ]);
        let cfg = MondialRelayConfig::default()
            .apply_overrides(&overrides)
            .unwrap();
        assert_eq!(cfg.enseigne.as_deref(), Some("AB CD123"));
        let params = Wsi4SearchParams::for_postcode_search(
            "AB CD123",
            "FR",
            "75011",
            None,
            1,
            METHOD_RELAY,
            1,
        );
        assert_eq!(params.enseigne, "AB CD123");
        // A too-short code makes the method unavailable (no quote, not « Prêt »).
        let short = MondialRelayConfig {
            enabled: true,
            enseigne: Some("AB".to_owned()),
            private_key: Some("PrivateK".to_owned()),
            ..MondialRelayConfig::default()
        };
        assert!(!short.is_effectively_enabled());
        assert!(short.validate().is_err());
    }

    #[test]
    fn p14b_001_http_refusals_are_not_outages() {
        assert_eq!(
            gelyan_shipping_support::classify_http_status(400),
            CarrierErrorCategory::Rejected
        );
        assert_eq!(
            gelyan_shipping_support::classify_http_status(401),
            CarrierErrorCategory::Misconfigured
        );
        assert_eq!(
            gelyan_shipping_support::classify_http_status(403),
            CarrierErrorCategory::Misconfigured
        );
        assert_eq!(
            gelyan_shipping_support::classify_http_status(404),
            CarrierErrorCategory::Rejected
        );
        for transient in [302, 408, 429, 500, 502, 503, 504] {
            assert_eq!(
                gelyan_shipping_support::classify_http_status(transient),
                CarrierErrorCategory::Unavailable
            );
        }
    }

    fn one_point_xml(point_stat: &str, pays: &str, information: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body>
<WSI4_PointRelais_RechercheResponse xmlns="http://www.mondialrelay.fr/webservice/">
<WSI4_PointRelais_RechercheResult><STAT>0</STAT><PointsRelais>
<PointRelais_Details><STAT>{point_stat}</STAT><Num>123456</Num><LgAdr1>RELAIS TEST</LgAdr1>
<LgAdr3>1 RUE TEST</LgAdr3><CP>75011</CP><Ville>PARIS</Ville><Pays>{pays}</Pays>
<Distance>100</Distance><Information>{information}</Information></PointRelais_Details>
</PointsRelais></WSI4_PointRelais_RechercheResult></WSI4_PointRelais_RechercheResponse>
</soap:Body></soap:Envelope>"#
        )
    }

    #[test]
    fn p14b_010_points_with_their_own_error_stat_are_excluded() {
        let today = date!(2026 - 12 - 14);
        let Wsi4Outcome::Points(ok) = parse_wsi4_response(
            one_point_xml("0", "FR", "").as_bytes(),
            METHOD_RELAY,
            1_000,
            today,
            true,
        )
        .unwrap() else {
            panic!("points expected");
        };
        assert_eq!(ok.len(), 1);
        for bad in ["70", "1", "99"] {
            let Wsi4Outcome::Points(pts) = parse_wsi4_response(
                one_point_xml(bad, "FR", "").as_bytes(),
                METHOD_RELAY,
                1_000,
                today,
                false,
            )
            .unwrap() else {
                panic!("points expected");
            };
            assert!(pts.is_empty(), "point STAT {bad} must be excluded");
        }
        // A point without its own STAT element (optional) stays usable.
        let sample = sample_xml_response();
        let Wsi4Outcome::Points(pts) =
            parse_wsi4_response(sample, METHOD_RELAY, 1_000, today, true).unwrap()
        else {
            panic!("points expected");
        };
        assert_eq!(pts.len(), 2);
    }

    #[test]
    fn p14b_011_truncated_bodies_are_never_complete_results() {
        let today = date!(2026 - 12 - 14);
        let full = std::str::from_utf8(sample_xml_response()).unwrap();
        // Cut after the first point, before </PointsRelais>.
        let first_end =
            full.find("</PointRelais_Details>").unwrap() + "</PointRelais_Details>".len();
        // Cut in the middle of the first point.
        let mid_point = full.find("<LgAdr3>").unwrap();
        // Cut just before the envelope end.
        let before_env = full.rfind("</soap:Envelope>").unwrap();
        for cut in [first_end, mid_point, before_env] {
            let err =
                parse_wsi4_response(&full.as_bytes()[..cut], METHOD_RELAY, 1_000, today, true)
                    .unwrap_err();
            assert_eq!(
                classify_carrier_error(&err),
                Some(CarrierErrorCategory::Unavailable),
                "truncated at {cut} must be an outage, never a result"
            );
        }
    }

    #[test]
    fn p14b_012_wheelchair_badge_only_on_affirmative_mentions() {
        use soap::detect_wheelchair_access as pmr;
        assert_eq!(pmr("NON ACCESSIBLE PMR", "", ""), Some(false));
        assert_eq!(pmr("Accès PMR impossible", "", ""), Some(false));
        assert_eq!(pmr("Non accessible aux PMR", "", ""), Some(false));
        assert_eq!(pmr("Pas d'accès PMR", "", ""), Some(false));
        assert_eq!(pmr("Accessible PMR", "", ""), Some(true));
        assert_eq!(pmr("", "ACCES PMR", ""), Some(true));
        assert_eq!(pmr("PMR ?", "", ""), None);
        // Counter-review: negations after the phrase never show the badge.
        assert_eq!(pmr("Accès PMR : non", "", ""), Some(false));
        assert_eq!(pmr("Accès PMR indisponible", "", ""), Some(false));
        assert_eq!(pmr("", "Accès PMR : oui", ""), Some(true));
        assert_eq!(pmr("Accessible PMR, parking gratuit", "", ""), Some(true));
        assert_eq!(pmr("Non-accessible PMR", "", ""), Some(false));
        assert_eq!(pmr("Accès PMR limité", "", ""), None);
        assert_eq!(pmr("Accessible PMR", "Accès PMR : non", ""), Some(false));
        // Counter-review of 505c154: parentheses and question marks never flip the meaning.
        assert_eq!(pmr("Accès PMR (non)", "", ""), Some(false));
        assert_eq!(pmr("Accès PMR (indisponible)", "", ""), Some(false));
        assert_eq!(pmr("Accès PMR (limité)", "", ""), None);
        assert_eq!(pmr("Accessible PMR ?", "", ""), None);
        assert_eq!(pmr("Accessible PMR? oui", "", ""), None);
        assert_eq!(pmr("Accessible PMR (oui)", "", ""), Some(true));
        assert_eq!(pmr("", "", ""), None);
        let today = date!(2026 - 12 - 14);
        let Wsi4Outcome::Points(pts) = parse_wsi4_response(
            one_point_xml("0", "FR", "NON ACCESSIBLE PMR").as_bytes(),
            METHOD_RELAY,
            1_000,
            today,
            true,
        )
        .unwrap() else {
            panic!("points expected");
        };
        assert_eq!(pts[0].wheelchair_accessible, Some(false));
    }

    /// Minimal blocking loopback HTTP responder: serves `bodies` in order and records requests.
    fn serve_soap(bodies: Vec<String>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_thread = seen.clone();
        std::thread::spawn(move || {
            for body in bodies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buf = Vec::new();
                let mut chunk = [0_u8; 4096];
                loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(head_end) = text.find("\r\n\r\n") {
                        let len = text[..head_end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if buf.len() >= head_end + 4 + len {
                            break;
                        }
                    }
                }
                seen_thread
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf).to_string());
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), seen)
    }

    fn enabled_cfg() -> MondialRelayConfig {
        MondialRelayConfig {
            enabled: true,
            enseigne: Some("BDTEST13".to_owned()),
            private_key: Some("PrivateK".to_owned()),
            allowed_countries: vec!["FR".to_owned(), "BE".to_owned()],
            ..MondialRelayConfig::default()
        }
    }

    #[tokio::test]
    async fn p14b_002_030_lookup_sends_weight_and_checks_country() {
        // WSDL-shaped answer WITHOUT PoidsMaxi, for the right id but another country.
        let (origin, seen) = serve_soap(vec![
            one_point_xml("0", "BE", ""),
            one_point_xml("0", "FR", ""),
        ]);
        let carrier = MondialRelayCarrier::new(enabled_cfg())
            .unwrap()
            .with_loopback_test_origin(&origin)
            .unwrap();
        let (ch, st) = (Uuid::now_v7(), Uuid::now_v7());
        let foreign = carrier
            .get_pickup_point(ch, st, METHOD_RELAY, "FR", "123456", 24_000)
            .await
            .unwrap();
        assert!(foreign.is_none(), "a BE answer to a FR lookup is rejected");
        let found = carrier
            .get_pickup_point(ch, st, METHOD_RELAY, "FR", "123456", 24_000)
            .await
            .unwrap()
            .expect("FR point");
        assert_eq!(found.country_code, "FR");
        // No PoidsMaxi in the WSDL: the capacity proof is the weight the carrier filtered on.
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(
            requests.iter().all(|r| r.contains("<Poids>24000</Poids>")),
            "lookup by id must send the current parcel weight"
        );
        // Above the mode cap the carrier is not even called.
        assert!(
            carrier
                .get_pickup_point(ch, st, METHOD_RELAY, "FR", "123456", 25_001)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn p14b_028_diagnostic_tells_inactive_account_from_bad_signature() {
        let stat_only = |stat: &str| {
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?><soap:Envelope xmlns:soap=\"http://schemas.xmlsoap.org/soap/envelope/\"><soap:Body><WSI4_PointRelais_RechercheResponse xmlns=\"http://www.mondialrelay.fr/webservice/\"><WSI4_PointRelais_RechercheResult><STAT>{stat}</STAT></WSI4_PointRelais_RechercheResult></WSI4_PointRelais_RechercheResponse></soap:Body></soap:Envelope>"
            )
        };
        let (origin, _seen) = serve_soap(vec![stat_only("95"), stat_only("97")]);
        let carrier = MondialRelayCarrier::new(enabled_cfg())
            .unwrap()
            .with_loopback_test_origin(&origin)
            .unwrap();
        // Both map to `Misconfigured` in the shop, but the diagnostic keeps the numeric status.
        assert_eq!(
            carrier.probe_api1_stat("FR", "75011").await.unwrap(),
            Some(95)
        );
        assert_eq!(
            carrier.probe_api1_stat("FR", "75011").await.unwrap(),
            Some(97)
        );
    }

    #[tokio::test]
    async fn p14b_014_017_eligible_countries_follow_mode_country_and_bands() {
        let cfg = enabled_cfg();
        assert_eq!(
            cfg.eligible_countries(METHOD_RELAY, 1_000),
            vec!["FR", "BE"]
        );
        // LU has bands but is not enabled; relay_xl is disabled.
        assert!(cfg.eligible_countries(METHOD_RELAY_XL, 1_000).is_empty());
        // BE enabled but without a band for relay_xl.
        let xl = MondialRelayConfig {
            relay_xl_enabled: true,
            ..enabled_cfg()
        };
        assert_eq!(xl.eligible_countries(METHOD_RELAY_XL, 1_000), vec!["FR"]);
        let carrier = MondialRelayCarrier::new(xl).unwrap();
        assert_eq!(
            carrier
                .pickup_eligible_countries(Uuid::now_v7(), Uuid::now_v7(), METHOD_RELAY, 1_000)
                .await
                .unwrap(),
            vec!["FR", "BE"]
        );
        let quotes = carrier
            .quote_rates(&ShippingRateRequest {
                channel_id: Uuid::now_v7(),
                store_id: Uuid::now_v7(),
                store_locale: "fr-FR".to_owned(),
                destination_country: "FR".to_owned(),
                destination_postcode: Some("75011".to_owned()),
                subtotal_excl_tax: Decimal::new(5000, 2),
                subtotal_incl_tax: Decimal::new(6000, 2),
                total_weight_grams: 1_000,
                item_count: 1,
                currency: CurrencyCode::EUR,
                currency_minor_units: 2,
                channel_tax_included: true,
                destination_is_eu_member: true,
                destination_is_eu_vat_territory: true,
            })
            .await
            .unwrap();
        let relay = quotes
            .iter()
            .find(|q| q.method_code == METHOD_RELAY)
            .unwrap();
        assert_eq!(relay.pickup_countries, vec!["FR", "BE"]);
        let relay_xl = quotes
            .iter()
            .find(|q| q.method_code == METHOD_RELAY_XL)
            .unwrap();
        assert_eq!(relay_xl.pickup_countries, vec!["FR"]);
    }

    proptest! {
        #[test]
        fn security_key_is_always_32_uppercase_hex_chars(
            enseigne in "[A-Z0-9]{2,12}",
            postcode in "[0-9]{4,5}",
            weight in 0_i64..30_000_i64,
            key in "[A-Za-z0-9]{4,24}"
        ) {
            let params = Wsi4SearchParams::for_postcode_search(
                &enseigne, "FR", &postcode, None, weight, METHOD_RELAY, 10
            );
            let sig = params.compute_security_key(&key);
            prop_assert_eq!(sig.len(), 32);
            prop_assert!(sig.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')));
        }

        #[test]
        fn arbitrary_xml_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_wsi4_response(&bytes, METHOD_RELAY, 1000, date!(2026 - 12 - 14), true);
        }

        #[test]
        fn arbitrary_opening_slots_never_panic(entries in proptest::collection::vec(".{0,8}", 0..6)) {
            let slots = soap::parse_opening_slots(&entries);
            for slot in slots {
                prop_assert!(slot.closes > slot.opens);
            }
        }
    }

    /// Separate live DIAGNOSTIC against Mondial Relay API1 with the published V-5.14 test
    /// credentials (`BDTEST13` / `TestAPI1key`, overridable through
    /// `GELYAN_MONDIAL_RELAY_LIVE_ENSEIGNE` / `GELYAN_MONDIAL_RELAY_LIVE_PRIVATE_KEY`).
    ///
    /// It prints only the numeric global `STAT`. What it proves: the SOAP envelope reaches the
    /// carrier and is answered with a structured status. A `97` (invalid security key) fails the
    /// test; `95` (account not activated) or `0` are accepted outcomes. The published status table
    /// does not state whether activation is checked before the signature, so `95` does NOT prove
    /// the MD5 signature, nor search, sorting or lookup by id: only the active-account test does.
    #[tokio::test]
    #[ignore = "calls live Mondial Relay API1 service; run with --ignored"]
    async fn live_api1_public_credentials_diagnostic() {
        let enseigne = std::env::var("GELYAN_MONDIAL_RELAY_LIVE_ENSEIGNE")
            .unwrap_or_else(|_| "BDTEST13".to_owned());
        let private_key = std::env::var("GELYAN_MONDIAL_RELAY_LIVE_PRIVATE_KEY")
            .unwrap_or_else(|_| "TestAPI1key".to_owned());
        let cfg = MondialRelayConfig {
            enabled: true,
            enseigne: Some(enseigne),
            private_key: Some(private_key),
            ..MondialRelayConfig::default()
        };
        let carrier = MondialRelayCarrier::new(cfg).expect("carrier");
        let stat = carrier
            .probe_api1_stat("FR", "75011")
            .await
            .expect("live API1 must answer with HTTP 200 and a SOAP body")
            .expect("live API1 answer must carry a numeric global STAT");
        println!("mondial_relay API1 diagnostic: STAT={stat}");
        assert_ne!(
            stat, 97,
            "STAT 97: the carrier refused the MD5 security key (signature error)"
        );
        assert!(
            matches!(stat, 0 | 95),
            "unexpected STAT {stat}: expected 0 (active account) or 95 (account not activated)"
        );
    }

    /// Full live acceptance on an ACTIVE API1 merchant account only: search `75011`, check the
    /// distance order, then look the first point up by id with the same parcel weight.
    ///
    /// Requires `GELYAN_MONDIAL_RELAY_LIVE_ENSEIGNE` and `GELYAN_MONDIAL_RELAY_LIVE_PRIVATE_KEY`
    /// (no defaults: the public test account is not activated and cannot pass this test).
    #[tokio::test]
    #[ignore = "calls live Mondial Relay API1 with an active merchant account; run with --ignored"]
    async fn live_api1_active_account_search_75011_and_lookup_by_id() {
        let (Ok(enseigne), Ok(private_key)) = (
            std::env::var("GELYAN_MONDIAL_RELAY_LIVE_ENSEIGNE"),
            std::env::var("GELYAN_MONDIAL_RELAY_LIVE_PRIVATE_KEY"),
        ) else {
            panic!(
                "set GELYAN_MONDIAL_RELAY_LIVE_ENSEIGNE and GELYAN_MONDIAL_RELAY_LIVE_PRIVATE_KEY to an ACTIVE API1 account"
            );
        };
        let cfg = MondialRelayConfig {
            enabled: true,
            enseigne: Some(enseigne),
            private_key: Some(private_key),
            ..MondialRelayConfig::default()
        };
        let carrier = MondialRelayCarrier::new(cfg).expect("carrier");
        let ch = Uuid::now_v7();
        let st = Uuid::now_v7();
        let points = carrier
            .search_pickup_points(
                ch,
                st,
                &PickupPointSearch {
                    carrier_code: MONDIAL_RELAY_CARRIER_CODE.to_owned(),
                    method_code: METHOD_RELAY.to_owned(),
                    country_code: "FR".to_owned(),
                    postcode: "75011".to_owned(),
                    city: None,
                    total_weight_grams: 1_000,
                    max_results: 10,
                },
            )
            .await
            .expect("live API1 search for 75011 should succeed");
        assert!(!points.is_empty(), "expected at least one relay in 75011");
        assert!(points.len() <= 10);
        for pair in points.windows(2) {
            let d0 = pair[0].distance_meters.unwrap_or(u32::MAX);
            let d1 = pair[1].distance_meters.unwrap_or(u32::MAX);
            assert!(d0 <= d1, "points must be sorted by distance");
        }

        let first = &points[0];
        let fetched = carrier
            .get_pickup_point(ch, st, METHOD_RELAY, &first.country_code, &first.id, 1_000)
            .await
            .expect("live API1 lookup by id should succeed")
            .expect("first point must be found by id");
        assert_eq!(fetched.id, first.id);
        assert_eq!(fetched.postcode, first.postcode);
        assert_eq!(fetched.country_code, "FR");
    }
}

#[cfg(test)]
mod label_tests;
