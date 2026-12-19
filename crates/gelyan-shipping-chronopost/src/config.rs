use std::collections::BTreeMap;
use std::str::FromStr;

use gelyan_ext::{LabelFormat, LabelParty};
use gelyan_shipping_support::{
    DEFAULT_LABEL_SENDER_COUNTRY, is_valid_country_code, is_valid_email, is_valid_phone,
    is_xml_safe_text,
};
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
pub const CONFIG_LABEL_FORMAT: &str = "label.format";
pub const CONFIG_LABEL_SENDER_FIRST_NAME: &str = "label.sender.first_name";
pub const CONFIG_LABEL_SENDER_LAST_NAME: &str = "label.sender.last_name";
pub const CONFIG_LABEL_SENDER_COMPANY: &str = "label.sender.company";
pub const CONFIG_LABEL_SENDER_STREET_LINE1: &str = "label.sender.street_line1";
pub const CONFIG_LABEL_SENDER_STREET_LINE2: &str = "label.sender.street_line2";
pub const CONFIG_LABEL_SENDER_POSTCODE: &str = "label.sender.postcode";
pub const CONFIG_LABEL_SENDER_CITY: &str = "label.sender.city";
pub const CONFIG_LABEL_SENDER_COUNTRY_CODE: &str = "label.sender.country_code";
pub const CONFIG_LABEL_SENDER_PHONE: &str = "label.sender.phone";
pub const CONFIG_LABEL_SENDER_EMAIL: &str = "label.sender.email";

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

/// Sender address used on shipping labels (merchant settings, never a secret).
///
/// All fields are optional in configuration validation; `label_readiness` reports missing or
/// malformed values. The address is never printed in `Debug`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LabelSenderConfig {
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub company: Option<String>,
    pub street_line1: Option<String>,
    pub street_line2: Option<String>,
    pub postcode: Option<String>,
    pub city: Option<String>,
    pub country_code: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
}

impl LabelSenderConfig {
    /// Whether any label-relevant sender field was configured (the default country alone does
    /// not count as a sender).
    #[must_use]
    pub fn is_configured(&self) -> bool {
        [
            &self.first_name,
            &self.last_name,
            &self.company,
            &self.street_line1,
            &self.street_line2,
            &self.postcode,
            &self.city,
            &self.phone,
            &self.email,
        ]
        .into_iter()
        .any(|value| value.as_deref().is_some_and(|v| !v.trim().is_empty()))
    }

    /// Build the contract [`LabelParty`]. The country defaults to `FR`.
    #[must_use]
    pub fn to_party(&self) -> LabelParty {
        let country = self
            .country_code
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or(DEFAULT_LABEL_SENDER_COUNTRY)
            .to_ascii_uppercase();
        LabelParty {
            first_name: self.first_name.clone().unwrap_or_default(),
            last_name: self.last_name.clone().unwrap_or_default(),
            company: self.company.clone(),
            street_line1: self.street_line1.clone().unwrap_or_default(),
            street_line2: self.street_line2.clone(),
            postcode: self.postcode.clone().unwrap_or_default(),
            city: self.city.clone().unwrap_or_default(),
            country_code: country,
            phone: self.phone.clone(),
            email: self.email.clone(),
        }
    }
}

/// Resolution of the configured sender address for label readiness and settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelSenderState {
    Missing,
    Invalid,
    Complete(Box<LabelParty>),
}

