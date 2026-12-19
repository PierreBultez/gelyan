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
pub const MONDIAL_RELAY_MODULE_ID: &str = "shipping_mondial_relay";
/// Stable carrier code stored in `carts.shipping_carrier_code` and `orders.shipping_carrier_code`.
pub const MONDIAL_RELAY_CARRIER_CODE: &str = "mondial_relay";

/// Standard Point Relais® method code (API1 delivery mode `24R`).
pub const METHOD_RELAY: &str = "relay";
/// Optional XL Point Relais® method code (API1 delivery mode `24L`, disabled by default).
pub const METHOD_RELAY_XL: &str = "relay_xl";

pub const CONFIG_ENABLED: &str = "enabled";
pub const CONFIG_CREDENTIALS_ENSEIGNE: &str = "credentials.enseigne";
pub const CONFIG_CREDENTIALS_PRIVATE_KEY: &str = "credentials.private_key";
pub const CONFIG_RELAY_ENABLED: &str = "relay.enabled";
pub const CONFIG_RELAY_TITLE: &str = "relay.title";
pub const CONFIG_RELAY_XL_ENABLED: &str = "relay_xl.enabled";
pub const CONFIG_RELAY_XL_TITLE: &str = "relay_xl.title";
pub const CONFIG_ALLOWED_COUNTRIES: &str = "allowed_countries";
pub const CONFIG_MAX_WEIGHT_GRAMS: &str = "max_weight_grams";
pub const CONFIG_RELAY_XL_MAX_WEIGHT_GRAMS: &str = "relay_xl.max_weight_grams";
pub const CONFIG_MAX_RESULTS: &str = "max_results";
pub const CONFIG_FREE_SHIPPING_THRESHOLD: &str = "free_shipping_threshold";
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

/// Published Mondial Relay limit for standard Point Relais® parcels (`24R`, V-5.14 p. 9).
pub const DEFAULT_MAX_WEIGHT_GRAMS: i64 = 25_000;
/// Published Mondial Relay limit for XL Point Relais® parcels (`24L`).
pub const DEFAULT_RELAY_XL_MAX_WEIGHT_GRAMS: i64 = 30_000;
/// Absolute upper bound across every Mondial Relay mode.
pub const MAX_ALLOWED_WEIGHT_GRAMS: i64 = 30_000;

/// Hard carrier ceiling for a method: 25 kg for `relay` (24R), 30 kg for `relay_xl` (24L).
#[must_use]
pub fn carrier_ceiling_grams(method_code: &str) -> i64 {
    match method_code {
        METHOD_RELAY_XL => DEFAULT_RELAY_XL_MAX_WEIGHT_GRAMS,
        _ => DEFAULT_MAX_WEIGHT_GRAMS,
    }
}
pub const DEFAULT_MAX_RESULTS: u8 = 10;
pub const MAX_ALLOWED_RESULTS: u8 = 20;

/// Supported destination countries for Mondial Relay API1 in P1.4b (`FR` default; `BE` & `LU` opt-in).
pub const SUPPORTED_COUNTRIES: [&str; 3] = ["FR", "BE", "LU"];

/// Single weight-band pricing row configured per destination country and relay method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeightBandRow {
    /// Destination ISO 3166-1 alpha-2 country code (`FR`, `BE`, `LU`).
    pub country_code: String,
    /// Method code (`relay` or `relay_xl`). Defaults to `relay`.
    #[serde(default = "default_method_relay")]
    pub method_code: String,
    /// Inclusive upper weight bound in grams (e.g. `1000`, `2000`, `5000`, `25000`).
    pub up_to_grams: i64,
    /// Shipping rate price as base-10 string (never float; TTC on TTC channels, HT on HT channels).
    pub price: String,
}

fn default_method_relay() -> String {
    METHOD_RELAY.to_owned()
}

/// Sender address used on shipping labels (merchant settings, never a secret).
///
/// All fields are optional in configuration validation so the rest of the module can be saved;
/// [`MondialRelayConfig::label_sender_state`] and `label_readiness` report what is missing or
/// malformed. The address is not printed in `Debug`.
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
    /// No sender field was configured.
    Missing,
    /// Some sender fields are present, but the address is incomplete or malformed.
    Invalid,
    /// The address is complete and satisfies the API2 documented limits.
    Complete(Box<LabelParty>),
}

/// Validate a label party against the Mondial Relay API2 address constraints.
///
/// Limits come from the Dual Carrier API V-2.7.1 address table: Firstname/Lastname 32,
/// AddressAdd2/3 30, Streetname (+ HouseNo) 40, PostCode 2–10, City 2–30, phone 20, e-mail 70.
/// Optional phone/e-mail syntax is checked too, so a malformed sender never reaches the carrier.
#[must_use]
pub fn is_valid_api2_party(party: &LabelParty) -> bool {
    if !party.is_complete() {
        return false;
    }
    let text_ok = |raw: &str, max: usize| is_xml_safe_text(raw) && raw.chars().count() <= max;
    let optional_text_ok = |raw: Option<&str>, max: usize| {
        raw.is_none_or(|text| text.trim().is_empty() || text_ok(text, max))
    };
    fn non_blank(raw: Option<&str>) -> Option<&str> {
        raw.filter(|text| !text.trim().is_empty())
    }
    let street = party.street_line1.trim();
    let postcode = party.postcode.trim();
    let city = party.city.trim();
    text_ok(party.first_name.trim(), 32)
        && text_ok(party.last_name.trim(), 32)
        && optional_text_ok(party.company.as_deref(), 30)
        && optional_text_ok(party.street_line2.as_deref(), 30)
        && !street.is_empty()
        && text_ok(street, 40)
        && (2..=10).contains(&postcode.chars().count())
        && text_ok(postcode, 10)
        && (2..=30).contains(&city.chars().count())
        && text_ok(city, 30)
        && is_valid_country_code(party.country_code.trim())
        && optional_text_ok(party.phone.as_deref(), 20)
        && non_blank(party.phone.as_deref()).is_none_or(is_valid_phone)
        && optional_text_ok(party.email.as_deref(), 70)
        && non_blank(party.email.as_deref()).is_none_or(is_valid_email)
}

