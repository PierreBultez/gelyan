use std::collections::BTreeMap;
use std::str::FromStr;

use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, ConfigSelectOptionWithMetadata, GelyanError, ScopeLevel,
    round_currency,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Stable module identifier registered in `GelyanRegistry` and `config_values`.
pub const CHRONOPOST_MODULE_ID: &str = "shipping_chronopost";
/// Stable carrier code stored in `carts.shipping_carrier_code` and `orders.shipping_carrier_code`.
pub const CHRONOPOST_CARRIER_CODE: &str = "chronopost";
/// Gelyan method code of Chronopost Pickup. Unrelated to the contract [`ProductCode`].
pub const METHOD_PICKUP: &str = "pickup";

pub const CONFIG_ENABLED: &str = "enabled";
pub const CONFIG_ACCOUNT_NUMBER: &str = "credentials.account_number";
pub const CONFIG_PASSWORD: &str = "credentials.password";
pub const CONFIG_PRODUCT_CODE: &str = "product_code";
pub const CONFIG_TITLE: &str = "pickup.title";
pub const CONFIG_ALLOWED_COUNTRIES: &str = "allowed_countries";
pub const CONFIG_FREE_SHIPPING_THRESHOLD: &str = "free_shipping_threshold";
pub const CONFIG_MAX_WEIGHT_GRAMS: &str = "max_weight_grams";
pub const CONFIG_MAX_RESULTS: &str = "max_results";
pub const CONFIG_WEIGHT_BANDS: &str = "weight_bands";

/// Published Chronopost limit for relay offers: 20 kg per parcel.
pub const MAX_PARCEL_WEIGHT_GRAMS: i64 = 20_000;
pub const DEFAULT_MAX_RESULTS: u8 = 10;
pub const MAX_ALLOWED_RESULTS: u8 = 20;

/// Chrono Relais serves mainland France and Corsica. Chrono Relais Europe, Chrono Relais DOM and
/// 2Shop are separate offers with their own products, outside this module.
pub const SUPPORTED_COUNTRIES: [&str; 1] = ["FR"];

/// Chronopost contract number (8 digits). Masked in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountNumber(String);

/// Chronopost web-service password, the « code Chronotrace » (6 digits). Masked in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountPassword(String);

/// Product code of the merchant's contract, never guessed by Gelyan (1 to 4 letters or digits).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductCode(String);

/// Chronopost point identifier, opaque to Gelyan (1 to 32 letters, digits, `-` or `_`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointId(String);

fn digits(raw: &str, len: usize) -> Option<String> {
    let t = raw.trim();
    (t.len() == len && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.to_owned())
}

impl AccountNumber {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        digits(raw, 8).map(Self)
    }
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl AccountPassword {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        digits(raw, 6).map(Self)
    }
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for AccountNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountNumber(***)")
    }
}

impl std::fmt::Debug for AccountPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountPassword(***)")
    }
}

impl ProductCode {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let t = raw.trim().to_ascii_uppercase();
        ((1..=4).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphanumeric()))
            .then_some(Self(t))
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl PointId {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let t = raw.trim();
        ((1..=32).contains(&t.len())
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
        .then(|| Self(t.to_owned()))
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Account, password and contract product needed for every shopper request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    pub account: AccountNumber,
    pub password: AccountPassword,
}

/// One weight-band price per destination country.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeightBandRow {
    /// Destination ISO 3166-1 alpha-2 country code.
    pub country_code: String,
    /// Inclusive upper weight bound in grams.
    pub up_to_grams: i64,
    /// Price as a base-10 string (tax basis of the channel).
    pub price: String,
}

/// Default weight bands for France. Merchants replace them with their own tariff.
#[must_use]
pub fn default_weight_bands() -> Vec<WeightBandRow> {
    [
        (1_000, "6.90"),
        (5_000, "9.90"),
        (10_000, "13.90"),
        (20_000, "19.90"),
    ]
    .into_iter()
    .map(|(up_to_grams, price)| WeightBandRow {
        country_code: "FR".to_owned(),
        up_to_grams,
        price: price.to_owned(),
    })
    .collect()
}