/// Validate a label party for Chronopost labels.
///
/// The WSDL publishes no length or e-mail/phone format constraint, so this only checks the
/// mandatory postal fields plus XML safety and the shared conservative country/phone/e-mail
/// syntax used by configuration validation. It never invents a carrier limit.
#[must_use]
pub fn is_valid_chronopost_party(party: &LabelParty) -> bool {
    if !party.is_complete() {
        return false;
    }
    let text_ok = |raw: &str| is_xml_safe_text(raw);
    let optional_ok =
        |raw: Option<&str>| raw.is_none_or(|text| text.trim().is_empty() || text_ok(text));
    fn non_blank(raw: Option<&str>) -> Option<&str> {
        raw.filter(|text| !text.trim().is_empty())
    }
    text_ok(party.first_name.trim())
        && text_ok(party.last_name.trim())
        && optional_ok(party.company.as_deref())
        && optional_ok(party.street_line2.as_deref())
        && text_ok(party.street_line1.trim())
        && text_ok(party.postcode.trim())
        && text_ok(party.city.trim())
        && optional_ok(party.phone.as_deref())
        && optional_ok(party.email.as_deref())
        && is_valid_country_code(party.country_code.trim())
        && non_blank(party.phone.as_deref()).is_none_or(is_valid_phone)
        && non_blank(party.email.as_deref()).is_none_or(is_valid_email)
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
    /// Recorded label format (`label.format`, default A4). Chronopost's published WSDL exposes no
    /// format selector; the value is stored/returned for consistency and the carrier PDF is used
    /// as-is.
    pub label_format: LabelFormat,
    /// Merchant sender address used on shipping labels (`label.sender.*`).
    pub label_sender: LabelSenderConfig,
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
            .field("label_format", &self.label_format)
            .field(
                "label_sender_configured",
                &self.label_sender.is_configured(),
            )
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
            label_format: LabelFormat::A4,
            label_sender: LabelSenderConfig::default(),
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

fn set_optional_text(target: &mut Option<String>, value: &Value) -> Option<&'static str> {
    match optional_text(value) {
        Some(text) => {
            *target = text;
            None
        }
        None => Some("must be a string or null"),
    }
}

fn set_optional_country(target: &mut Option<String>, value: &Value) -> Option<&'static str> {
    match optional_text(value) {
        Some(text) => {
            *target = text.map(|country| country.to_ascii_uppercase());
            None
        }
        None => Some("must be a string or null"),
    }
}