/// Optional text override: `null` or a blank string clears the value; a non-string is an error.
fn optional_text_override(value: &Value) -> Option<Option<String>> {
    match value {
        Value::Null => Some(None),
        Value::String(raw) => {
            let trimmed = raw.trim();
            Some((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        _ => None,
    }
}

/// Default FR / BE / LU weight-band matrix for Mondial Relay.
#[must_use]
pub fn default_weight_bands() -> Vec<WeightBandRow> {
    vec![
        WeightBandRow {
            country_code: "FR".to_owned(),
            method_code: METHOD_RELAY.to_owned(),
            up_to_grams: 1_000,
            price: "4.40".to_owned(),
        },
        WeightBandRow {
            country_code: "FR".to_owned(),
            method_code: METHOD_RELAY.to_owned(),
            up_to_grams: 3_000,
            price: "5.90".to_owned(),
        },
        WeightBandRow {
            country_code: "FR".to_owned(),
            method_code: METHOD_RELAY.to_owned(),
            up_to_grams: 10_000,
            price: "8.90".to_owned(),
        },
        WeightBandRow {
            country_code: "FR".to_owned(),
            method_code: METHOD_RELAY.to_owned(),
            up_to_grams: 25_000,
            price: "14.90".to_owned(),
        },
        WeightBandRow {
            country_code: "BE".to_owned(),
            method_code: METHOD_RELAY.to_owned(),
            up_to_grams: 3_000,
            price: "5.90".to_owned(),
        },
        WeightBandRow {
            country_code: "BE".to_owned(),
            method_code: METHOD_RELAY.to_owned(),
            up_to_grams: 25_000,
            price: "12.90".to_owned(),
        },
        WeightBandRow {
            country_code: "LU".to_owned(),
            method_code: METHOD_RELAY.to_owned(),
            up_to_grams: 3_000,
            price: "5.90".to_owned(),
        },
        WeightBandRow {
            country_code: "LU".to_owned(),
            method_code: METHOD_RELAY.to_owned(),
            up_to_grams: 25_000,
            price: "12.90".to_owned(),
        },
        WeightBandRow {
            country_code: "FR".to_owned(),
            method_code: METHOD_RELAY_XL.to_owned(),
            up_to_grams: 10_000,
            price: "11.90".to_owned(),
        },
        WeightBandRow {
            country_code: "FR".to_owned(),
            method_code: METHOD_RELAY_XL.to_owned(),
            up_to_grams: 25_000,
            price: "18.90".to_owned(),
        },
        WeightBandRow {
            country_code: "FR".to_owned(),
            method_code: METHOD_RELAY_XL.to_owned(),
            up_to_grams: 30_000,
            price: "22.90".to_owned(),
        },
    ]
}

/// Resolved channel configuration for Mondial Relay.
///
/// Credentials are masked in [`std::fmt::Debug`] so they can never leak into logs.
#[derive(Clone, PartialEq, Eq)]
pub struct MondialRelayConfig {
    pub enabled: bool,
    pub enseigne: Option<String>,
    pub private_key: Option<String>,
    pub relay_enabled: bool,
    pub relay_title: String,
    pub relay_xl_enabled: bool,
    pub relay_xl_title: String,
    pub allowed_countries: Vec<String>,
    /// Merchant cap for `relay` (24R), bounded to 25 000 g.
    pub max_weight_grams: i64,
    /// Merchant cap for `relay_xl` (24L), bounded to 30 000 g and independent from `relay`.
    pub relay_xl_max_weight_grams: i64,
    pub max_results: u8,
    pub free_shipping_threshold: Option<Decimal>,
    pub weight_bands: Vec<WeightBandRow>,
    /// Output format of the shipping label (`label.format`, default A4).
    pub label_format: LabelFormat,
    /// Merchant sender address printed on labels (`label.sender.*`).
    pub label_sender: LabelSenderConfig,
}

impl std::fmt::Debug for MondialRelayConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MondialRelayConfig")
            .field("enabled", &self.enabled)
            .field("enseigne_configured", &self.enseigne.is_some())
            .field("private_key_configured", &self.private_key.is_some())
            .field("relay_enabled", &self.relay_enabled)
            .field("relay_xl_enabled", &self.relay_xl_enabled)
            .field("allowed_countries", &self.allowed_countries)
            .field("max_weight_grams", &self.max_weight_grams)
            .field("relay_xl_max_weight_grams", &self.relay_xl_max_weight_grams)
            .field("max_results", &self.max_results)
            .field("free_shipping_threshold", &self.free_shipping_threshold)
            .field("weight_bands_count", &self.weight_bands.len())
            .field("label_format", &self.label_format)
            .field(
                "label_sender_configured",
                &self.label_sender.is_configured(),
            )
            .finish()
    }
}

impl Default for MondialRelayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            enseigne: None,
            private_key: None,
            relay_enabled: true,
            relay_title: "Point Relais Mondial Relay".to_owned(),
            relay_xl_enabled: false,
            relay_xl_title: "Point Relais XL Mondial Relay".to_owned(),
            allowed_countries: vec!["FR".to_owned()],
            max_weight_grams: DEFAULT_MAX_WEIGHT_GRAMS,
            relay_xl_max_weight_grams: DEFAULT_RELAY_XL_MAX_WEIGHT_GRAMS,
            max_results: DEFAULT_MAX_RESULTS,
            free_shipping_threshold: None,
            weight_bands: default_weight_bands(),
            label_format: LabelFormat::A4,
            label_sender: LabelSenderConfig::default(),
        }
    }
}

