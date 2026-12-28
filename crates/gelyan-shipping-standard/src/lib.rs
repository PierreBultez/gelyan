#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

//! Official Gelyan Standard Shipping Module (`gelyan-shipping-standard`, zero Axum).
//!
//! Provides declarative channel-scoped configuration and deterministic rate quoting for:
//! 1. **Flat Rate** (`method_code = "flat_rate"`): fixed price per order.
//! 2. **Free Shipping Threshold** (`method_code = "free_shipping"`): `0.00` when cart merchandise
//!    subtotal meets or exceeds the configured minimum amount.
//! 3. **EU Table Rates** (`table_rates.rows`): declarative table matching destination country
//!    (exact ISO alpha-2 code, `"EU"` wildcard for EU Member States, or `"*"` international
//!    fallback), cart weight band in grams (`min_weight_grams..=max_weight_grams`), and order
//!    amount band (`min_order_amount..=max_order_amount`). The most precise destination that has a
//!    rate for the cart wins: a country with its own row is never offered the `"EU"` or `"*"` rate.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_ext::{
    ConfigResolver, DeliveryMethodSummary, GelyanModule, RecordedSettings, ShippingCarrier,
    ShippingRateQuote, ShippingRateRequest,
};
use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, GelyanError, Money, Scope, ScopeLevel, round_currency,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

/// Stable module identifier registered in `GelyanRegistry` and `config_values`.
pub const SHIPPING_STANDARD_MODULE_ID: &str = "shipping_standard";
/// Stable carrier code stored in `carts.shipping_carrier_code` and `orders.shipping_carrier_code`.
pub const SHIPPING_STANDARD_CARRIER_CODE: &str = "standard";

pub const METHOD_FLAT_RATE: &str = "flat_rate";
pub const METHOD_FREE_SHIPPING: &str = "free_shipping";

pub const CONFIG_ENABLED: &str = "enabled";
pub const CONFIG_FLAT_RATE_ENABLED: &str = "flat_rate.enabled";
pub const CONFIG_FLAT_RATE_TITLE: &str = "flat_rate.title";
pub const CONFIG_FLAT_RATE_PRICE: &str = "flat_rate.price";
pub const CONFIG_FLAT_RATE_ALLOWED_COUNTRIES: &str = "flat_rate.allowed_countries";
pub const CONFIG_FLAT_RATE_MAX_WEIGHT_GRAMS: &str = "flat_rate.max_weight_grams";
pub const CONFIG_FREE_SHIPPING_ENABLED: &str = "free_shipping.enabled";
pub const CONFIG_FREE_SHIPPING_TITLE: &str = "free_shipping.title";
pub const CONFIG_FREE_SHIPPING_MIN_AMOUNT: &str = "free_shipping.min_order_amount";
pub const CONFIG_FREE_SHIPPING_ALLOWED_COUNTRIES: &str = "free_shipping.allowed_countries";
pub const CONFIG_FREE_SHIPPING_MAX_WEIGHT_GRAMS: &str = "free_shipping.max_weight_grams";
pub const CONFIG_TABLE_RATES_ENABLED: &str = "table_rates.enabled";
pub const CONFIG_TABLE_RATES_ROWS: &str = "table_rates.rows";

/// Default maximum parcel weight (30 kg) for flat-rate and free-shipping offers.
pub const DEFAULT_STANDARD_MAX_WEIGHT_GRAMS: i64 = 30_000;

/// Single declarative EU / international table-rate rule row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRateRow {
    /// Destination matcher: ISO 3166-1 alpha-2 country code (e.g. `"FR"`, `"DE"`, `"GP"`),
    /// `"DOM"` (French overseas departments GP/MQ/GF/RE/YT), `"EU"` (EU VAT territory),
    /// or `"*"` (fallback for any country).
    pub country_code: String,
    /// Stable method code exposed for this rate band (e.g. `"eu_standard"`, `"eu_express"`, `"dom_outremer"`).
    /// Must not reuse reserved codes `"flat_rate"` or `"free_shipping"`.
    pub method_code: String,
    /// Human-readable label shown at checkout.
    pub title: String,
    /// Optional delivery detail shown under the method title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Inclusive minimum weight in grams (`0` = no minimum).
    #[serde(default)]
    pub min_weight_grams: i64,
    /// Optional inclusive maximum weight in grams (`None` = unbounded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_weight_grams: Option<i64>,
    /// Inclusive minimum cart merchandise amount as decimal string (e.g. `"0.00"`).
    #[serde(default = "default_zero_decimal_str")]
    pub min_order_amount: String,
    /// Optional inclusive maximum cart merchandise amount as decimal string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_order_amount: Option<String>,
    /// Shipping rate price as decimal string (strictly string, never float; e.g. `"9.90"`).
    pub price: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_days_min: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_days_max: Option<u16>,
}

fn default_zero_decimal_str() -> String {
    "0.00".to_owned()
}

fn default_domestic_allowed_countries() -> Vec<String> {
    vec!["FR".to_owned(), "MC".to_owned()]
}

fn default_max_weight_grams() -> Option<i64> {
    Some(DEFAULT_STANDARD_MAX_WEIGHT_GRAMS)
}

/// Startup / resolved runtime configuration for [`StandardShippingCarrier`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandardShippingConfig {
    pub enabled: bool,
    pub flat_rate_enabled: bool,
    pub flat_rate_title: String,
    pub flat_rate_price: Decimal,
    #[serde(default = "default_domestic_allowed_countries")]
    pub flat_rate_allowed_countries: Vec<String>,
    #[serde(default = "default_max_weight_grams")]
    pub flat_rate_max_weight_grams: Option<i64>,
    pub free_shipping_enabled: bool,
    pub free_shipping_title: String,
    pub free_shipping_min_order_amount: Decimal,
    #[serde(default = "default_domestic_allowed_countries")]
    pub free_shipping_allowed_countries: Vec<String>,
    #[serde(default = "default_max_weight_grams")]
    pub free_shipping_max_weight_grams: Option<i64>,
    pub table_rates_enabled: bool,
    pub table_rates: Vec<TableRateRow>,
}

impl Default for StandardShippingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            flat_rate_enabled: true,
            flat_rate_title: "Livraison standard".to_owned(),
            flat_rate_price: Decimal::new(690, 2),
            flat_rate_allowed_countries: default_domestic_allowed_countries(),
            flat_rate_max_weight_grams: default_max_weight_grams(),
            free_shipping_enabled: true,
            free_shipping_title: "Livraison offerte".to_owned(),
            free_shipping_min_order_amount: Decimal::new(8000, 2),
            free_shipping_allowed_countries: default_domestic_allowed_countries(),
            free_shipping_max_weight_grams: default_max_weight_grams(),
            table_rates_enabled: true,
            table_rates: default_eu_table_rates(),
        }
    }
}

/// Returns `true` when `country_code` (uppercase ISO-2) is a French overseas department (DOM).
fn is_french_dom(country_code: &str) -> bool {
    matches!(country_code, "GP" | "MQ" | "GF" | "RE" | "YT")
}