/// Resolved channel configuration. Credentials are masked in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct ChronopostConfig {
    pub enabled: bool,
    pub account_number: Option<String>,
    pub password: Option<String>,
    pub product_code: Option<ProductCode>,
    pub title: String,
    pub allowed_countries: Vec<String>,
    pub free_shipping_threshold: Option<Decimal>,
    pub max_weight_grams: i64,
    pub max_results: u8,
    pub weight_bands: Vec<WeightBandRow>,
}

impl std::fmt::Debug for ChronopostConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChronopostConfig")
            .field("enabled", &self.enabled)
            .field("account_number_configured", &self.account_number.is_some())
            .field("password_configured", &self.password.is_some())
            .field("product_code_configured", &self.product_code.is_some())
            .field("allowed_countries", &self.allowed_countries)
            .field("max_weight_grams", &self.max_weight_grams)
            .field("max_results", &self.max_results)
            .field("free_shipping_threshold", &self.free_shipping_threshold)
            .field("weight_bands_count", &self.weight_bands.len())
            .finish_non_exhaustive()
    }
}

impl Default for ChronopostConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            account_number: None,
            password: None,
            product_code: None,
            title: "Chronopost Pickup".to_owned(),
            allowed_countries: vec!["FR".to_owned()],
            free_shipping_threshold: None,
            max_weight_grams: MAX_PARCEL_WEIGHT_GRAMS,
            max_results: DEFAULT_MAX_RESULTS,
            weight_bands: default_weight_bands(),
        }
    }
}

fn parse_price(raw: &str) -> Option<Decimal> {
    Decimal::from_str(raw.trim())
        .ok()
        .filter(|p| *p >= Decimal::ZERO)
}

type FieldErrors = BTreeMap<String, Vec<String>>;

fn reject(fields: &mut FieldErrors, path: &str, message: &str) {
    fields.insert(path.to_owned(), vec![message.to_owned()]);
}

fn finish(fields: FieldErrors) -> Result<(), GelyanError> {
    if fields.is_empty() {
        return Ok(());
    }
    Err(GelyanError::Validation {
        code: "invalid_shipping_config".to_owned(),
        message: "invalid Chronopost shipping configuration".to_owned(),
        fields,
    })
}

/// Optional text: `null` and blank clear the value.
fn optional_text(value: &Value) -> Option<Option<String>> {
    match value {
        Value::Null => Some(None),
        Value::String(s) => Some(Some(s.trim().to_owned()).filter(|t| !t.is_empty())),
        _ => None,
    }
}

impl ChronopostConfig {
    /// Both secrets when present and well-formed.
    #[must_use]
    pub fn valid_credentials(&self) -> Option<Credentials> {
        Some(Credentials {
            account: AccountNumber::parse(self.account_number.as_deref()?)?,
            password: AccountPassword::parse(self.password.as_deref()?)?,
        })
    }