impl ChronopostConfig {
    /// Resolution of the configured label sender: missing, malformed or complete.
    #[must_use]
    pub fn label_sender_state(&self) -> LabelSenderState {
        if !self.label_sender.is_configured() {
            return LabelSenderState::Missing;
        }
        let party = self.label_sender.to_party();
        if is_valid_chronopost_party(&party) {
            LabelSenderState::Complete(Box::new(party))
        } else {
            LabelSenderState::Invalid
        }
    }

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
        if let Some(raw) = self.label_sender.country_code.as_deref()
            && !is_valid_country_code(raw)
        {
            reject(
                &mut fields,
                CONFIG_LABEL_SENDER_COUNTRY_CODE,
                "must be a two-letter ISO 3166-1 alpha-2 country code",
            );
        }
        if let Some(raw) = self.label_sender.email.as_deref()
            && !is_valid_email(raw)
        {
            reject(
                &mut fields,
                CONFIG_LABEL_SENDER_EMAIL,
                "must be a valid e-mail address",
            );
        }
        if let Some(raw) = self.label_sender.phone.as_deref()
            && !is_valid_phone(raw)
        {
            reject(
                &mut fields,
                CONFIG_LABEL_SENDER_PHONE,
                "must be a valid phone number: optional +, 6 to 15 digits, at most 20 characters",
            );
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
                CONFIG_LABEL_FORMAT => match value {
                    Value::Null => {
                        cfg.label_format = LabelFormat::A4;
                        None
                    }
                    Value::String(raw) => match LabelFormat::parse(raw) {
                        Some(format) => {
                            cfg.label_format = format;
                            None
                        }
                        None => Some("must be one of a4, a5, 10x15"),
                    },
                    _ => Some("must be one of a4, a5, 10x15"),
                },
                CONFIG_LABEL_SENDER_FIRST_NAME => {
                    set_optional_text(&mut cfg.label_sender.first_name, value)
                }
                CONFIG_LABEL_SENDER_LAST_NAME => {
                    set_optional_text(&mut cfg.label_sender.last_name, value)
                }
                CONFIG_LABEL_SENDER_COMPANY => {
                    set_optional_text(&mut cfg.label_sender.company, value)
                }
                CONFIG_LABEL_SENDER_STREET_LINE1 => {
                    set_optional_text(&mut cfg.label_sender.street_line1, value)
                }
                CONFIG_LABEL_SENDER_STREET_LINE2 => {
                    set_optional_text(&mut cfg.label_sender.street_line2, value)
                }
                CONFIG_LABEL_SENDER_POSTCODE => {
                    set_optional_text(&mut cfg.label_sender.postcode, value)
                }
                CONFIG_LABEL_SENDER_CITY => set_optional_text(&mut cfg.label_sender.city, value),
                CONFIG_LABEL_SENDER_COUNTRY_CODE => {
                    set_optional_country(&mut cfg.label_sender.country_code, value)
                }
                CONFIG_LABEL_SENDER_PHONE => set_optional_text(&mut cfg.label_sender.phone, value),
                CONFIG_LABEL_SENDER_EMAIL => set_optional_text(&mut cfg.label_sender.email, value),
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
        ConfigFieldSchemaWithMetadata {
            required: true,
            default_value: Some(json!(defaults.label_format.as_str())),
            options: vec![
                ConfigSelectOptionWithMetadata {
                    value: "a4".to_owned(),
                    label: "A4".to_owned(),
                    i18n: BTreeMap::from([(
                        "fr-FR".to_owned(),
                        ConfigI18nText::new("A4", None::<String>),
                    )]),
                },
                ConfigSelectOptionWithMetadata {
                    value: "a5".to_owned(),
                    label: "A5".to_owned(),
                    i18n: BTreeMap::from([(
                        "fr-FR".to_owned(),
                        ConfigI18nText::new("A5", None::<String>),
                    )]),
                },
                ConfigSelectOptionWithMetadata {
                    value: "10x15".to_owned(),
                    label: "10 × 15 cm".to_owned(),
                    i18n: BTreeMap::from([(
                        "fr-FR".to_owned(),
                        ConfigI18nText::new("10 × 15 cm", None::<String>),
                    )]),
                },
            ],
            ..field(FieldSpec {
                path: CONFIG_LABEL_FORMAT,
                field_type: ConfigFieldType::Select,
                en: (
                    "Label format",
                    "Format recorded for shipping labels. Chronopost's published shipping service exposes no format selector: the carrier PDF is used as-is and this value is stored with the label.",
                ),
                fr: (
                    "Format de l’étiquette",
                    "Format enregistré pour les étiquettes. Le service d’expédition public de Chronopost n’expose aucun sélecteur de format : le PDF du transporteur est utilisé tel quel et cette valeur est enregistrée avec l’étiquette.",
                ),
            })
        },
        field(FieldSpec {
            path: CONFIG_LABEL_SENDER_FIRST_NAME,
            field_type: ConfigFieldType::Text,
            en: (
                "Sender first name",
                "First name of the merchant sender printed on shipping labels.",
            ),
            fr: (
                "Prénom de l’expéditeur",
                "Prénom de l’expéditeur imprimé sur les étiquettes de transport.",
            ),
        }),
        field(FieldSpec {
            path: CONFIG_LABEL_SENDER_LAST_NAME,
            field_type: ConfigFieldType::Text,
            en: (
                "Sender last name",
                "Last name of the merchant sender printed on shipping labels.",
            ),
            fr: (
                "Nom de l’expéditeur",
                "Nom de l’expéditeur imprimé sur les étiquettes de transport.",
            ),
        }),
        field(FieldSpec {
            path: CONFIG_LABEL_SENDER_COMPANY,
            field_type: ConfigFieldType::Text,
            en: (
                "Sender company",
                "Optional company name of the sender printed on shipping labels.",
            ),
            fr: (
                "Société de l’expéditeur",
                "Nom de société facultatif de l’expéditeur imprimé sur les étiquettes.",
            ),
        }),
        field(FieldSpec {
            path: CONFIG_LABEL_SENDER_STREET_LINE1,
            field_type: ConfigFieldType::Text,
            en: (
                "Sender street",
                "Sender street and house number, e.g. 12 rue de la Paix.",
            ),
            fr: (
                "Adresse de l’expéditeur",
                "Numéro et rue de l’expéditeur (ex. 12 rue de la Paix).",
            ),
        }),
        field(FieldSpec {
            path: CONFIG_LABEL_SENDER_STREET_LINE2,
            field_type: ConfigFieldType::Text,
            en: (
                "Sender address complement",
                "Optional second address line (building, floor, locality).",
            ),
            fr: (
                "Complément d’adresse de l’expéditeur",
                "Deuxième ligne d’adresse facultative (bâtiment, étage, lieu-dit).",
            ),
        }),
        field(FieldSpec {
            path: CONFIG_LABEL_SENDER_POSTCODE,
            field_type: ConfigFieldType::Text,
            en: (
                "Sender postcode",
                "Sender postcode printed on shipping labels.",
            ),
            fr: (
                "Code postal de l’expéditeur",
                "Code postal de l’expéditeur imprimé sur les étiquettes.",
            ),
        }),
        field(FieldSpec {
            path: CONFIG_LABEL_SENDER_CITY,
            field_type: ConfigFieldType::Text,
            en: ("Sender city", "Sender city printed on shipping labels."),
            fr: (
                "Ville de l’expéditeur",
                "Ville de l’expéditeur imprimée sur les étiquettes.",
            ),
        }),
        ConfigFieldSchemaWithMetadata {
            default_value: Some(json!(
                defaults
                    .label_sender
                    .country_code
                    .as_deref()
                    .unwrap_or(DEFAULT_LABEL_SENDER_COUNTRY)
            )),
            ..field(FieldSpec {
                path: CONFIG_LABEL_SENDER_COUNTRY_CODE,
                field_type: ConfigFieldType::Text,
                en: (
                    "Sender country code",
                    "Two-letter ISO 3166-1 country code of the sender (default FR).",
                ),
                fr: (
                    "Pays de l’expéditeur",
                    "Code pays ISO 3166-1 à deux lettres de l’expéditeur (FR par défaut).",
                ),
            })
        },
        field(FieldSpec {
            path: CONFIG_LABEL_SENDER_PHONE,
            field_type: ConfigFieldType::Text,
            en: (
                "Sender phone",
                "Optional sender phone number used by the carrier for delivery notifications.",
            ),
            fr: (
                "Téléphone de l’expéditeur",
                "Numéro de téléphone facultatif de l’expéditeur, utilisé par le transporteur pour les notifications.",
            ),
        }),
        field(FieldSpec {
            path: CONFIG_LABEL_SENDER_EMAIL,
            field_type: ConfigFieldType::Text,
            en: (
                "Sender e-mail",
                "Optional sender e-mail address used by the carrier for notifications.",
            ),
            fr: (
                "E-mail de l’expéditeur",
                "Adresse e-mail facultative de l’expéditeur, utilisée par le transporteur pour les notifications.",
            ),
        }),
    ];

    ConfigSectionSchemaWithMetadata {
        module_id: CHRONOPOST_MODULE_ID.to_owned(),
        section_id: "chronopost".to_owned(),
        label: "Chronopost Pickup".to_owned(),
        description: Some(
            "Deliver to Chronopost Pickup points (Chrono Relais) with weight-band pricing and labels generated from the Admin."
                .to_owned(),
        ),
        scope_level: ScopeLevel::Channel,
        category: ConfigSectionCategory::Shipping,
        order: 30,
        i18n: i18n(
            "Chronopost — Relais Pickup",
            "Livraison en relais Pickup (Chrono Relais), tarifée par tranches de poids. Les étiquettes sont générées depuis l’Admin.",
        ),
        fields,
    }
}
