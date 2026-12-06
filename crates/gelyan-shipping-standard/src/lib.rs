#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

//! Official Gelyan Standard Shipping Module (`gelyan-shipping-standard`, zero Axum).
//!
//! Provides declarative channel-scoped configuration and deterministic rate quoting for:
//! 1. **Flat Rate** (`method_code = "flat_rate"`): fixed price per order.
//! 2. **Free Shipping Threshold** (`method_code = "free_shipping"`): `0.00` when cart merchandise
//!    subtotal meets or exceeds the configured minimum amount.
//! 3. **EU Table Rates** (`table_rates.rows`): declarative table matching destination country
//!    (exact ISO alpha-2 code, `"EU"` wildcard for EU Member States, or `"*"` international
//!    fallback), cart weight band in grams (`min_weight_grams..=max_weight_grams`), and order
//!    amount band (`min_order_amount..=max_order_amount`).

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_ext::{
    ConfigResolver, GelyanModule, ShippingCarrier, ShippingRateQuote, ShippingRateRequest,
};
use gelyan_types::{
    ConfigFieldSchema, ConfigFieldType, ConfigSectionSchema, GelyanError, Money, Scope, ScopeLevel,
    round_currency,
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
pub const CONFIG_FREE_SHIPPING_ENABLED: &str = "free_shipping.enabled";
pub const CONFIG_FREE_SHIPPING_TITLE: &str = "free_shipping.title";
pub const CONFIG_FREE_SHIPPING_MIN_AMOUNT: &str = "free_shipping.min_order_amount";
pub const CONFIG_TABLE_RATES_ENABLED: &str = "table_rates.enabled";
pub const CONFIG_TABLE_RATES_ROWS: &str = "table_rates.rows";

/// Single declarative EU / international table-rate rule row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableRateRow {
    /// Destination matcher: ISO 3166-1 alpha-2 country code (e.g. `"FR"`, `"DE"`, `"GP"`),
    /// `"EU"` (matches any EU Member State), or `"*"` (fallback for any country).
    pub country_code: String,
    /// Stable method code exposed for this rate band (e.g. `"eu_standard"`, `"eu_express"`, `"dom_outremer"`).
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

/// Startup / resolved runtime configuration for [`StandardShippingCarrier`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandardShippingConfig {
    pub enabled: bool,
    pub flat_rate_enabled: bool,
    pub flat_rate_title: String,
    pub flat_rate_price: Decimal,
    pub free_shipping_enabled: bool,
    pub free_shipping_title: String,
    pub free_shipping_min_order_amount: Decimal,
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
            free_shipping_enabled: true,
            free_shipping_title: "Livraison offerte".to_owned(),
            free_shipping_min_order_amount: Decimal::new(8000, 2),
            table_rates_enabled: true,
            table_rates: default_eu_table_rates(),
        }
    }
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
            country_code: "GP".to_owned(),
            method_code: "dom_outremer".to_owned(),
            title: "Livraison Outre-mer (Guadeloupe)".to_owned(),
            description: Some("Livraison suivie outre-mer en 5 à 10 jours ouvrés.".to_owned()),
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
    /// Validate configuration invariants (non-negative prices and valid table-rate decimal strings).
    pub fn validate(&self) -> Result<(), GelyanError> {
        let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if self.flat_rate_price < Decimal::ZERO {
            fields.insert(
                CONFIG_FLAT_RATE_PRICE.to_owned(),
                vec!["must be >= 0".to_owned()],
            );
        }
        if self.free_shipping_min_order_amount < Decimal::ZERO {
            fields.insert(
                CONFIG_FREE_SHIPPING_MIN_AMOUNT.to_owned(),
                vec!["must be >= 0".to_owned()],
            );
        }
        for (idx, row) in self.table_rates.iter().enumerate() {
            if row.country_code.trim().is_empty() {
                fields.insert(
                    format!("table_rates[{idx}].country_code"),
                    vec!["must not be empty".to_owned()],
                );
            }
            if row.method_code.trim().is_empty() {
                fields.insert(
                    format!("table_rates[{idx}].method_code"),
                    vec!["must not be empty".to_owned()],
                );
            }
            if Decimal::from_str(row.price.trim()).is_err_and(|_| true)
                || Decimal::from_str(row.price.trim())
                    .map(|p| p < Decimal::ZERO)
                    .unwrap_or(true)
            {
                fields.insert(
                    format!("table_rates[{idx}].price"),
                    vec!["must be a non-negative decimal string".to_owned()],
                );
            }
            if Decimal::from_str(row.min_order_amount.trim())
                .map(|v| v < Decimal::ZERO)
                .unwrap_or(true)
            {
                fields.insert(
                    format!("table_rates[{idx}].min_order_amount"),
                    vec!["must be a non-negative decimal string".to_owned()],
                );
            }
            if let Some(max_raw) = row.max_order_amount.as_deref()
                && Decimal::from_str(max_raw.trim())
                    .map(|v| v < Decimal::ZERO)
                    .unwrap_or(true)
            {
                fields.insert(
                    format!("table_rates[{idx}].max_order_amount"),
                    vec!["must be a non-negative decimal string".to_owned()],
                );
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
    ) -> ConfigSectionSchema {
        let default_rows =
            serde_json::to_value(&defaults.table_rates).unwrap_or_else(|_| json!([]));
        ConfigSectionSchema {
            module_id: SHIPPING_STANDARD_MODULE_ID.to_owned(),
            section_id: "rates".to_owned(),
            label: "Livraison standard (Forfait, Gratuité & Tables UE)".to_owned(),
            description: Some(
                "Configure le tarif forfaitaire, le seuil de livraison offerte et les grilles tarifaires UE par pays, poids (grammes) et montant de commande."
                    .to_owned(),
            ),
            scope_level: ScopeLevel::Channel,
            fields: vec![
                ConfigFieldSchema {
                    path: CONFIG_ENABLED.to_owned(),
                    label: "Activer la livraison standard".to_owned(),
                    description: Some("Active ce transporteur pour le canal courant.".to_owned()),
                    field_type: ConfigFieldType::Boolean,
                    required: true,
                    default_value: Some(json!(defaults.enabled)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                },
                ConfigFieldSchema {
                    path: CONFIG_FLAT_RATE_ENABLED.to_owned(),
                    label: "Activer le tarif forfaitaire".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Boolean,
                    required: false,
                    default_value: Some(json!(defaults.flat_rate_enabled)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                },
                ConfigFieldSchema {
                    path: CONFIG_FLAT_RATE_TITLE.to_owned(),
                    label: "Libellé du forfait".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Text,
                    required: false,
                    default_value: Some(json!(defaults.flat_rate_title)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                },
                ConfigFieldSchema {
                    path: CONFIG_FLAT_RATE_PRICE.to_owned(),
                    label: "Prix du forfait (chaîne décimale)".to_owned(),
                    description: Some("Montant TTC sur canal TTC ou HT sur canal HT (ex: 6.90).".to_owned()),
                    field_type: ConfigFieldType::Decimal,
                    required: false,
                    default_value: Some(json!(round_currency(defaults.flat_rate_price, 2).to_string())),
                    options: Vec::new(),
                    min: None,
                    max: None,
                },
                ConfigFieldSchema {
                    path: CONFIG_FREE_SHIPPING_ENABLED.to_owned(),
                    label: "Activer la livraison offerte au-delà d'un seuil".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Boolean,
                    required: false,
                    default_value: Some(json!(defaults.free_shipping_enabled)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                },
                ConfigFieldSchema {
                    path: CONFIG_FREE_SHIPPING_TITLE.to_owned(),
                    label: "Libellé livraison offerte".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Text,
                    required: false,
                    default_value: Some(json!(defaults.free_shipping_title)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                },
                ConfigFieldSchema {
                    path: CONFIG_FREE_SHIPPING_MIN_AMOUNT.to_owned(),
                    label: "Seuil minimum pour livraison offerte".to_owned(),
                    description: Some("Sous-total marchandise minimum pour débloquer la livraison gratuite (ex: 80.00).".to_owned()),
                    field_type: ConfigFieldType::Decimal,
                    required: false,
                    default_value: Some(json!(
                        round_currency(defaults.free_shipping_min_order_amount, 2).to_string()
                    )),
                    options: Vec::new(),
                    min: None,
                    max: None,
                },
                ConfigFieldSchema {
                    path: CONFIG_TABLE_RATES_ENABLED.to_owned(),
                    label: "Activer les grilles tarifaires UE (pays / poids / montant)".to_owned(),
                    description: None,
                    field_type: ConfigFieldType::Boolean,
                    required: false,
                    default_value: Some(json!(defaults.table_rates_enabled)),
                    options: Vec::new(),
                    min: None,
                    max: None,
                },
                ConfigFieldSchema {
                    path: CONFIG_TABLE_RATES_ROWS.to_owned(),
                    label: "Grille tarifaire UE (JSON)".to_owned(),
                    description: Some(
                        "Tableau JSON de règles : country_code ('FR', 'DE', 'EU', '*'), method_code, title, min_weight_grams, max_weight_grams, min_order_amount, max_order_amount, price."
                            .to_owned(),
                    ),
                    field_type: ConfigFieldType::JsonTable,
                    required: false,
                    default_value: Some(default_rows),
                    options: Vec::new(),
                    min: None,
                    max: None,
                },
            ],
        }
    }

    async fn resolve_config_for_channel(
        &self,
        channel_id: Uuid,
    ) -> Result<StandardShippingConfig, GelyanError> {
        let Some(resolver) = &self.config_resolver else {
            return Ok(self.config.clone());
        };

        let mut cfg = self.config.clone();
        let scope = Scope::Channel(channel_id);
        let overrides = resolver
            .get_module_values(scope, SHIPPING_STANDARD_MODULE_ID)
            .await?;

        if let Some(v) = overrides
            .get(CONFIG_ENABLED)
            .and_then(serde_json::Value::as_bool)
        {
            cfg.enabled = v;
        }
        if let Some(v) = overrides
            .get(CONFIG_FLAT_RATE_ENABLED)
            .and_then(serde_json::Value::as_bool)
        {
            cfg.flat_rate_enabled = v;
        }
        if let Some(v) = overrides
            .get(CONFIG_FLAT_RATE_TITLE)
            .and_then(serde_json::Value::as_str)
            && !v.trim().is_empty()
        {
            cfg.flat_rate_title = v.trim().to_owned();
        }
        if let Some(v) = overrides
            .get(CONFIG_FLAT_RATE_PRICE)
            .and_then(serde_json::Value::as_str)
            && let Ok(dec) = Decimal::from_str(v.trim())
        {
            cfg.flat_rate_price = dec;
        }
        if let Some(v) = overrides
            .get(CONFIG_FREE_SHIPPING_ENABLED)
            .and_then(serde_json::Value::as_bool)
        {
            cfg.free_shipping_enabled = v;
        }
        if let Some(v) = overrides
            .get(CONFIG_FREE_SHIPPING_TITLE)
            .and_then(serde_json::Value::as_str)
            && !v.trim().is_empty()
        {
            cfg.free_shipping_title = v.trim().to_owned();
        }
        if let Some(v) = overrides
            .get(CONFIG_FREE_SHIPPING_MIN_AMOUNT)
            .and_then(serde_json::Value::as_str)
            && let Ok(dec) = Decimal::from_str(v.trim())
        {
            cfg.free_shipping_min_order_amount = dec;
        }
        if let Some(v) = overrides
            .get(CONFIG_TABLE_RATES_ENABLED)
            .and_then(serde_json::Value::as_bool)
        {
            cfg.table_rates_enabled = v;
        }
        if let Some(raw_rows) = overrides.get(CONFIG_TABLE_RATES_ROWS)
            && let Ok(parsed) = serde_json::from_value::<Vec<TableRateRow>>(raw_rows.clone())
        {
            cfg.table_rates = parsed;
        }

        cfg.validate()?;
        Ok(cfg)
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

        let mut quotes = Vec::new();

        // 1. Free Shipping threshold (offered first when eligible!)
        if cfg.free_shipping_enabled && order_amount >= cfg.free_shipping_min_order_amount {
            quotes.push(ShippingRateQuote {
                carrier_code: SHIPPING_STANDARD_CARRIER_CODE.to_owned(),
                method_code: METHOD_FREE_SHIPPING.to_owned(),
                carrier_title: "Livraison standard".to_owned(),
                method_title: cfg.free_shipping_title.clone(),
                description: Some(format!(
                    "Offerte dès {} de commande",
                    Money::rounded(cfg.free_shipping_min_order_amount, request.currency, d)
                        .display_for_locale_with_minor_units("fr-FR", d)
                )),
                amount: Money::rounded(Decimal::ZERO, request.currency, d),
                price_tax_included: request.channel_tax_included,
                estimated_days_min: Some(2),
                estimated_days_max: Some(4),
            });
        }

        // 2. Flat Rate
        if cfg.flat_rate_enabled {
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
            });
        }

        // 3. EU Table Rates by country / weight / amount.
        // Specificity rank: exact country (2) > "EU" wildcard (1) > "*" fallback (0).
        // Within a distinct `method_code`, highest specificity wins, then lowest price.
        if cfg.table_rates_enabled {
            let mut best_by_method: BTreeMap<String, (u8, Decimal, &TableRateRow)> =
                BTreeMap::new();

            for row in &cfg.table_rates {
                let matcher = row.country_code.trim().to_ascii_uppercase();
                let specificity = if matcher == dest_country {
                    2_u8
                } else if matcher == "EU" && request.destination_is_eu_member {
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

            // If we have exact or EU table rates matching this country, suppress the generic `*`
            // fallback unless no more specific table rate matched.
            let max_specificity = best_by_method
                .values()
                .map(|(spec, _, _)| *spec)
                .max()
                .unwrap_or(0);

            for (method_code, (spec, price, row)) in best_by_method {
                if max_specificity > 0 && spec == 0 {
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

    fn config_sections(&self) -> Vec<ConfigSectionSchema> {
        vec![Self::config_section_schema_with_defaults(&self.config)]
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

    async fn quote_rates(
        &self,
        request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        let cfg = self.resolve_config_for_channel(request.channel_id).await?;
        Self::evaluate_rates(&cfg, request)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use gelyan_types::CurrencyCode;

    use super::*;

    fn sample_req(
        country: &str,
        is_eu: bool,
        subtotal: &str,
        weight_grams: i64,
    ) -> ShippingRateRequest {
        let amt = Decimal::from_str(subtotal).unwrap();
        ShippingRateRequest {
            channel_id: Uuid::now_v7(),
            store_id: Uuid::now_v7(),
            destination_country: country.to_owned(),
            destination_postcode: None,
            destination_is_eu_member: is_eu,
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

    #[tokio::test]
    async fn quotes_flat_rate_free_shipping_threshold_and_eu_weight_table_rates() {
        let carrier = StandardShippingCarrier::with_defaults();

        // 1. FR order below 80.00 EUR (50.00 EUR, 500 g) -> no free shipping, flat 6.90 + FR <= 2kg 5.90
        let fr_small = carrier
            .quote_rates(&sample_req("FR", true, "50.00", 500))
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
            .quote_rates(&sample_req("FR", true, "89.90", 3500))
            .await
            .unwrap();
        assert_eq!(
            fr_heavy
                .iter()
                .find(|q| q.method_code == METHOD_FREE_SHIPPING)
                .unwrap()
                .amount
                .amount,
            Decimal::ZERO
        );
        assert_eq!(
            fr_heavy
                .iter()
                .find(|q| q.method_code == "fr_colis_suivi")
                .unwrap()
                .amount
                .amount,
            Decimal::new(1190, 2)
        );

        // 3. DE EU order (1500 g) -> matches EU <= 2kg 12.90 (and suppresses generic `*` international)
        let de = carrier
            .quote_rates(&sample_req("DE", true, "60.00", 1500))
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
        assert!(de.iter().all(|q| q.method_code != "international_standard"));

        // 4. US non-EU order -> matches `*` international 24.90
        let us = carrier
            .quote_rates(&sample_req("US", false, "60.00", 1000))
            .await
            .unwrap();
        assert_eq!(
            us.iter()
                .find(|q| q.method_code == "international_standard")
                .unwrap()
                .amount
                .amount,
            Decimal::new(2490, 2)
        );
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
    async fn honors_live_config_resolver_overrides() {
        let mut overrides = BTreeMap::new();
        overrides.insert(CONFIG_FLAT_RATE_PRICE.to_owned(), json!("9.50"));
        overrides.insert(CONFIG_FREE_SHIPPING_MIN_AMOUNT.to_owned(), json!("40.00"));
        let carrier = StandardShippingCarrier::with_defaults()
            .with_config_resolver(Arc::new(StaticResolver(overrides)));

        let quotes = carrier
            .quote_rates(&sample_req("FR", true, "45.00", 500))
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