    /// Whether the configuration alone allows the method at checkout.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.enabled && self.valid_credentials().is_some() && self.product_code.is_some()
    }

    #[must_use]
    pub fn allows_country(&self, country_code: &str) -> bool {
        let wanted = country_code.trim();
        SUPPORTED_COUNTRIES
            .iter()
            .any(|c| c.eq_ignore_ascii_case(wanted))
            && self
                .allowed_countries
                .iter()
                .any(|c| c.trim().eq_ignore_ascii_case(wanted))
    }

    /// Merchant cap, never above the carrier's 20 kg.
    #[must_use]
    pub fn weight_cap_grams(&self) -> i64 {
        self.max_weight_grams.clamp(1, MAX_PARCEL_WEIGHT_GRAMS)
    }

    /// Smallest band that holds the weight, the cheapest when two share the same bound.
    #[must_use]
    pub fn matching_band(&self, country_code: &str, weight_grams: i64) -> Option<(i64, Decimal)> {
        if weight_grams < 0 || weight_grams > self.weight_cap_grams() {
            return None;
        }
        self.weight_bands
            .iter()
            .filter(|row| {
                row.country_code
                    .trim()
                    .eq_ignore_ascii_case(country_code.trim())
                    && row.up_to_grams >= weight_grams
            })
            .filter_map(|row| Some((row.up_to_grams, parse_price(&row.price)?)))
            .min()
    }

    /// Countries that can take this weight now.
    #[must_use]
    pub fn eligible_countries(&self, weight_grams: i64) -> Vec<String> {
        if !self.is_complete() {
            return Vec::new();
        }
        SUPPORTED_COUNTRIES
            .iter()
            .filter(|cc| self.allows_country(cc) && self.matching_band(cc, weight_grams).is_some())
            .map(|cc| (*cc).to_owned())
            .collect()
    }

    /// Validate configuration invariants before saving.
    pub fn validate(&self) -> Result<(), GelyanError> {
        let mut fields = FieldErrors::new();
        if let Some(raw) = self.account_number.as_deref()
            && AccountNumber::parse(raw).is_none()
        {
            reject(
                &mut fields,
                CONFIG_ACCOUNT_NUMBER,
                "must be exactly 8 digits",
            );
        }
        if let Some(raw) = self.password.as_deref()
            && AccountPassword::parse(raw).is_none()
        {
            reject(&mut fields, CONFIG_PASSWORD, "must be exactly 6 digits");
        }
        if self.allowed_countries.is_empty() {
            reject(
                &mut fields,
                CONFIG_ALLOWED_COUNTRIES,
                "at least one destination country must be selected",
            );
        } else if self
            .allowed_countries
            .iter()
            .any(|c| !SUPPORTED_COUNTRIES.contains(&c.trim().to_ascii_uppercase().as_str()))
        {
            reject(
                &mut fields,
                CONFIG_ALLOWED_COUNTRIES,
                "unsupported country; allowed: FR",
            );
        }
        if !(1..=MAX_PARCEL_WEIGHT_GRAMS).contains(&self.max_weight_grams) {
            reject(
                &mut fields,
                CONFIG_MAX_WEIGHT_GRAMS,
                "must be between 1 and 20000 grams (Chronopost relay limit)",
            );
        }
        if !(1..=MAX_ALLOWED_RESULTS).contains(&self.max_results) {
            reject(&mut fields, CONFIG_MAX_RESULTS, "must be between 1 and 20");
        }
        if self
            .free_shipping_threshold
            .is_some_and(|t| t < Decimal::ZERO)
        {
            reject(&mut fields, CONFIG_FREE_SHIPPING_THRESHOLD, "must be >= 0");
        }
        // Two bands with the same country and limit make the price depend on their order
        // (P14C-016).
        let mut seen = std::collections::BTreeSet::new();
        for (idx, row) in self.weight_bands.iter().enumerate() {
            let at = |name: &str| format!("{CONFIG_WEIGHT_BANDS}[{idx}].{name}");
            if !seen.insert((
                row.country_code.trim().to_ascii_uppercase(),
                row.up_to_grams,
            )) {
                reject(
                    &mut fields,
                    &at("up_to_grams"),
                    "repeats the country and weight limit of an earlier band",
                );
            }
            if !SUPPORTED_COUNTRIES.contains(&row.country_code.trim().to_ascii_uppercase().as_str())
            {
                reject(&mut fields, &at("country_code"), "must be FR");
            }
            if !(1..=MAX_PARCEL_WEIGHT_GRAMS).contains(&row.up_to_grams) {
                reject(
                    &mut fields,
                    &at("up_to_grams"),
                    "must be between 1 and 20000 grams",
                );
            }
            if parse_price(&row.price).is_none() {
                reject(
                    &mut fields,
                    &at("price"),
                    "must be a non-negative base-10 decimal string",
                );
            }
        }
        finish(fields)
    }

    /// Apply explicit overrides from `config_values` on top of `self`, then validate.
    pub fn apply_overrides(
        &self,
        overrides: &BTreeMap<String, Value>,
    ) -> Result<Self, GelyanError> {
        let mut cfg = self.clone();
        let mut fields = FieldErrors::new();

        for (path, value) in overrides {
            let problem = match path.as_str() {
                CONFIG_ENABLED => match value.as_bool() {
                    Some(b) => {
                        cfg.enabled = b;
                        None
                    }
                    None => Some("must be a boolean"),
                },
                CONFIG_ACCOUNT_NUMBER => match optional_text(value) {
                    Some(text) => {
                        cfg.account_number = text;
                        None
                    }
                    None => Some("must be a string"),
                },
                CONFIG_PASSWORD => match optional_text(value) {
                    Some(text) => {
                        cfg.password = text;
                        None
                    }
                    None => Some("must be a string"),
                },
                CONFIG_PRODUCT_CODE => match optional_text(value) {
                    Some(None) => {
                        cfg.product_code = None;
                        None
                    }
                    Some(Some(raw)) => match ProductCode::parse(&raw) {
                        Some(code) => {
                            cfg.product_code = Some(code);
                            None
                        }
                        None => Some("must be 1 to 4 letters or digits"),
                    },
                    None => Some("must be a string"),
                },
                CONFIG_TITLE => match optional_text(value) {
                    Some(Some(title)) => {
                        cfg.title = title;
                        None
                    }
                    Some(None) if value.is_null() => None,
                    _ => Some("must be a non-empty string"),
                },
                CONFIG_ALLOWED_COUNTRIES => {
                    match serde_json::from_value::<Vec<String>>(value.clone()) {
                        Ok(list) => {
                            cfg.allowed_countries =
                                list.iter().map(|c| c.trim().to_ascii_uppercase()).collect();
                            None
                        }
                        Err(_) => Some("must be an array of ISO-2 country codes"),
                    }
                }
                CONFIG_MAX_WEIGHT_GRAMS => match value.as_i64() {
                    Some(n) => {
                        cfg.max_weight_grams = n;
                        None
                    }
                    None => Some("must be an integer"),
                },
                CONFIG_MAX_RESULTS => match value.as_i64().and_then(|n| u8::try_from(n).ok()) {
                    Some(n) => {
                        cfg.max_results = n;
                        None
                    }
                    None => Some("must be an integer between 1 and 20"),
                },
                CONFIG_FREE_SHIPPING_THRESHOLD => match optional_text(value) {
                    Some(None) => {
                        cfg.free_shipping_threshold = None;
                        None
                    }
                    Some(Some(raw)) => match Decimal::from_str(&raw) {
                        Ok(d) => {
                            cfg.free_shipping_threshold = Some(round_currency(d, 2));
                            None
                        }
                        Err(_) => Some("must be a base-10 decimal string"),
                    },
                    None => Some("must be a base-10 decimal string"),
                },
                CONFIG_WEIGHT_BANDS => {
                    match serde_json::from_value::<Vec<WeightBandRow>>(value.clone()) {
                        Ok(rows) => {
                            cfg.weight_bands = rows;
                            None
                        }
                        Err(_) => Some(
                            "must be a JSON array of weight band rows (country_code, up_to_grams, price)",
                        ),
                    }
                }
                _ => None,
            };
            if let Some(message) = problem {
                reject(&mut fields, path, message);
            }
        }

        finish(fields)?;
        cfg.validate()?;
        Ok(cfg)
    }
}