/// Validate a single country matcher (`"*"`, `"EU"`, `"DOM"`, or 2-letter ISO-3166 alpha-2).
fn is_valid_country_matcher(raw: &str) -> bool {
    let trimmed = raw.trim().to_ascii_uppercase();
    if trimmed == "*" || trimmed == "EU" || trimmed == "DOM" {
        return true;
    }
    trimmed.len() == 2 && trimmed.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Returns `true` if `dest_country` matches any entry in `allowed_countries`.
/// An empty list restricts nothing (equivalent to `["*"]`).
fn matches_allowed_countries(
    allowed: &[String],
    dest_country: &str,
    dest_is_eu_vat_territory: bool,
) -> bool {
    if allowed.is_empty() {
        return true;
    }
    allowed.iter().any(|entry| {
        let m = entry.trim().to_ascii_uppercase();
        m == "*"
            || m == dest_country
            || (m == "DOM" && is_french_dom(dest_country))
            || (m == "EU" && dest_is_eu_vat_territory)
    })
}

fn parse_allowed_countries_value(
    val: &serde_json::Value,
    field_path: &str,
) -> Result<Vec<String>, GelyanError> {
    let raw_items: Vec<String> = match val {
        serde_json::Value::String(s) => s
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| t.to_ascii_uppercase())
            .collect(),
        serde_json::Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    let mut fields = BTreeMap::new();
                    fields.insert(
                        field_path.to_owned(),
                        vec!["every country matcher entry must be a string".to_owned()],
                    );
                    return Err(GelyanError::Validation {
                        code: "invalid_shipping_config".to_owned(),
                        message: "invalid standard shipping configuration".to_owned(),
                        fields,
                    });
                };
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_ascii_uppercase());
                }
            }
            out
        }
        _ => {
            let mut fields = BTreeMap::new();
            fields.insert(
                field_path.to_owned(),
                vec![
                    "must be a comma-separated string (e.g. 'FR,MC') or array of country codes"
                        .to_owned(),
                ],
            );
            return Err(GelyanError::Validation {
                code: "invalid_shipping_config".to_owned(),
                message: "invalid standard shipping configuration".to_owned(),
                fields,
            });
        }
    };
    Ok(raw_items)
}

fn parse_max_weight_value(
    val: &serde_json::Value,
    field_path: &str,
) -> Result<Option<i64>, GelyanError> {
    if val.is_null() {
        return Ok(None);
    }
    let Some(n) = val.as_i64() else {
        let mut fields = BTreeMap::new();
        fields.insert(
            field_path.to_owned(),
            vec!["must be an integer >= 0 (0 = unlimited)".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "invalid_shipping_config".to_owned(),
            message: "invalid standard shipping configuration".to_owned(),
            fields,
        });
    };
    if n < 0 {
        let mut fields = BTreeMap::new();
        fields.insert(
            field_path.to_owned(),
            vec!["must be >= 0 (0 = unlimited)".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "invalid_shipping_config".to_owned(),
            message: "invalid standard shipping configuration".to_owned(),
            fields,
        });
    }
    Ok(if n == 0 { None } else { Some(n) })
}

/// Default French + European Union + DOM table-rate matrix covering weight and order amount bands.
#[must_use]
pub fn default_eu_table_rates() -> Vec<TableRateRow> {
    vec![
        TableRateRow {
            country_code: "FR".to_owned(),
            method_code: "fr_colis_suivi".to_owned(),
            title: "Colis suivi France métropolitaine (≤ 2 kg)".to_owned(),
            description: Some("Livraison suivie à domicile en 2 à 3 jours ouvrés.".to_owned()),
            min_weight_grams: 0,
            max_weight_grams: Some(2_000),
            min_order_amount: "0.00".to_owned(),
            max_order_amount: None,
            price: "5.90".to_owned(),
            estimated_days_min: Some(2),
            estimated_days_max: Some(3),
        },
        TableRateRow {
            country_code: "FR".to_owned(),
            method_code: "fr_colis_suivi".to_owned(),
            title: "Colis suivi France métropolitaine (> 2 kg)".to_owned(),
            description: Some("Livraison suivie colis lourd en 2 à 4 jours ouvrés.".to_owned()),
            min_weight_grams: 2_001,
            max_weight_grams: Some(30_000),
            min_order_amount: "0.00".to_owned(),
            max_order_amount: None,
            price: "11.90".to_owned(),
            estimated_days_min: Some(2),
            estimated_days_max: Some(4),
        },
        TableRateRow {
            country_code: "EU".to_owned(),
            method_code: "eu_standard".to_owned(),
            title: "Livraison Union européenne (≤ 2 kg)".to_owned(),
            description: Some("Livraison suivie vers l'UE en 3 à 6 jours ouvrés.".to_owned()),
            min_weight_grams: 0,
            max_weight_grams: Some(2_000),
            min_order_amount: "0.00".to_owned(),
            max_order_amount: None,
            price: "12.90".to_owned(),
            estimated_days_min: Some(3),
            estimated_days_max: Some(6),
        },
        TableRateRow {
            country_code: "EU".to_owned(),
            method_code: "eu_standard".to_owned(),
            title: "Livraison Union européenne (> 2 kg)".to_owned(),
            description: Some("Livraison suivie colis lourd vers l'UE.".to_owned()),
            min_weight_grams: 2_001,
            max_weight_grams: Some(30_000),
            min_order_amount: "0.00".to_owned(),
            max_order_amount: None,
            price: "19.90".to_owned(),
            estimated_days_min: Some(4),
            estimated_days_max: Some(7),
        },
        TableRateRow {
            country_code: "DOM".to_owned(),
            method_code: "dom_outremer".to_owned(),
            title: "Livraison Outre-mer (DOM)".to_owned(),
            description: Some(
                "Livraison suivie outre-mer (GP, MQ, GF, RE, YT) en 5 à 10 jours ouvrés."
                    .to_owned(),
            ),
            min_weight_grams: 0,
            max_weight_grams: Some(10_000),
            min_order_amount: "0.00".to_owned(),
            max_order_amount: None,
            price: "16.90".to_owned(),
            estimated_days_min: Some(5),
            estimated_days_max: Some(10),
        },
        TableRateRow {
            country_code: "*".to_owned(),
            method_code: "international_standard".to_owned(),
            title: "Livraison internationale suivie".to_owned(),
            description: Some("Expédition internationale suivie hors UE.".to_owned()),
            min_weight_grams: 0,
            max_weight_grams: Some(20_000),
            min_order_amount: "0.00".to_owned(),
            max_order_amount: None,
            price: "24.90".to_owned(),
            estimated_days_min: Some(5),
            estimated_days_max: Some(12),
        },
    ]
}