/// Validate a Mondial Relay API1 `Enseigne` merchant code against the V-5.14 contract
/// (`^[0-9A-Z]{2}[0-9A-Z ]{6}$`): exactly 8 positions, uppercase letters or digits, spaces
/// allowed after the first two. Spaces are significant and are signed and sent verbatim.
#[must_use]
pub fn is_valid_enseigne(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 8
        && bytes[..2]
            .iter()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
        && bytes[2..]
            .iter()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase() || *b == b' ')
}

/// Validate a Mondial Relay API2 `CustomerId` (`^[0-9A-Z]{2}[0-9A-Z ]{6}$`): exactly 8 positions,
/// two uppercase letters or digits, then six uppercase letters, digits or spaces. Spaces are
/// significant and sent verbatim.
#[must_use]
pub fn is_valid_api2_customer_id(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 8
        && bytes[..2]
            .iter()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
        && bytes[2..]
            .iter()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase() || *b == b' ')
}

/// Normalize a stored `Enseigne`: only line breaks and tabs around the value are removed; spaces
/// are part of the 8-position code and are kept.
#[must_use]
pub fn normalize_enseigne(raw: &str) -> String {
    raw.trim_matches(|c: char| c != ' ' && c.is_whitespace())
        .to_owned()
}

/// Validate a Mondial Relay API1 private key format (non-empty printable ASCII, no control chars).
#[must_use]
pub fn is_valid_private_key(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty()
        && t.len() <= 128
        && t.bytes()
            .all(|b| b.is_ascii_graphic() && !b.is_ascii_control())
}

impl MondialRelayConfig {
    /// Resolution of the configured label sender: missing, malformed or complete.
    #[must_use]
    pub fn label_sender_state(&self) -> LabelSenderState {
        if !self.label_sender.is_configured() {
            return LabelSenderState::Missing;
        }
        let party = self.label_sender.to_party();
        if is_valid_api2_party(&party) {
            LabelSenderState::Complete(Box::new(party))
        } else {
            LabelSenderState::Invalid
        }
    }

    /// Returns `(enseigne, private_key)` when both secrets are present and syntactically valid.
    #[must_use]
    pub fn valid_credentials(&self) -> Option<(&str, &str)> {
        let enseigne = self.enseigne.as_deref()?;
        let key = self.private_key.as_deref().map(str::trim)?;
        if is_valid_enseigne(enseigne) && is_valid_private_key(key) {
            Some((enseigne, key))
        } else {
            None
        }
    }

    /// Whether the module has valid credentials and is enabled for checkout.
    #[must_use]
    pub fn is_effectively_enabled(&self) -> bool {
        self.enabled
            && self.valid_credentials().is_some()
            && (self.relay_enabled || self.relay_xl_enabled)
    }

    /// Whether `country_code` (ISO-2) is enabled for this channel.
    #[must_use]
    pub fn allows_country(&self, country_code: &str) -> bool {
        let norm = country_code.trim().to_ascii_uppercase();
        self.allowed_countries
            .iter()
            .any(|c| c.trim().eq_ignore_ascii_case(&norm))
    }

    /// Whether `method_code` is enabled in this channel.
    #[must_use]
    pub fn is_method_enabled(&self, method_code: &str) -> bool {
        match method_code {
            METHOD_RELAY => self.relay_enabled,
            METHOD_RELAY_XL => self.relay_xl_enabled,
            _ => false,
        }
    }

    /// Effective maximum parcel weight in grams for a method: the merchant cap of that mode,
    /// never above the carrier ceiling (25 kg for `relay` / 24R, 30 kg for `relay_xl` / 24L).
    #[must_use]
    pub fn effective_max_weight_grams(&self, method_code: &str) -> i64 {
        let configured = match method_code {
            METHOD_RELAY_XL => self.relay_xl_max_weight_grams,
            _ => self.max_weight_grams,
        };
        configured.clamp(1, carrier_ceiling_grams(method_code))
    }

    /// Countries where `method_code` can deliver `total_weight_grams` right now: mode enabled,
    /// country enabled, weight within the mode cap and a pricing band available.
    #[must_use]
    pub fn eligible_countries(&self, method_code: &str, total_weight_grams: i64) -> Vec<String> {
        if !self.is_effectively_enabled() || !self.is_method_enabled(method_code) {
            return Vec::new();
        }
        SUPPORTED_COUNTRIES
            .iter()
            .filter(|cc| self.allows_country(cc))
            .filter(|cc| {
                self.matching_band(cc, method_code, total_weight_grams)
                    .is_some()
            })
            .map(|cc| (*cc).to_owned())
            .collect()
    }