struct FieldSpec {
    path: &'static str,
    field_type: ConfigFieldType,
    en: (&'static str, &'static str),
    fr: (&'static str, &'static str),
}

fn i18n(label: &str, description: &str) -> BTreeMap<String, ConfigI18nText> {
    BTreeMap::from([(
        "fr-FR".to_owned(),
        ConfigI18nText::new(label, Some(description)),
    )])
}

fn field(spec: FieldSpec) -> ConfigFieldSchemaWithMetadata {
    ConfigFieldSchemaWithMetadata {
        path: spec.path.to_owned(),
        label: spec.en.0.to_owned(),
        description: Some(spec.en.1.to_owned()),
        field_type: spec.field_type,
        required: false,
        default_value: None,
        options: Vec::new(),
        min: None,
        max: None,
        advanced: false,
        unit: None,
        i18n: i18n(spec.fr.0, spec.fr.1),
    }
}

/// Declarative configuration schema rendered by the Admin.
#[must_use]
pub fn config_section_schema_with_defaults(
    defaults: &ChronopostConfig,
) -> ConfigSectionSchemaWithMetadata {
    let fields = vec![
        ConfigFieldSchemaWithMetadata {
            required: true,
            default_value: Some(json!(defaults.enabled)),
            ..field(FieldSpec {
                path: CONFIG_ENABLED,
                field_type: ConfigFieldType::Boolean,
                en: (
                    "Enable Chronopost Pickup",
                    "Offer Chronopost pick-up points on this channel once the account and the product code are saved.",
                ),
                fr: (
                    "Activé",
                    "Proposer le retrait en relais Pickup sur ce canal dès que le compte et le code produit sont enregistrés.",
                ),
            })
        },
        field(FieldSpec {
            path: CONFIG_ACCOUNT_NUMBER,
            field_type: ConfigFieldType::Secret,
            en: (
                "Contract number",
                "Chronopost contract number, 8 digits (stored encrypted, never shown back).",
            ),
            fr: (
                "Numéro de contrat",
                "Numéro de contrat Chronopost, 8 chiffres (stocké chiffré, jamais renvoyé en clair).",
            ),
        }),
        field(FieldSpec {
            path: CONFIG_PASSWORD,
            field_type: ConfigFieldType::Secret,
            en: (
                "Password",
                "Chronotrace code received with the contract, 6 digits (stored encrypted, never shown back).",
            ),
            fr: (
                "Mot de passe",
                "Code Chronotrace reçu avec le contrat, 6 chiffres (stocké chiffré, jamais renvoyé en clair).",
            ),
        }),
        field(FieldSpec {
            path: CONFIG_PRODUCT_CODE,
            field_type: ConfigFieldType::Text,
            en: (
                "Contract product code",
                "Product code of the Chrono Relais offer in your Chronopost contract (1 to 4 letters or digits). Ask your Chronopost contact.",
            ),
            fr: (
                "Code produit du contrat",
                "Code produit de l’offre Chrono Relais indiqué dans votre contrat Chronopost (1 à 4 lettres ou chiffres). Demandez-le à votre interlocuteur Chronopost.",
            ),
        }),
        ConfigFieldSchemaWithMetadata {
            default_value: Some(json!(defaults.title)),
            ..field(FieldSpec {
                path: CONFIG_TITLE,
                field_type: ConfigFieldType::Text,
                en: ("Method label", "Name shown to shoppers at checkout."),
                fr: ("Libellé", "Nom affiché aux clients lors de la commande."),
            })
        },
        ConfigFieldSchemaWithMetadata {
            required: true,
            default_value: Some(json!(defaults.allowed_countries)),
            options: vec![ConfigSelectOptionWithMetadata {
                value: "FR".to_owned(),
                label: "France".to_owned(),
                i18n: BTreeMap::from([(
                    "fr-FR".to_owned(),
                    ConfigI18nText::new("France", None::<String>),
                )]),
            }],
            ..field(FieldSpec {
                path: CONFIG_ALLOWED_COUNTRIES,
                field_type: ConfigFieldType::MultiSelect,
                en: (
                    "Destination countries",
                    "Chrono Relais delivers to mainland France and Corsica. Overseas and Europe are separate Chronopost offers.",
                ),
                fr: (
                    "Pays de destination",
                    "Chrono Relais livre en France métropolitaine et en Corse. Chronopost peut facturer un supplément pour la Corse : il n’est pas ajouté à vos tarifs. L’outre-mer et l’Europe relèvent d’autres offres Chronopost.",
                ),
            })
        },
        ConfigFieldSchemaWithMetadata {
            default_value: defaults
                .free_shipping_threshold
                .map(|v| json!(round_currency(v, 2).to_string())),
            ..field(FieldSpec {
                path: CONFIG_FREE_SHIPPING_THRESHOLD,
                field_type: ConfigFieldType::Decimal,
                en: (
                    "Free shipping threshold",
                    "Optional minimum merchandise subtotal for free Chronopost Pickup delivery (leave empty to disable).",
                ),
                fr: (
                    "Seuil de gratuité",
                    "Sous-total marchandises minimum pour offrir la livraison Chronopost Pickup (laisser vide pour désactiver).",
                ),
            })
        },
        ConfigFieldSchemaWithMetadata {
            default_value: Some(
                serde_json::to_value(&defaults.weight_bands).unwrap_or_else(|_| json!([])),
            ),
            ..field(FieldSpec {
                path: CONFIG_WEIGHT_BANDS,
                field_type: ConfigFieldType::JsonTable,
                en: (
                    "Weight bands per country",
                    "Weight bands (country_code, up_to_grams, price). Prices follow the channel tax basis.",
                ),
                fr: (
                    "Tranches de poids par pays",
                    "Tarifs par pays et poids maximum en grammes. Les prix suivent le réglage TTC/HT du canal.",
                ),
            })
        },
        ConfigFieldSchemaWithMetadata {
            required: true,
            default_value: Some(json!(defaults.max_weight_grams)),
            min: Some(1),
            max: Some(MAX_PARCEL_WEIGHT_GRAMS),
            advanced: true,
            unit: Some("g".to_owned()),
            ..field(FieldSpec {
                path: CONFIG_MAX_WEIGHT_GRAMS,
                field_type: ConfigFieldType::Integer,
                en: (
                    "Maximum parcel weight",
                    "Maximum cart weight in grams (default and carrier limit 20 000 g).",
                ),
                fr: (
                    "Poids maximum du colis",
                    "Poids maximum du panier en grammes (défaut et limite transporteur : 20 000 g).",
                ),
            })
        },
        ConfigFieldSchemaWithMetadata {
            required: true,
            default_value: Some(json!(defaults.max_results)),
            min: Some(1),
            max: Some(i64::from(MAX_ALLOWED_RESULTS)),
            advanced: true,
            ..field(FieldSpec {
                path: CONFIG_MAX_RESULTS,
                field_type: ConfigFieldType::Integer,
                en: (
                    "Number of points displayed",
                    "Maximum number of pick-up points returned per search (1 to 20, default 10).",
                ),
                fr: (
                    "Nombre de points affichés",
                    "Nombre maximum de relais renvoyés par recherche (1 à 20, défaut : 10).",
                ),
            })
        },
    ];

    ConfigSectionSchemaWithMetadata {
        module_id: CHRONOPOST_MODULE_ID.to_owned(),
        section_id: "chronopost".to_owned(),
        label: "Chronopost Pickup".to_owned(),
        description: Some(
            "Deliver to Chronopost Pickup points (Chrono Relais) with weight-band pricing."
                .to_owned(),
        ),
        scope_level: ScopeLevel::Channel,
        category: ConfigSectionCategory::Shipping,
        order: 30,
        i18n: i18n(
            "Chronopost — Relais Pickup",
            "Livraison en relais Pickup (Chrono Relais), tarifée par tranches de poids. Les étiquettes se créent pour l’instant dans votre espace Chronopost.",
        ),
        fields,
    }
}