impl StandardShippingConfig {
    /// Validate configuration invariants (non-negative prices, valid matchers, no reserved method codes).
    pub fn validate(&self) -> Result<(), GelyanError> {
        let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if self.flat_rate_price < Decimal::ZERO {
            fields.insert(
                CONFIG_FLAT_RATE_PRICE.to_owned(),
                vec!["must be >= 0".to_owned()],
            );
        }
        if let Some(max_w) = self.flat_rate_max_weight_grams
            && max_w < 0
        {
            fields.insert(
                CONFIG_FLAT_RATE_MAX_WEIGHT_GRAMS.to_owned(),
                vec!["must be >= 0".to_owned()],
            );
        }
        if let Some(bad) = self
            .flat_rate_allowed_countries
            .iter()
            .find(|c| !is_valid_country_matcher(c))
        {
            fields.insert(
                CONFIG_FLAT_RATE_ALLOWED_COUNTRIES.to_owned(),
                vec![format!(
                    "invalid country matcher '{bad}'; expected ISO-2 code, 'EU', 'DOM', or '*'"
                )],
            );
        }
        if self.free_shipping_min_order_amount < Decimal::ZERO {
            fields.insert(
                CONFIG_FREE_SHIPPING_MIN_AMOUNT.to_owned(),
                vec!["must be >= 0".to_owned()],
            );
        }
        if let Some(max_w) = self.free_shipping_max_weight_grams
            && max_w < 0
        {
            fields.insert(
                CONFIG_FREE_SHIPPING_MAX_WEIGHT_GRAMS.to_owned(),
                vec!["must be >= 0".to_owned()],
            );
        }
        if let Some(bad) = self
            .free_shipping_allowed_countries
            .iter()
            .find(|c| !is_valid_country_matcher(c))
        {
            fields.insert(
                CONFIG_FREE_SHIPPING_ALLOWED_COUNTRIES.to_owned(),
                vec![format!(
                    "invalid country matcher '{bad}'; expected ISO-2 code, 'EU', 'DOM', or '*'"
                )],
            );
        }
        for (idx, row) in self.table_rates.iter().enumerate() {
            if !is_valid_country_matcher(&row.country_code) {
                fields.insert(
                    format!("table_rates[{idx}].country_code"),
                    vec!["must be a 2-letter ISO country code, 'EU', 'DOM', or '*'".to_owned()],
                );
            }
            let method_trimmed = row.method_code.trim();
            if method_trimmed.is_empty() {
                fields.insert(
                    format!("table_rates[{idx}].method_code"),
                    vec!["must not be empty".to_owned()],
                );
            } else if method_trimmed.eq_ignore_ascii_case(METHOD_FLAT_RATE)
                || method_trimmed.eq_ignore_ascii_case(METHOD_FREE_SHIPPING)
            {
                fields.insert(
                    format!("table_rates[{idx}].method_code"),
                    vec![format!(
                        "method_code '{method_trimmed}' is reserved for built-in flat_rate/free_shipping methods"
                    )],
                );
            }
            if Decimal::from_str(row.price.trim())
                .map(|p| p < Decimal::ZERO)
                .unwrap_or(true)
            {
                fields.insert(
                    format!("table_rates[{idx}].price"),
                    vec!["must be a non-negative decimal string".to_owned()],
                );
            }
            let min_amt_parsed = Decimal::from_str(row.min_order_amount.trim()).ok();
            if min_amt_parsed.map(|v| v < Decimal::ZERO).unwrap_or(true) {
                fields.insert(
                    format!("table_rates[{idx}].min_order_amount"),
                    vec!["must be a non-negative decimal string".to_owned()],
                );
            }
            if let Some(max_raw) = row.max_order_amount.as_deref() {
                match Decimal::from_str(max_raw.trim()) {
                    Ok(max_v) if max_v >= Decimal::ZERO => {
                        if let Some(min_v) = min_amt_parsed
                            && max_v < min_v
                        {
                            fields.insert(
                                format!("table_rates[{idx}].max_order_amount"),
                                vec!["must be >= min_order_amount".to_owned()],
                            );
                        }
                    }
                    _ => {
                        fields.insert(
                            format!("table_rates[{idx}].max_order_amount"),
                            vec!["must be a non-negative decimal string".to_owned()],
                        );
                    }
                }
            }
            if row.min_weight_grams < 0 {
                fields.insert(
                    format!("table_rates[{idx}].min_weight_grams"),
                    vec!["must be >= 0".to_owned()],
                );
            }
            if let Some(max_w) = row.max_weight_grams
                && max_w < row.min_weight_grams
            {
                fields.insert(
                    format!("table_rates[{idx}].max_weight_grams"),
                    vec!["must be >= min_weight_grams".to_owned()],
                );
            }
        }
        if !fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "invalid_shipping_config".to_owned(),
                message: "invalid standard shipping configuration".to_owned(),
                fields,
            });
        }
        Ok(())
    }
}

/// Official Gelyan standard shipping carrier (`Flat Rate` + `Free Shipping` + `EU Table Rates`).
#[derive(Clone)]
pub struct StandardShippingCarrier {
    config: StandardShippingConfig,
    config_resolver: Option<Arc<dyn ConfigResolver>>,
}

impl std::fmt::Debug for StandardShippingCarrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StandardShippingCarrier")
            .field("enabled", &self.config.enabled)
            .field("has_config_resolver", &self.config_resolver.is_some())
            .finish()
    }
}

impl StandardShippingCarrier {
    /// Construct a validated [`StandardShippingCarrier`] from explicit startup defaults.
    pub fn new(config: StandardShippingConfig) -> Result<Self, GelyanError> {
        config.validate()?;
        Ok(Self {
            config,
            config_resolver: None,
        })
    }

    /// Construct a [`StandardShippingCarrier`] with default FR/EU retail shipping rates.
    #[must_use]
    pub fn with_defaults() -> Self {
        Self {
            config: StandardShippingConfig::default(),
            config_resolver: None,
        }
    }

    /// Attach a live multi-scope [`ConfigResolver`] so Admin config changes apply without restart.
    #[must_use]
    pub fn with_config_resolver(mut self, resolver: Arc<dyn ConfigResolver>) -> Self {
        self.config_resolver = Some(resolver);
        self
    }

    /// Declarative configuration schema rendered automatically by the Angular v22 Admin UI.
    #[must_use]
    pub fn config_section_schema_with_defaults(
        defaults: &StandardShippingConfig,
    ) -> gelyan_types::ConfigSectionSchema {
        Self::config_section_schema_with_defaults_with_metadata(defaults).into()
    }