    /// Find the cheapest matching weight band (`up_to_grams >= weight_grams`, smallest `up_to_grams`).
    #[must_use]
    pub fn matching_band(
        &self,
        country_code: &str,
        method_code: &str,
        total_weight_grams: i64,
    ) -> Option<(i64, Decimal)> {
        let cap = self.effective_max_weight_grams(method_code);
        if total_weight_grams < 0 || total_weight_grams > cap {
            return None;
        }
        let norm_country = country_code.trim().to_ascii_uppercase();
        let mut best: Option<(i64, Decimal)> = None;
        for row in &self.weight_bands {
            if !row.country_code.trim().eq_ignore_ascii_case(&norm_country) {
                continue;
            }
            if row.method_code.trim() != method_code {
                continue;
            }
            if row.up_to_grams < total_weight_grams {
                continue;
            }
            let Ok(price) = Decimal::from_str(row.price.trim()) else {
                continue;
            };
            if price < Decimal::ZERO {
                continue;
            }
            let replace = match best {
                None => true,
                Some((prev_w, prev_p)) => {
                    row.up_to_grams < prev_w || (row.up_to_grams == prev_w && price < prev_p)
                }
            };
            if replace {
                best = Some((row.up_to_grams, price));
            }
        }
        best
    }

    /// Validate configuration invariants before saving to `config_values`.
    pub fn validate(&self) -> Result<(), GelyanError> {
        let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();

        if let Some(raw) = self.enseigne.as_deref()
            && !is_valid_enseigne(raw)
        {
            fields.insert(
                CONFIG_CREDENTIALS_ENSEIGNE.to_owned(),
                vec![
                    "must be exactly 8 positions: 2 uppercase letters or digits, then 6 uppercase letters, digits or spaces"
                        .to_owned(),
                ],
            );
        }
        if let Some(raw) = self.private_key.as_deref()
            && !is_valid_private_key(raw)
        {
            fields.insert(
                CONFIG_CREDENTIALS_PRIVATE_KEY.to_owned(),
                vec!["must be a non-empty printable ASCII key (max 128 chars)".to_owned()],
            );
        }
        if self.allowed_countries.is_empty() {
            fields.insert(
                CONFIG_ALLOWED_COUNTRIES.to_owned(),
                vec!["at least one destination country must be selected".to_owned()],
            );
        } else if let Some(bad) = self.allowed_countries.iter().find(|c| {
            let norm = c.trim().to_ascii_uppercase();
            !SUPPORTED_COUNTRIES.contains(&norm.as_str())
        }) {
            fields.insert(
                CONFIG_ALLOWED_COUNTRIES.to_owned(),
                vec![format!("unsupported country '{bad}'; allowed: FR, BE, LU")],
            );
        }
        if self.max_weight_grams < 1 || self.max_weight_grams > DEFAULT_MAX_WEIGHT_GRAMS {
            fields.insert(
                CONFIG_MAX_WEIGHT_GRAMS.to_owned(),
                vec![format!(
                    "must be between 1 and {DEFAULT_MAX_WEIGHT_GRAMS} grams (Point Relais 24R limit)"
                )],
            );
        }
        if self.relay_xl_max_weight_grams < 1
            || self.relay_xl_max_weight_grams > DEFAULT_RELAY_XL_MAX_WEIGHT_GRAMS
        {
            fields.insert(
                CONFIG_RELAY_XL_MAX_WEIGHT_GRAMS.to_owned(),
                vec![format!(
                    "must be between 1 and {DEFAULT_RELAY_XL_MAX_WEIGHT_GRAMS} grams (Point Relais XL 24L limit)"
                )],
            );
        }
        if self.max_results < 1 || self.max_results > MAX_ALLOWED_RESULTS {
            fields.insert(
                CONFIG_MAX_RESULTS.to_owned(),
                vec![format!("must be between 1 and {MAX_ALLOWED_RESULTS}")],
            );
        }
        if let Some(threshold) = self.free_shipping_threshold
            && threshold < Decimal::ZERO
        {
            fields.insert(
                CONFIG_FREE_SHIPPING_THRESHOLD.to_owned(),
                vec!["must be >= 0".to_owned()],
            );
        }
        // Two bands with the same country, method and limit make the price depend on their
        // order (P14C-016).
        let mut seen = std::collections::BTreeSet::new();
        for (idx, row) in self.weight_bands.iter().enumerate() {
            let cc = row.country_code.trim().to_ascii_uppercase();
            if !seen.insert((
                cc.clone(),
                row.method_code.trim().to_owned(),
                row.up_to_grams,
            )) {
                fields.insert(
                    format!("{CONFIG_WEIGHT_BANDS}[{idx}].up_to_grams"),
                    vec![
                        "repeats the country, method and weight limit of an earlier band"
                            .to_owned(),
                    ],
                );
            }
            if !SUPPORTED_COUNTRIES.contains(&cc.as_str()) {
                fields.insert(
                    format!("{CONFIG_WEIGHT_BANDS}[{idx}].country_code"),
                    vec!["must be one of FR, BE, LU".to_owned()],
                );
            }
            if !matches!(row.method_code.trim(), METHOD_RELAY | METHOD_RELAY_XL) {
                fields.insert(
                    format!("{CONFIG_WEIGHT_BANDS}[{idx}].method_code"),
                    vec!["must be 'relay' or 'relay_xl'".to_owned()],
                );
            }
            let ceiling = carrier_ceiling_grams(row.method_code.trim());
            if row.up_to_grams < 1 || row.up_to_grams > ceiling {
                fields.insert(
                    format!("{CONFIG_WEIGHT_BANDS}[{idx}].up_to_grams"),
                    vec![format!(
                        "must be between 1 and {ceiling} grams for method '{}'",
                        row.method_code.trim()
                    )],
                );
            }
            if Decimal::from_str(row.price.trim())
                .map(|p| p < Decimal::ZERO)
                .unwrap_or(true)
            {
                fields.insert(
                    format!("{CONFIG_WEIGHT_BANDS}[{idx}].price"),
                    vec!["must be a non-negative base-10 decimal string".to_owned()],
                );
            }
        }

        if let Some(raw) = self.label_sender.country_code.as_deref()
            && !is_valid_country_code(raw)
        {
            fields.insert(
                CONFIG_LABEL_SENDER_COUNTRY_CODE.to_owned(),
                vec!["must be a two-letter ISO 3166-1 alpha-2 country code".to_owned()],
            );
        }
        if let Some(raw) = self.label_sender.email.as_deref()
            && (!is_valid_email(raw) || raw.trim().chars().count() > 70)
        {
            fields.insert(
                CONFIG_LABEL_SENDER_EMAIL.to_owned(),
                vec!["must be a valid e-mail address of at most 70 characters".to_owned()],
            );
        }
        if let Some(raw) = self.label_sender.phone.as_deref()
            && !is_valid_phone(raw)
        {
            fields.insert(
                CONFIG_LABEL_SENDER_PHONE.to_owned(),
                vec![
                    "must be a valid phone number: optional +, 6 to 15 digits, at most 20 characters"
                        .to_owned(),
                ],
            );
        }

        if !fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "invalid_shipping_config".to_owned(),
                message: "invalid Mondial Relay shipping configuration".to_owned(),
                fields,
            });
        }
        Ok(())
    }

    /// Apply explicit overrides from `config_values` on top of defaults.
    pub fn apply_overrides(
        &self,
        overrides: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Self, GelyanError> {
        let mut cfg = self.clone();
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
        if let Some(v) = overrides.get(CONFIG_CREDENTIALS_ENSEIGNE) {
            if v.is_null() {
                cfg.enseigne = None;
            } else if let Some(s) = v.as_str() {
                let normalized = normalize_enseigne(s);
                cfg.enseigne = (!normalized.trim().is_empty()).then_some(normalized);
            } else {
                fields.insert(
                    CONFIG_CREDENTIALS_ENSEIGNE.to_owned(),
                    vec!["must be a string".to_owned()],
                );
            }
        }
        if let Some(v) = overrides.get(CONFIG_CREDENTIALS_PRIVATE_KEY) {
            if v.is_null() {
                cfg.private_key = None;
            } else if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                cfg.private_key = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            } else {
                fields.insert(
                    CONFIG_CREDENTIALS_PRIVATE_KEY.to_owned(),
                    vec!["must be a string".to_owned()],
                );
            }
        }
        if let Some(v) = overrides.get(CONFIG_RELAY_ENABLED) {
            match v.as_bool() {
                Some(b) => cfg.relay_enabled = b,
                None => {
                    fields.insert(
                        CONFIG_RELAY_ENABLED.to_owned(),
                        vec!["must be a boolean".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_RELAY_TITLE) {
            if let Some(s) = v.as_str()
                && !s.trim().is_empty()
            {
                cfg.relay_title = s.trim().to_owned();
            } else if !v.is_null() {
                fields.insert(
                    CONFIG_RELAY_TITLE.to_owned(),
                    vec!["must be a non-empty string".to_owned()],
                );
            }
        }
        if let Some(v) = overrides.get(CONFIG_RELAY_XL_ENABLED) {
            match v.as_bool() {
                Some(b) => cfg.relay_xl_enabled = b,
                None => {
                    fields.insert(
                        CONFIG_RELAY_XL_ENABLED.to_owned(),
                        vec!["must be a boolean".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_RELAY_XL_TITLE) {
            if let Some(s) = v.as_str()
                && !s.trim().is_empty()
            {
                cfg.relay_xl_title = s.trim().to_owned();
            } else if !v.is_null() {
                fields.insert(
                    CONFIG_RELAY_XL_TITLE.to_owned(),
                    vec!["must be a non-empty string".to_owned()],
                );
            }
        }
        if let Some(v) = overrides.get(CONFIG_ALLOWED_COUNTRIES) {
            match v.as_array() {
                Some(arr) => {
                    let mut out = Vec::with_capacity(arr.len());
                    for item in arr {
                        match item.as_str() {
                            Some(s) if !s.trim().is_empty() => {
                                out.push(s.trim().to_ascii_uppercase());
                            }
                            _ => {
                                fields.insert(
                                    CONFIG_ALLOWED_COUNTRIES.to_owned(),
                                    vec!["must be an array of ISO-2 country codes".to_owned()],
                                );
                                break;
                            }
                        }
                    }
                    cfg.allowed_countries = out;
                }
                None => {
                    fields.insert(
                        CONFIG_ALLOWED_COUNTRIES.to_owned(),
                        vec!["must be an array of ISO-2 country codes".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_MAX_WEIGHT_GRAMS) {
            match v.as_i64() {
                Some(n) => cfg.max_weight_grams = n,
                None => {
                    fields.insert(
                        CONFIG_MAX_WEIGHT_GRAMS.to_owned(),
                        vec!["must be an integer".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_RELAY_XL_MAX_WEIGHT_GRAMS) {
            match v.as_i64() {
                Some(n) => cfg.relay_xl_max_weight_grams = n,
                None => {
                    fields.insert(
                        CONFIG_RELAY_XL_MAX_WEIGHT_GRAMS.to_owned(),
                        vec!["must be an integer".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_MAX_RESULTS) {
            match v.as_i64().and_then(|n| u8::try_from(n).ok()) {
                Some(n) => cfg.max_results = n,
                None => {
                    fields.insert(
                        CONFIG_MAX_RESULTS.to_owned(),
                        vec!["must be an integer between 1 and 20".to_owned()],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_FREE_SHIPPING_THRESHOLD) {
            if v.is_null() {
                cfg.free_shipping_threshold = None;
            } else if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    cfg.free_shipping_threshold = None;
                } else {
                    match Decimal::from_str(trimmed) {
                        Ok(d) => cfg.free_shipping_threshold = Some(round_currency(d, 2)),
                        Err(_) => {
                            fields.insert(
                                CONFIG_FREE_SHIPPING_THRESHOLD.to_owned(),
                                vec!["must be a base-10 decimal string".to_owned()],
                            );
                        }
                    }
                }
            } else {
                fields.insert(
                    CONFIG_FREE_SHIPPING_THRESHOLD.to_owned(),
                    vec!["must be a base-10 decimal string".to_owned()],
                );
            }
        }
        if let Some(v) = overrides.get(CONFIG_WEIGHT_BANDS) {
            match serde_json::from_value::<Vec<WeightBandRow>>(v.clone()) {
                Ok(rows) => cfg.weight_bands = rows,
                Err(_) => {
                    fields.insert(
                        CONFIG_WEIGHT_BANDS.to_owned(),
                        vec![
                            "must be a JSON array of weight band rows (country_code, method_code, up_to_grams, price)"
                                .to_owned(),
                        ],
                    );
                }
            }
        }
        if let Some(v) = overrides.get(CONFIG_LABEL_FORMAT) {
            match v {
                Value::Null => cfg.label_format = LabelFormat::A4,
                Value::String(raw) => match LabelFormat::parse(raw) {
                    Some(format) => cfg.label_format = format,
                    None => {
                        fields.insert(
                            CONFIG_LABEL_FORMAT.to_owned(),
                            vec!["must be one of a4, a5, 10x15".to_owned()],
                        );
                    }
                },
                _ => {
                    fields.insert(
                        CONFIG_LABEL_FORMAT.to_owned(),
                        vec!["must be one of a4, a5, 10x15".to_owned()],
                    );
                }
            }
        }
        {
            let sender = &mut cfg.label_sender;
            let targets: [(&str, &mut Option<String>); 10] = [
                (CONFIG_LABEL_SENDER_FIRST_NAME, &mut sender.first_name),
                (CONFIG_LABEL_SENDER_LAST_NAME, &mut sender.last_name),
                (CONFIG_LABEL_SENDER_COMPANY, &mut sender.company),
                (CONFIG_LABEL_SENDER_STREET_LINE1, &mut sender.street_line1),
                (CONFIG_LABEL_SENDER_STREET_LINE2, &mut sender.street_line2),
                (CONFIG_LABEL_SENDER_POSTCODE, &mut sender.postcode),
                (CONFIG_LABEL_SENDER_CITY, &mut sender.city),
                (CONFIG_LABEL_SENDER_COUNTRY_CODE, &mut sender.country_code),
                (CONFIG_LABEL_SENDER_PHONE, &mut sender.phone),
                (CONFIG_LABEL_SENDER_EMAIL, &mut sender.email),
            ];
            for (path, target) in targets {
                let Some(value) = overrides.get(path) else {
                    continue;
                };
                match optional_text_override(value) {
                    Some(text) => {
                        *target = if path == CONFIG_LABEL_SENDER_COUNTRY_CODE {
                            text.map(|country| country.to_ascii_uppercase())
                        } else {
                            text
                        };
                    }
                    None => {
                        fields.insert(path.to_owned(), vec!["must be a string or null".to_owned()]);
                    }
                }
            }
        }

        if !fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "invalid_shipping_config".to_owned(),
                message: "invalid Mondial Relay shipping configuration".to_owned(),
                fields,
            });
        }
        cfg.validate()?;
        Ok(cfg)
    }
}

/// Declarative configuration schema rendered automatically by the Angular v22 Admin UI.
#[must_use]
pub fn config_section_schema_with_defaults(
    defaults: &MondialRelayConfig,
) -> ConfigSectionSchemaWithMetadata {
    let fr = |label: &str, desc: Option<&str>| {
        BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
    };
    let option = |value: &str, en: &str, fr_label: &str| ConfigSelectOptionWithMetadata {
        value: value.to_owned(),
        label: en.to_owned(),
        i18n: fr(fr_label, None),
    };
    let default_bands = serde_json::to_value(&defaults.weight_bands).unwrap_or_else(|_| json!([]));

    ConfigSectionSchemaWithMetadata {
        module_id: MONDIAL_RELAY_MODULE_ID.to_owned(),
        section_id: "mondial_relay".to_owned(),
        label: "Mondial Relay (Point Relais)".to_owned(),
        description: Some(
            "Deliver to Mondial Relay pick-up points (24R) and optional XL points (24L) with weight-band pricing."
                .to_owned(),
        ),
        scope_level: ScopeLevel::Channel,
        category: ConfigSectionCategory::Shipping,
        order: 20,
        i18n: fr(
            "Mondial Relay — Point Relais",
            Some(
                "Livraison en Point Relais Mondial Relay (24R) et en option Point Relais XL (24L), tarifée par tranches de poids.",
            ),
        ),
        fields: vec![
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_ENABLED.to_owned(),
                label: "Enable Mondial Relay".to_owned(),
                description: Some(
                    "Offer Mondial Relay pick-up points on this channel once valid API1 credentials are saved."
                        .to_owned(),
                ),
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
                    Some(
                        "Proposer la livraison en Point Relais sur ce canal dès que les identifiants API1 sont enregistrés.",
                    ),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_CREDENTIALS_ENSEIGNE.to_owned(),
                label: "Merchant code (Enseigne)".to_owned(),
                description: Some(
                    "Mondial Relay API1 merchant code (stored encrypted, never shown back)."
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
                    "Code enseigne (API1)",
                    Some(
                        "Code enseigne Mondial Relay API1 (stocké chiffré, jamais renvoyé en clair).",
                    ),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_CREDENTIALS_PRIVATE_KEY.to_owned(),
                label: "Private key".to_owned(),
                description: Some(
                    "Mondial Relay API1 private key used to sign point searches (stored encrypted)."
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
                    "Clé privée (API1)",
                    Some(
                        "Clé privée Mondial Relay API1 utilisée pour signer les recherches (stockée chiffrée).",
                    ),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_RELAY_ENABLED.to_owned(),
                label: "Enable standard Point Relais (24R)".to_owned(),
                description: None,
                field_type: ConfigFieldType::Boolean,
                required: false,
                default_value: Some(json!(defaults.relay_enabled)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr("Activer Point Relais (24R)", None),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_RELAY_TITLE.to_owned(),
                label: "Point Relais label".to_owned(),
                description: None,
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: Some(json!(defaults.relay_title)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr("Libellé Point Relais", None),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_RELAY_XL_ENABLED.to_owned(),
                label: "Enable Point Relais XL (24L)".to_owned(),
                description: Some(
                    "Enable only if your Mondial Relay contract includes 24L XL relay delivery."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Boolean,
                required: false,
                default_value: Some(json!(defaults.relay_xl_enabled)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: true,
                unit: None,
                i18n: fr(
                    "Activer Point Relais XL (24L)",
                    Some(
                        "À activer uniquement si votre contrat Mondial Relay inclut le mode 24L.",
                    ),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_RELAY_XL_TITLE.to_owned(),
                label: "Point Relais XL label".to_owned(),
                description: None,
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: Some(json!(defaults.relay_xl_title)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: true,
                unit: None,
                i18n: fr("Libellé Point Relais XL", None),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_ALLOWED_COUNTRIES.to_owned(),
                label: "Destination countries".to_owned(),
                description: Some(
                    "Countries where Mondial Relay pick-up points are offered (France by default; Belgium and Luxembourg opt-in)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::MultiSelect,
                required: true,
                default_value: Some(json!(defaults.allowed_countries)),
                options: vec![
                    option("FR", "France", "France"),
                    option("BE", "Belgium", "Belgique"),
                    option("LU", "Luxembourg", "Luxembourg"),
                ],
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Pays de destination",
                    Some(
                        "Pays dans lesquels la livraison en Point Relais est proposée (France par défaut ; Belgique et Luxembourg en option).",
                    ),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_FREE_SHIPPING_THRESHOLD.to_owned(),
                label: "Free shipping threshold".to_owned(),
                description: Some(
                    "Optional minimum merchandise subtotal for free Point Relais delivery (leave empty to disable)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Decimal,
                required: false,
                default_value: defaults
                    .free_shipping_threshold
                    .map(|v| json!(round_currency(v, 2).to_string())),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Seuil de gratuité",
                    Some(
                        "Sous-total marchandises minimum pour offrir la livraison en Point Relais (laisser vide pour désactiver).",
                    ),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_MAX_WEIGHT_GRAMS.to_owned(),
                label: "Maximum parcel weight (Point Relais 24R)".to_owned(),
                description: Some(
                    "Maximum cart weight in grams for standard Point Relais (default and carrier limit 25 000 g)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Integer,
                required: true,
                default_value: Some(json!(defaults.max_weight_grams)),
                options: Vec::new(),
                min: Some(1),
                max: Some(DEFAULT_MAX_WEIGHT_GRAMS),
                advanced: true,
                unit: Some("g".to_owned()),
                i18n: fr(
                    "Poids maximum du colis (Point Relais)",
                    Some("Poids maximum du panier en grammes pour le Point Relais standard (défaut et limite transporteur : 25 000 g)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_RELAY_XL_MAX_WEIGHT_GRAMS.to_owned(),
                label: "Maximum parcel weight (Point Relais XL 24L)".to_owned(),
                description: Some(
                    "Maximum cart weight in grams for XL Point Relais (default and carrier limit 30 000 g)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Integer,
                required: true,
                default_value: Some(json!(defaults.relay_xl_max_weight_grams)),
                options: Vec::new(),
                min: Some(1),
                max: Some(DEFAULT_RELAY_XL_MAX_WEIGHT_GRAMS),
                advanced: true,
                unit: Some("g".to_owned()),
                i18n: fr(
                    "Poids maximum du colis (Point Relais XL)",
                    Some("Poids maximum du panier en grammes pour le Point Relais XL (défaut et limite transporteur : 30 000 g)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_MAX_RESULTS.to_owned(),
                label: "Number of points displayed".to_owned(),
                description: Some(
                    "Maximum number of pick-up points returned per search (1 to 20, default 10)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Integer,
                required: true,
                default_value: Some(json!(defaults.max_results)),
                options: Vec::new(),
                min: Some(1),
                max: Some(i64::from(MAX_ALLOWED_RESULTS)),
                advanced: true,
                unit: None,
                i18n: fr(
                    "Nombre de points affichés",
                    Some("Nombre maximum de Points Relais renvoyés par recherche (1 à 20, défaut : 10)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_WEIGHT_BANDS.to_owned(),
                label: "Weight bands per country".to_owned(),
                description: Some(
                    "Weight bands (country_code, method_code, up_to_grams, price). Prices follow the channel tax basis (TTC/HT)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::JsonTable,
                required: false,
                default_value: Some(default_bands),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Tranches de poids par pays",
                    Some(
                        "Tarifs par pays (FR, BE, LU), mode (relay / relay_xl) et poids maximum en grammes. Les prix suivent le réglage TTC/HT du canal.",
                    ),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_FORMAT.to_owned(),
                label: "Label format".to_owned(),
                description: Some(
                    "Paper format requested from Mondial Relay API2 for shipping labels (PdfUrl)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Select,
                required: true,
                default_value: Some(json!(defaults.label_format.as_str())),
                options: vec![
                    option("a4", "A4", "A4"),
                    option("a5", "A5", "A5"),
                    option("10x15", "10 × 15 cm", "10 × 15 cm"),
                ],
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Format de l’étiquette",
                    Some("Format papier demandé à Mondial Relay API2 pour les étiquettes (PDF)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_FIRST_NAME.to_owned(),
                label: "Sender first name".to_owned(),
                description: Some(
                    "First name of the merchant sender printed on shipping labels."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: defaults.label_sender.first_name.as_ref().map(|v| json!(v)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Prénom de l’expéditeur",
                    Some("Prénom de l’expéditeur imprimé sur les étiquettes de transport."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_LAST_NAME.to_owned(),
                label: "Sender last name".to_owned(),
                description: Some(
                    "Last name of the merchant sender printed on shipping labels."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: defaults.label_sender.last_name.as_ref().map(|v| json!(v)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Nom de l’expéditeur",
                    Some("Nom de l’expéditeur imprimé sur les étiquettes de transport."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_COMPANY.to_owned(),
                label: "Sender company".to_owned(),
                description: Some(
                    "Optional company name of the sender (sent as additional name information)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: defaults.label_sender.company.as_ref().map(|v| json!(v)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Société de l’expéditeur",
                    Some("Nom de société facultatif de l’expéditeur (information de nom complémentaire)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_STREET_LINE1.to_owned(),
                label: "Sender street".to_owned(),
                description: Some(
                    "Sender street and house number, at most 40 characters (e.g. 12 rue de la Paix)."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: defaults
                    .label_sender
                    .street_line1
                    .as_ref()
                    .map(|v| json!(v)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Adresse de l’expéditeur",
                    Some("Numéro et rue de l’expéditeur, 40 caractères maximum (ex. 12 rue de la Paix)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_STREET_LINE2.to_owned(),
                label: "Sender address complement".to_owned(),
                description: Some(
                    "Optional second address line (building, floor, locality), at most 30 characters."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: defaults
                    .label_sender
                    .street_line2
                    .as_ref()
                    .map(|v| json!(v)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Complément d’adresse de l’expéditeur",
                    Some("Deuxième ligne d’adresse facultative (bâtiment, étage, lieu-dit), 30 caractères maximum."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_POSTCODE.to_owned(),
                label: "Sender postcode".to_owned(),
                description: Some("Sender postcode printed on shipping labels.".to_owned()),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: defaults.label_sender.postcode.as_ref().map(|v| json!(v)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Code postal de l’expéditeur",
                    Some("Code postal de l’expéditeur imprimé sur les étiquettes."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_CITY.to_owned(),
                label: "Sender city".to_owned(),
                description: Some("Sender city printed on shipping labels.".to_owned()),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: defaults.label_sender.city.as_ref().map(|v| json!(v)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Ville de l’expéditeur",
                    Some("Ville de l’expéditeur imprimée sur les étiquettes."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_COUNTRY_CODE.to_owned(),
                label: "Sender country code".to_owned(),
                description: Some(
                    "Two-letter ISO 3166-1 country code of the sender (default FR).".to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: Some(json!(
                    defaults
                        .label_sender
                        .country_code
                        .as_deref()
                        .unwrap_or(DEFAULT_LABEL_SENDER_COUNTRY)
                )),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Pays de l’expéditeur",
                    Some("Code pays ISO 3166-1 à deux lettres de l’expéditeur (FR par défaut)."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_PHONE.to_owned(),
                label: "Sender phone".to_owned(),
                description: Some(
                    "Optional sender phone number used by the carrier for delivery notifications."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: defaults.label_sender.phone.as_ref().map(|v| json!(v)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Téléphone de l’expéditeur",
                    Some("Numéro de téléphone facultatif de l’expéditeur, utilisé par le transporteur pour les notifications."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_LABEL_SENDER_EMAIL.to_owned(),
                label: "Sender e-mail".to_owned(),
                description: Some(
                    "Optional sender e-mail address used by the carrier for notifications."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Text,
                required: false,
                default_value: defaults.label_sender.email.as_ref().map(|v| json!(v)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "E-mail de l’expéditeur",
                    Some("Adresse e-mail facultative de l’expéditeur, utilisée par le transporteur pour les notifications."),
                ),
            },
        ],
    }
}