    pub fn config_section_schema_with_defaults_with_metadata(
        defaults: &StandardShippingConfig,
    ) -> ConfigSectionSchemaWithMetadata {
        let fr = |label: &str, desc: Option<&str>| {
            BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
        };
        let default_rows =
            serde_json::to_value(&defaults.table_rates).unwrap_or_else(|_| json!([]));
        ConfigSectionSchemaWithMetadata {
            module_id: SHIPPING_STANDARD_MODULE_ID.to_owned(),
            section_id: "rates".to_owned(),
            label: "Standard Shipping (Flat Rate, Free Shipping & EU Table Rates)".to_owned(),
            description: Some(
                "Configure flat rate, free shipping threshold, and EU table rates by country, weight (grams), and order amount."
                    .to_owned(),
            ),
            scope_level: ScopeLevel::Channel,
            category: ConfigSectionCategory::Shipping,
            order: 10,
            i18n: fr(
                "Livraison standard",
                Some("Tarif forfaitaire, livraison offerte au-delà d'un seuil et grille tarifaire UE par pays et poids."),
            ),
            fields: vec![
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_ENABLED.to_owned(),
                    label: "Enable standard shipping".to_owned(),
                    description: Some("Enable this carrier for the current channel.".to_owned()),
                    field_type: ConfigFieldType::Boolean,
                    required: true,
                    default_value: Some(json!(defaults.enabled)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Activé",
                        Some("Proposer la livraison standard pour ce canal."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FLAT_RATE_ENABLED.to_owned(),
                    label: "Enable flat rate".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Boolean,
                    required: false,
                    default_value: Some(json!(defaults.flat_rate_enabled)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr("Activer le tarif forfaitaire", None),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FLAT_RATE_TITLE.to_owned(),
                    label: "Flat rate label".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Text,
                    required: false,
                    default_value: Some(json!(defaults.flat_rate_title)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr("Libellé du forfait", None),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FLAT_RATE_PRICE.to_owned(),
                    label: "Flat rate price".to_owned(),
                    description: Some("Tax-inclusive amount on TTC channels or tax-exclusive on HT channels (e.g. 6.90).".to_owned()),
                    field_type: ConfigFieldType::Decimal,
                    required: false,
                    default_value: Some(json!(round_currency(defaults.flat_rate_price, 2).to_string())),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Prix du forfait",
                        Some("Montant dans la devise du canal, TTC ou HT selon son réglage (ex. 6,90)."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FLAT_RATE_ALLOWED_COUNTRIES.to_owned(),
                    label: "Flat rate eligible countries".to_owned(),
                    description: Some("Comma-separated ISO-2 codes or wildcards ('FR,MC', 'EU', 'DOM', '*').".to_owned()),
                    field_type: ConfigFieldType::Text,
                    required: false,
                    default_value: Some(json!(defaults.flat_rate_allowed_countries.join(","))),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: true,
                    unit: None,
                    i18n: fr(
                        "Pays éligibles au forfait",
                        Some("Codes pays séparés par des virgules ou zones (FR, MC, EU, DOM, *)."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FLAT_RATE_MAX_WEIGHT_GRAMS.to_owned(),
                    label: "Flat rate maximum parcel weight".to_owned(),
                    description: Some("Maximum parcel weight in grams (0 = unlimited, default 30000 g).".to_owned()),
                    field_type: ConfigFieldType::Integer,
                    required: false,
                    default_value: Some(json!(defaults.flat_rate_max_weight_grams.unwrap_or(0))),
                    options: Vec::new(),
                    min: Some(0),
                    max: None,
                    advanced: true,
                    unit: Some("g".to_owned()),
                    i18n: fr(
                        "Poids maximum du forfait",
                        Some("Poids colis maximum en grammes (0 = illimité, défaut : 30 000 g)."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FREE_SHIPPING_ENABLED.to_owned(),
                    label: "Enable free shipping threshold".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Boolean,
                    required: false,
                    default_value: Some(json!(defaults.free_shipping_enabled)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr("Activer la livraison offerte au-delà d'un seuil", None),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FREE_SHIPPING_TITLE.to_owned(),
                    label: "Free shipping label".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Text,
                    required: false,
                    default_value: Some(json!(defaults.free_shipping_title)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr("Libellé livraison offerte", None),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FREE_SHIPPING_MIN_AMOUNT.to_owned(),
                    label: "Minimum order amount for free shipping".to_owned(),
                    description: Some("Minimum merchandise subtotal unlocking free shipping (e.g. 80.00).".to_owned()),
                    field_type: ConfigFieldType::Decimal,
                    required: false,
                    default_value: Some(json!(
                        round_currency(defaults.free_shipping_min_order_amount, 2).to_string()
                    )),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Seuil minimum pour livraison offerte",
                        Some("Sous-total minimum dans la devise du canal pour bénéficier de la livraison gratuite (ex. 80,00)."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FREE_SHIPPING_ALLOWED_COUNTRIES.to_owned(),
                    label: "Free shipping eligible countries".to_owned(),
                    description: Some("Comma-separated ISO-2 codes or wildcards ('FR,MC', 'EU', 'DOM', '*').".to_owned()),
                    field_type: ConfigFieldType::Text,
                    required: false,
                    default_value: Some(json!(defaults.free_shipping_allowed_countries.join(","))),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: true,
                    unit: None,
                    i18n: fr(
                        "Pays éligibles à la livraison offerte",
                        Some("Codes pays séparés par des virgules ou zones (FR, MC, EU, DOM, *)."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_FREE_SHIPPING_MAX_WEIGHT_GRAMS.to_owned(),
                    label: "Free shipping maximum parcel weight".to_owned(),
                    description: Some("Maximum parcel weight in grams (0 = unlimited, default 30000 g).".to_owned()),
                    field_type: ConfigFieldType::Integer,
                    required: false,
                    default_value: Some(json!(defaults.free_shipping_max_weight_grams.unwrap_or(0))),
                    options: Vec::new(),
                    min: Some(0),
                    max: None,
                    advanced: true,
                    unit: Some("g".to_owned()),
                    i18n: fr(
                        "Poids maximum livraison offerte",
                        Some("Poids colis maximum en grammes (0 = illimité, défaut : 30 000 g)."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_TABLE_RATES_ENABLED.to_owned(),
                    label: "Enable EU table rates".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Boolean,
                    required: false,
                    default_value: Some(json!(defaults.table_rates_enabled)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr("Activer les grilles tarifaires par destination et poids", None),
                },
                ConfigFieldSchemaWithMetadata {
                    path: CONFIG_TABLE_RATES_ROWS.to_owned(),
                    label: "EU table rates".to_owned(),
                    description: Some(
                        "Shipping rules by country ('FR', 'DE', 'DOM', 'EU', '*'), method code, weight bounds (g), order amount bounds, and price."
                            .to_owned(),
                    ),
                    field_type: ConfigFieldType::JsonTable,
                    required: false,
                    default_value: Some(default_rows),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Grille tarifaire UE",
                        Some("Règles par pays ou zone (FR, DE, DOM, EU, *), tranches de poids en grammes, montant de commande et tarif."),
                    ),
                },
            ],
        }
    }

    fn apply_overrides(
        &self,
        overrides: &BTreeMap<String, serde_json::Value>,
    ) -> Result<StandardShippingConfig, GelyanError> {
        Self::overrides_on(self.config.clone(), overrides)
    }

    /// `overrides` applied on top of `base`, then validated.
    fn overrides_on(
        mut cfg: StandardShippingConfig,
        overrides: &BTreeMap<String, serde_json::Value>,
    ) -> Result<StandardShippingConfig, GelyanError> {
        let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();

        if let Some(v) = overrides.get(CONFIG_ENABLED) {
            match v.as_bool() {
                Some(b) => cfg.enabled = b,
                None => {
                    fields.insert(
                        CONFIG_ENABLED.to_owned(),
                        vec!["must be a boolean".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_FLAT_RATE_ENABLED) {
            match v.as_bool() {
                Some(b) => cfg.flat_rate_enabled = b,
                None => {
                    fields.insert(
                        CONFIG_FLAT_RATE_ENABLED.to_owned(),
                        vec!["must be a boolean".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides
            .get(CONFIG_FLAT_RATE_TITLE)
            .and_then(serde_json::Value::as_str)
            && !v.trim().is_empty()
        {
            cfg.flat_rate_title = v.trim().to_owned();
        }
        if let Some(v) = overrides.get(CONFIG_FLAT_RATE_PRICE) {
            match v.as_str().and_then(|s| Decimal::from_str(s.trim()).ok()) {
                Some(dec) => cfg.flat_rate_price = dec,
                None => {
                    fields.insert(
                        CONFIG_FLAT_RATE_PRICE.to_owned(),
                        vec!["must be a valid decimal string".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_FLAT_RATE_ALLOWED_COUNTRIES) {
            match parse_allowed_countries_value(v, CONFIG_FLAT_RATE_ALLOWED_COUNTRIES) {
                Ok(list) => cfg.flat_rate_allowed_countries = list,
                Err(GelyanError::Validation { fields: err_f, .. }) => fields.extend(err_f),
                Err(err) => return Err(err),
            }
        }
        if let Some(v) = overrides.get(CONFIG_FLAT_RATE_MAX_WEIGHT_GRAMS) {
            match parse_max_weight_value(v, CONFIG_FLAT_RATE_MAX_WEIGHT_GRAMS) {
                Ok(max_w) => cfg.flat_rate_max_weight_grams = max_w,
                Err(GelyanError::Validation { fields: err_f, .. }) => fields.extend(err_f),
                Err(err) => return Err(err),
            }
        }
        if let Some(v) = overrides.get(CONFIG_FREE_SHIPPING_ENABLED) {
            match v.as_bool() {
                Some(b) => cfg.free_shipping_enabled = b,
                None => {
                    fields.insert(
                        CONFIG_FREE_SHIPPING_ENABLED.to_owned(),
                        vec!["must be a boolean".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides
            .get(CONFIG_FREE_SHIPPING_TITLE)
            .and_then(serde_json::Value::as_str)
            && !v.trim().is_empty()
        {
            cfg.free_shipping_title = v.trim().to_owned();
        }
        if let Some(v) = overrides.get(CONFIG_FREE_SHIPPING_MIN_AMOUNT) {
            match v.as_str().and_then(|s| Decimal::from_str(s.trim()).ok()) {
                Some(dec) => cfg.free_shipping_min_order_amount = dec,
                None => {
                    fields.insert(
                        CONFIG_FREE_SHIPPING_MIN_AMOUNT.to_owned(),
                        vec!["must be a valid decimal string".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_FREE_SHIPPING_ALLOWED_COUNTRIES) {
            match parse_allowed_countries_value(v, CONFIG_FREE_SHIPPING_ALLOWED_COUNTRIES) {
                Ok(list) => cfg.free_shipping_allowed_countries = list,
                Err(GelyanError::Validation { fields: err_f, .. }) => fields.extend(err_f),
                Err(err) => return Err(err),
            }
        }
        if let Some(v) = overrides.get(CONFIG_FREE_SHIPPING_MAX_WEIGHT_GRAMS) {
            match parse_max_weight_value(v, CONFIG_FREE_SHIPPING_MAX_WEIGHT_GRAMS) {
                Ok(max_w) => cfg.free_shipping_max_weight_grams = max_w,
                Err(GelyanError::Validation { fields: err_f, .. }) => fields.extend(err_f),
                Err(err) => return Err(err),
            }
        }
        if let Some(v) = overrides.get(CONFIG_TABLE_RATES_ENABLED) {
            match v.as_bool() {
                Some(b) => cfg.table_rates_enabled = b,
                None => {
                    fields.insert(
                        CONFIG_TABLE_RATES_ENABLED.to_owned(),
                        vec!["must be a boolean".to_owned()],
                    );
                }
            }
        }
        if let Some(raw_rows) = overrides.get(CONFIG_TABLE_RATES_ROWS) {
            match serde_json::from_value::<Vec<TableRateRow>>(raw_rows.clone()) {
                Ok(parsed) => cfg.table_rates = parsed,
                Err(err) => {
                    fields.insert(
                        CONFIG_TABLE_RATES_ROWS.to_owned(),
                        vec![format!("invalid table_rates rows JSON: {err}")],
                    );
                }
            }
        }

        if !fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "invalid_shipping_config".to_owned(),
                message: "invalid standard shipping configuration".to_owned(),
                fields,
            });
        }

        cfg.validate()?;
        Ok(cfg)
    }

    async fn resolve_config_for_channel(
        &self,
        channel_id: Uuid,
    ) -> Result<StandardShippingConfig, GelyanError> {
        let Some(resolver) = &self.config_resolver else {
            return Ok(self.config.clone());
        };

        let scope = Scope::Channel(channel_id);
        let overrides = resolver
            .get_module_values(scope, SHIPPING_STANDARD_MODULE_ID)
            .await?;

        self.apply_overrides(&overrides)
    }

    /// Settings recorded at one instant, on top of the startup values recorded with them (review
    /// P14I-038). `None` when no startup values were recorded: the record cannot tell.
    fn recorded_config(
        settings: &RecordedSettings,
        channel_id: Uuid,
    ) -> Option<Result<StandardShippingConfig, GelyanError>> {
        let startup: StandardShippingConfig =
            serde_json::from_value(settings.startup(SHIPPING_STANDARD_MODULE_ID)?.clone()).ok()?;
        Some(Self::overrides_on(
            startup,
            &settings.values(SHIPPING_STANDARD_MODULE_ID, channel_id, None),
        ))
    }

    /// Pure deterministic rate evaluation given an already-resolved [`StandardShippingConfig`].
    pub fn evaluate_rates(
        cfg: &StandardShippingConfig,
        request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        if !cfg.enabled || request.item_count == 0 {
            return Ok(Vec::new());
        }

        let order_amount = if request.channel_tax_included {
            request.subtotal_incl_tax
        } else {
            request.subtotal_excl_tax
        };
        let dest_country = request.destination_country.trim().to_ascii_uppercase();
        let d = request.currency_minor_units;
        let locale = if request.store_locale.trim().is_empty() {
            "fr-FR"
        } else {
            request.store_locale.trim()
        };

        let mut quotes = Vec::new();

        // 1. Free Shipping threshold (restricted by eligible countries & parcel max weight)
        let free_country_ok = matches_allowed_countries(
            &cfg.free_shipping_allowed_countries,
            &dest_country,
            request.destination_is_eu_vat_territory,
        );
        let free_weight_ok = cfg
            .free_shipping_max_weight_grams
            .is_none_or(|max_w| request.total_weight_grams <= max_w);
        if cfg.free_shipping_enabled
            && free_country_ok
            && free_weight_ok
            && order_amount >= cfg.free_shipping_min_order_amount
        {
            let formatted_threshold =
                Money::rounded(cfg.free_shipping_min_order_amount, request.currency, d)
                    .display_for_locale_with_minor_units(locale, d);
            let description = if locale.to_ascii_lowercase().starts_with("en") {
                format!("Free on orders from {formatted_threshold}")
            } else {
                format!("Offerte dès {formatted_threshold} de commande")
            };
            quotes.push(ShippingRateQuote {
                carrier_code: SHIPPING_STANDARD_CARRIER_CODE.to_owned(),
                method_code: METHOD_FREE_SHIPPING.to_owned(),
                carrier_title: "Livraison standard".to_owned(),
                method_title: cfg.free_shipping_title.clone(),
                description: Some(description),
                amount: Money::rounded(Decimal::ZERO, request.currency, d),
                price_tax_included: request.channel_tax_included,
                estimated_days_min: Some(2),
                estimated_days_max: Some(4),
                is_pickup_point: false,
                pickup_countries: Vec::new(),
            });
        }

        // 2. Flat Rate (restricted by eligible countries & parcel max weight)
        let flat_country_ok = matches_allowed_countries(
            &cfg.flat_rate_allowed_countries,
            &dest_country,
            request.destination_is_eu_vat_territory,
        );
        let flat_weight_ok = cfg
            .flat_rate_max_weight_grams
            .is_none_or(|max_w| request.total_weight_grams <= max_w);
        if cfg.flat_rate_enabled && flat_country_ok && flat_weight_ok {
            quotes.push(ShippingRateQuote {
                carrier_code: SHIPPING_STANDARD_CARRIER_CODE.to_owned(),
                method_code: METHOD_FLAT_RATE.to_owned(),
                carrier_title: "Livraison standard".to_owned(),
                method_title: cfg.flat_rate_title.clone(),
                description: Some("Tarif forfaitaire unique par commande.".to_owned()),
                amount: Money::rounded(cfg.flat_rate_price, request.currency, d),
                price_tax_included: request.channel_tax_included,
                estimated_days_min: Some(2),
                estimated_days_max: Some(4),
                is_pickup_point: false,
                pickup_countries: Vec::new(),
            });
        }

        // 3. EU Table Rates by country / weight / amount.
        // Specificity rank: exact country (3) > "DOM" (2) > "EU" VAT territory (1) > "*" fallback (0).
        // Within a distinct `method_code`, highest specificity wins, then lowest price. Between
        // methods, only those of the highest specificity are offered.
        if cfg.table_rates_enabled {
            let mut best_by_method: BTreeMap<String, (u8, Decimal, &TableRateRow)> =
                BTreeMap::new();

            for row in &cfg.table_rates {
                let matcher = row.country_code.trim().to_ascii_uppercase();
                let specificity = if matcher == dest_country {
                    3_u8
                } else if matcher == "DOM" && is_french_dom(&dest_country) {
                    2_u8
                } else if matcher == "EU" && request.destination_is_eu_vat_territory {
                    1_u8
                } else if matcher == "*" {
                    0_u8
                } else {
                    continue;
                };

                if request.total_weight_grams < row.min_weight_grams {
                    continue;
                }
                if let Some(max_w) = row.max_weight_grams
                    && request.total_weight_grams > max_w
                {
                    continue;
                }

                let min_amt =
                    Decimal::from_str(row.min_order_amount.trim()).unwrap_or(Decimal::ZERO);
                if order_amount < min_amt {
                    continue;
                }
                if let Some(max_raw) = row.max_order_amount.as_deref()
                    && let Ok(max_amt) = Decimal::from_str(max_raw.trim())
                    && order_amount > max_amt
                {
                    continue;
                }

                let Ok(price) = Decimal::from_str(row.price.trim()) else {
                    continue;
                };
                if price < Decimal::ZERO {
                    continue;
                }

                let method = row.method_code.trim().to_owned();
                let replace = match best_by_method.get(&method) {
                    None => true,
                    Some((prev_spec, prev_price, _)) => {
                        specificity > *prev_spec
                            || (specificity == *prev_spec && price < *prev_price)
                    }
                };
                if replace {
                    best_by_method.insert(method, (specificity, price, row));
                }
            }

            // « Livraison Union européenne » is not for a Paris address that has its own French rate.
            let max_specificity = best_by_method
                .values()
                .map(|(spec, _, _)| *spec)
                .max()
                .unwrap_or(0);

            for (method_code, (spec, price, row)) in best_by_method {
                if spec < max_specificity {
                    continue;
                }
                quotes.push(ShippingRateQuote {
                    carrier_code: SHIPPING_STANDARD_CARRIER_CODE.to_owned(),
                    method_code,
                    carrier_title: "Livraison standard".to_owned(),
                    method_title: row.title.clone(),
                    description: row.description.clone(),
                    amount: Money::rounded(price, request.currency, d),
                    price_tax_included: request.channel_tax_included,
                    estimated_days_min: row.estimated_days_min,
                    estimated_days_max: row.estimated_days_max,
                    is_pickup_point: false,
                    pickup_countries: Vec::new(),
                });
            }
        }

        Ok(quotes)
    }
}

impl GelyanModule for StandardShippingCarrier {
    fn id(&self) -> &'static str {
        SHIPPING_STANDARD_MODULE_ID
    }

    fn name(&self) -> &'static str {
        "Gelyan Standard Shipping"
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
        self.apply_overrides(merged_explicit).map(|_| ())
    }
}

#[async_trait]
impl ShippingCarrier for StandardShippingCarrier {
    fn code(&self) -> &'static str {
        SHIPPING_STANDARD_CARRIER_CODE
    }

    fn title(&self) -> &'static str {
        "Livraison standard"
    }

    async fn is_enabled_for_scope(
        &self,
        channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<bool, GelyanError> {
        let cfg = self.resolve_config_for_channel(channel_id).await?;
        Ok(cfg.enabled)
    }

    async fn delivery_methods(
        &self,
        channel_id: Uuid,
        _store_id: Uuid,
    ) -> Result<Vec<DeliveryMethodSummary>, GelyanError> {
        let cfg = self.resolve_config_for_channel(channel_id).await?;
        if !cfg.enabled {
            return Ok(Vec::new());
        }
        let mut methods = Vec::new();
        if cfg.flat_rate_enabled {
            methods.push(DeliveryMethodSummary {
                title: cfg.flat_rate_title.clone(),
                countries: cfg.flat_rate_allowed_countries.clone(),
            });
        }
        if cfg.free_shipping_enabled {
            methods.push(DeliveryMethodSummary {
                title: cfg.free_shipping_title.clone(),
                countries: cfg.free_shipping_allowed_countries.clone(),
            });
        }
        if cfg.table_rates_enabled {
            let mut grouped: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
            for row in &cfg.table_rates {
                let entry = grouped
                    .entry(row.method_code.clone())
                    .or_insert_with(|| (row.title.clone(), Vec::new()));
                if !entry.1.iter().any(|c| c == &row.country_code) {
                    entry.1.push(row.country_code.clone());
                }
            }
            for (_, (title, countries)) in grouped {
                methods.push(DeliveryMethodSummary { title, countries });
            }
        }
        Ok(methods)
    }

    async fn quote_rates(
        &self,
        request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        let cfg = self.resolve_config_for_channel(request.channel_id).await?;
        Self::evaluate_rates(&cfg, request)
    }

    fn recorded_defaults(&self) -> Option<(&'static str, serde_json::Value)> {
        // The startup configuration holds no credential.
        serde_json::to_value(&self.config)
            .ok()
            .map(|defaults| (SHIPPING_STANDARD_MODULE_ID, defaults))
    }

    fn quote_rates_in_record(
        &self,
        settings: &RecordedSettings,
        request: &ShippingRateRequest,
    ) -> Option<Vec<ShippingRateQuote>> {
        // Invalid settings refuse the checkout: no quote.
        let Ok(cfg) = Self::recorded_config(settings, request.channel_id)? else {
            return Some(Vec::new());
        };
        Some(Self::evaluate_rates(&cfg, request).unwrap_or_default())
    }

    fn destination_key_in_record(
        &self,
        settings: &RecordedSettings,
        channel_id: Uuid,
        _store_id: Uuid,
        country_code: &str,
        is_eu_vat_territory: bool,
    ) -> String {
        let Some(cfg) = Self::recorded_config(settings, channel_id) else {
            // Unknown conditions: the country stays a market of its own.
            return format!("?{country_code}");
        };
        let Ok(cfg) = cfg else {
            return String::new();
        };
        if !cfg.enabled {
            return String::new();
        }
        let reaches = |countries: &[String]| {
            u8::from(matches_allowed_countries(
                countries,
                country_code,
                is_eu_vat_territory,
            ))
        };
        let mut key = format!(
            "{}{}",
            reaches(&cfg.flat_rate_allowed_countries),
            reaches(&cfg.free_shipping_allowed_countries),
        );
        // Table rates rank an exact country above a group, so each match level is told apart.
        for row in cfg.table_rates.iter().filter(|_| cfg.table_rates_enabled) {
            let matcher = row.country_code.trim();
            key.push(if matcher.eq_ignore_ascii_case(country_code) {
                '3'
            } else if matcher.eq_ignore_ascii_case("DOM") && is_french_dom(country_code) {
                '2'
            } else if matcher.eq_ignore_ascii_case("EU") && is_eu_vat_territory {
                '1'
            } else if matcher == "*" {
                '0'
            } else {
                '-'
            });
        }
        key
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use gelyan_types::CurrencyCode;

    use super::*;

    fn sample_req(
        country: &str,
        is_eu_member: bool,
        is_eu_vat: bool,
        locale: &str,
        subtotal: &str,
        weight_grams: i64,
    ) -> ShippingRateRequest {
        let amt = Decimal::from_str(subtotal).unwrap();
        ShippingRateRequest {
            channel_id: Uuid::now_v7(),
            store_id: Uuid::now_v7(),
            store_locale: locale.to_owned(),
            destination_country: country.to_owned(),
            destination_postcode: None,
            destination_is_eu_member: is_eu_member,
            destination_is_eu_vat_territory: is_eu_vat,
            currency: CurrencyCode::EUR,
            currency_minor_units: 2,
            subtotal_excl_tax: amt,
            subtotal_incl_tax: amt,
            total_weight_grams: weight_grams,
            item_count: 1,
            channel_tax_included: true,
        }
    }

    #[test]
    fn config_schema_passes_validation() {
        let carrier = StandardShippingCarrier::with_defaults();
        for section in carrier.config_sections() {
            section.validate().expect("schema must validate");
        }
    }

    /// Standard shipping never creates carrier labels; the default trait methods must say so
    /// clearly instead of pretending to support labels (P1.4h).
    #[tokio::test]
    async fn standard_carrier_never_claims_label_support() {
        use gelyan_ext::{
            CancelLabelRequest, LabelError, LabelFailureReason, LabelFormat, LabelParty,
            LabelReadiness, LabelRequest,
        };
        let carrier = StandardShippingCarrier::with_defaults();
        assert!(!carrier.supports_labels());
        assert!(!carrier.supports_label_cancellation());
        assert_eq!(carrier.label_portal_url(), None);
        assert_eq!(carrier.label_tracking_url("TRACK123"), None);
        assert_eq!(
            carrier.label_readiness(Uuid::nil(), Uuid::nil()).await,
            LabelReadiness::not_supported()
        );
        assert_eq!(
            carrier.label_settings(Uuid::nil(), Uuid::nil()).await,
            Err(LabelError::Misconfigured {
                reason: LabelFailureReason::NotSupported
            })
        );
        let party = || LabelParty {
            first_name: "Test".to_owned(),
            last_name: "Standard".to_owned(),
            company: None,
            street_line1: "1 rue du Test".to_owned(),
            street_line2: None,
            postcode: "75001".to_owned(),
            city: "Paris".to_owned(),
            country_code: "FR".to_owned(),
            phone: None,
            email: None,
        };
        let request = LabelRequest {
            label_id: Uuid::nil(),
            carrier_reference: "REF_STD_1".to_owned(),
            channel_id: Uuid::nil(),
            store_id: Uuid::nil(),
            carrier_code: SHIPPING_STANDARD_CARRIER_CODE.to_owned(),
            method_code: METHOD_FLAT_RATE.to_owned(),
            weight_grams: 1_000,
            format: LabelFormat::A4,
            sender: party(),
            recipient: party(),
            pickup_point: None,
        };
        assert_eq!(
            carrier.create_label(&request).await,
            Err(LabelError::Rejected {
                reason: LabelFailureReason::NotSupported
            })
        );
        assert_eq!(
            carrier
                .cancel_label(&CancelLabelRequest {
                    label_id: Uuid::nil(),
                    channel_id: Uuid::nil(),
                    store_id: Uuid::nil(),
                    carrier_reference: "REF_STD_1".to_owned(),
                    parcel_number: "TRACK123".to_owned(),
                })
                .await,
            Err(LabelError::Rejected {
                reason: LabelFailureReason::CancelNotSupported
            })
        );
    }

    #[tokio::test]
    async fn quotes_flat_rate_free_shipping_threshold_and_eu_weight_table_rates() {
        let carrier = StandardShippingCarrier::with_defaults();

        // 1. FR order below 80.00 EUR (50.00 EUR, 500 g) -> no free shipping, flat 6.90 + FR <= 2kg 5.90
        let fr_small = carrier
            .quote_rates(&sample_req("FR", true, true, "fr-FR", "50.00", 500))
            .await
            .unwrap();
        assert!(
            fr_small
                .iter()
                .all(|q| q.method_code != METHOD_FREE_SHIPPING)
        );
        assert_eq!(
            fr_small
                .iter()
                .find(|q| q.method_code == METHOD_FLAT_RATE)
                .unwrap()
                .amount
                .amount,
            Decimal::new(690, 2)
        );
        assert_eq!(
            fr_small
                .iter()
                .find(|q| q.method_code == "fr_colis_suivi")
                .unwrap()
                .amount
                .amount,
            Decimal::new(590, 2)
        );

        // 2. FR order >= 80.00 EUR (89.90 EUR, 3500 g) -> unlocks free shipping (0.00) + heavy FR table rate (11.90)
        let fr_heavy = carrier
            .quote_rates(&sample_req("FR", true, true, "fr-FR", "89.90", 3500))
            .await
            .unwrap();
        let free_fr = fr_heavy
            .iter()
            .find(|q| q.method_code == METHOD_FREE_SHIPPING)
            .unwrap();
        assert_eq!(free_fr.amount.amount, Decimal::ZERO);
        assert!(free_fr.description.as_deref().unwrap().contains("80,00"));
        assert_eq!(
            fr_heavy
                .iter()
                .find(|q| q.method_code == "fr_colis_suivi")
                .unwrap()
                .amount
                .amount,
            Decimal::new(1190, 2)
        );

        // 2b. English store locale formats threshold in en-US (€80.00)
        let en_free = carrier
            .quote_rates(&sample_req("FR", true, true, "en-US", "90.00", 500))
            .await
            .unwrap();
        assert!(
            en_free
                .iter()
                .find(|q| q.method_code == METHOD_FREE_SHIPPING)
                .unwrap()
                .description
                .as_deref()
                .unwrap()
                .contains("€80.00")
        );

        // 2c. Overweight 80 kg parcel in FR -> rejected from flat_rate, free_shipping, AND table_rates!
        let fr_80kg = carrier
            .quote_rates(&sample_req("FR", true, true, "fr-FR", "250.00", 80_000))
            .await
            .unwrap();
        assert!(
            fr_80kg.is_empty(),
            "80kg parcel must not receive flat_rate or free_shipping capped at 30kg"
        );

        // 3. DE EU order (1500 g, 120 EUR) -> EU table rate 12.90, NO domestic flat/free shipping, NO `*`
        let de = carrier
            .quote_rates(&sample_req("DE", true, true, "fr-FR", "120.00", 1500))
            .await
            .unwrap();
        assert_eq!(
            de.iter()
                .find(|q| q.method_code == "eu_standard")
                .unwrap()
                .amount
                .amount,
            Decimal::new(1290, 2)
        );
        assert!(de.iter().all(|q| q.method_code != METHOD_FLAT_RATE));
        assert!(de.iter().all(|q| q.method_code != METHOD_FREE_SHIPPING));
        assert!(de.iter().all(|q| q.method_code != "international_standard"));

        // 4. DOM (MQ, RE) -> matches DOM wildcard (16.90), NOT EU standard, NOT domestic flat/free
        let mq = carrier
            .quote_rates(&sample_req("MQ", false, false, "fr-FR", "120.00", 1500))
            .await
            .unwrap();
        assert_eq!(
            mq.iter()
                .find(|q| q.method_code == "dom_outremer")
                .unwrap()
                .amount
                .amount,
            Decimal::new(1690, 2)
        );
        assert!(mq.iter().all(|q| q.method_code != METHOD_FLAT_RATE));
        assert!(mq.iter().all(|q| q.method_code != METHOD_FREE_SHIPPING));
        assert!(mq.iter().all(|q| q.method_code != "eu_standard"));

        // 5. US non-EU order (120 EUR) -> matches `*` international 24.90 ONLY (no flat/free!)
        let us = carrier
            .quote_rates(&sample_req("US", false, false, "fr-FR", "120.00", 1000))
            .await
            .unwrap();
        assert_eq!(us.len(), 1);
        assert_eq!(us[0].method_code, "international_standard");
        assert_eq!(us[0].amount.amount, Decimal::new(2490, 2));
    }

    #[test]
    fn validate_config_rejects_invalid_json_reserved_codes_and_bad_matchers() {
        let carrier = StandardShippingCarrier::with_defaults();

        // Malformed table_rates.rows JSON must return 422 instead of silently falling back
        let mut bad_rows = BTreeMap::new();
        bad_rows.insert(
            CONFIG_TABLE_RATES_ROWS.to_owned(),
            json!([{"country_code": "FR"}]),
        );
        assert!(matches!(
            carrier.validate_config(Scope::Global, &bad_rows),
            Err(GelyanError::Validation { code, .. }) if code == "invalid_shipping_config"
        ));

        // Reserved method_code `flat_rate` inside table_rates must be rejected
        let mut reserved = BTreeMap::new();
        reserved.insert(
            CONFIG_TABLE_RATES_ROWS.to_owned(),
            json!([{
                "country_code": "FR",
                "method_code": "flat_rate",
                "title": "Shadow flat rate",
                "price": "1.00"
            }]),
        );
        assert!(matches!(
            carrier.validate_config(Scope::Global, &reserved),
            Err(GelyanError::Validation { code, .. }) if code == "invalid_shipping_config"
        ));

        // Invalid country matcher must be rejected
        let mut bad_country = BTreeMap::new();
        bad_country.insert(
            CONFIG_FLAT_RATE_ALLOWED_COUNTRIES.to_owned(),
            json!("FRANCE,123"),
        );
        assert!(matches!(
            carrier.validate_config(Scope::Global, &bad_country),
            Err(GelyanError::Validation { code, .. }) if code == "invalid_shipping_config"
        ));
    }

    struct StaticResolver(BTreeMap<String, serde_json::Value>);

    #[async_trait]
    impl ConfigResolver for StaticResolver {
        async fn get_value(
            &self,
            _scope: Scope,
            _module_id: &str,
            path: &str,
        ) -> Result<Option<serde_json::Value>, GelyanError> {
            Ok(self.0.get(path).cloned())
        }

        async fn get_secret(
            &self,
            _scope: Scope,
            _module_id: &str,
            _path: &str,
        ) -> Result<Option<String>, GelyanError> {
            Ok(None)
        }

        async fn get_module_values(
            &self,
            _scope: Scope,
            _module_id: &str,
        ) -> Result<BTreeMap<String, serde_json::Value>, GelyanError> {
            Ok(self.0.clone())
        }
    }

    #[tokio::test]
    async fn default_grid_offers_only_the_rate_of_the_destination() {
        let carrier = StandardShippingCarrier::with_defaults();
        for (country, weight, expected) in [
            ("FR", 500, "fr_colis_suivi"),
            ("FR", 3_500, "fr_colis_suivi"),
            ("BE", 500, "eu_standard"),
            ("BE", 3_500, "eu_standard"),
        ] {
            let quotes = carrier
                .quote_rates(&sample_req(country, true, true, "fr-FR", "50.00", weight))
                .await
                .unwrap();
            let table: Vec<&str> = quotes
                .iter()
                .map(|q| q.method_code.as_str())
                .filter(|code| ![METHOD_FLAT_RATE, METHOD_FREE_SHIPPING].contains(code))
                .collect();
            assert_eq!(table, [expected], "{country} {weight} g");
        }
    }

    #[tokio::test]
    async fn honors_live_config_resolver_overrides() {
        let mut overrides = BTreeMap::new();
        overrides.insert(CONFIG_FLAT_RATE_PRICE.to_owned(), json!("9.50"));
        overrides.insert(CONFIG_FREE_SHIPPING_MIN_AMOUNT.to_owned(), json!("40.00"));
        let carrier = StandardShippingCarrier::with_defaults()
            .with_config_resolver(Arc::new(StaticResolver(overrides)));

        let quotes = carrier
            .quote_rates(&sample_req("FR", true, true, "fr-FR", "45.00", 500))
            .await
            .unwrap();
        assert_eq!(
            quotes
                .iter()
                .find(|q| q.method_code == METHOD_FLAT_RATE)
                .unwrap()
                .amount
                .amount,
            Decimal::new(950, 2)
        );
        assert!(quotes.iter().any(|q| q.method_code == METHOD_FREE_SHIPPING));
    }
}
