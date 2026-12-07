use std::fmt;
use std::str::FromStr;

use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;
use utoipa::ToSchema;

/// Narrow no-break space (`U+202F`) used in French (`fr-*`) thousands grouping and before currency symbols.
pub const NARROW_NO_BREAK_SPACE: char = '\u{202F}';

/// Default store locale used when no explicit store locale is available.
pub const DEFAULT_DISPLAY_LOCALE: &str = "fr-FR";

/// Single authorized commercial rounding helper across the entire Gelyan workspace.
///
/// Always uses [`RoundingStrategy::MidpointAwayFromZero`] to match PostgreSQL `round()`
/// and European commercial VAT rounding (EN 16931).
#[allow(clippy::disallowed_methods)]
#[must_use]
pub fn round_currency(amount: Decimal, minor_units: u32) -> Decimal {
    let rounded =
        amount.round_dp_with_strategy(minor_units, RoundingStrategy::MidpointAwayFromZero);
    // Avoid negative zero ("-0.00") while keeping exact scale.
    if rounded.is_zero() {
        Decimal::new(0, minor_units)
    } else {
        rounded
    }
}

/// Whether `amount` is already expressed in at most `minor_units` decimal places
/// (`12.34` and `12.3400` fit 2 minor units, `12.345` does not).
///
/// Used to reject operator input instead of silently rounding it (review Lot D, `m4`).
#[must_use]
pub fn fits_minor_units(amount: Decimal, minor_units: u32) -> bool {
    round_currency(amount, minor_units) == amount
}

/// Exact floor truncation to `minor_units` decimal places (`floor(amount * 10^d) / 10^d`).
///
/// Used exclusively by deterministic largest-remainder allocation (`docs/specs/vat-and-rounding.md §2.4`)
/// so other crates never call banned `rust_decimal` rounding methods directly.
#[allow(clippy::disallowed_methods)]
#[must_use]
pub fn floor_minor_units(amount: Decimal, minor_units: u32) -> Decimal {
    let floored = amount.round_dp_with_strategy(minor_units, RoundingStrategy::ToNegativeInfinity);
    if floored.is_zero() {
        Decimal::new(0, minor_units)
    } else {
        floored
    }
}

/// Format a percentage/tax rate (e.g. `20` → `"20.0000"` or `"20.00"`) with commercial rounding
/// and exact decimal places, without abusing [`Money`].
#[must_use]
pub fn format_rate(rate: Decimal, decimal_places: u32) -> String {
    let rounded = round_currency(rate, decimal_places);
    let mut s = rounded.to_string();
    if decimal_places == 0 {
        if let Some((whole, _)) = s.split_once('.') {
            return whole.to_owned();
        }
        return s;
    }
    let target = decimal_places as usize;
    if let Some(dot_idx) = s.find('.') {
        let frac_len = s.len() - dot_idx - 1;
        if frac_len < target {
            for _ in 0..(target - frac_len) {
                s.push('0');
            }
        } else if frac_len > target {
            s.truncate(dot_idx + 1 + target);
        }
    } else {
        s.push('.');
        for _ in 0..target {
            s.push('0');
        }
    }
    s
}

/// Format a percentage/tax rate for human display in `locale`, stripping insignificant trailing
/// fractional zeros (`20.0000` → `"20\u{202F}%"`, `5.5000` → `"5,5\u{202F}%"`, `2.1000` → `"2,1\u{202F}%"`).
#[must_use]
pub fn format_rate_display_for_locale(rate: Decimal, locale: &str) -> String {
    let rounded = round_currency(rate, 4).normalize();
    let canonical = if rounded.is_zero() {
        "0".to_owned()
    } else {
        rounded.to_string()
    };
    if primary_language_subtag(locale) == "fr" {
        let localized = canonical.replace('.', ",");
        format!("{localized}{NARROW_NO_BREAK_SPACE}%")
    } else {
        format!("{canonical}%")
    }
}

/// Format a tier price discount relative to `base_price` in `locale` (e.g. `"-5,6\u{202F}%"` or
/// `"-10\u{202F}%"` in `fr-FR`). Returns `None` when `base_price <= 0` or `tier_price >= base_price`.
#[must_use]
pub fn format_discount_percent_display_for_locale(
    base_price: Decimal,
    tier_price: Decimal,
    locale: &str,
) -> Option<String> {
    if base_price <= Decimal::ZERO || tier_price >= base_price {
        return None;
    }
    let exact_pct = ((base_price - tier_price) * Decimal::from(100)) / base_price;
    let rounded = round_currency(exact_pct, 1).normalize();
    if rounded <= Decimal::ZERO {
        return None;
    }
    let num = rounded.to_string();
    if primary_language_subtag(locale) == "fr" {
        let localized = num.replace('.', ",");
        Some(format!("-{localized}{NARROW_NO_BREAK_SPACE}%"))
    } else {
        Some(format!("-{num}%"))
    }
}

/// Error returned when parsing an ISO 4217 currency code.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CurrencyCodeError {
    #[error("currency code must be exactly 3 ASCII uppercase letters, got '{0}'")]
    InvalidFormat(String),
}

/// Validated ISO 4217 3-letter uppercase currency code (e.g. `EUR`, `USD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, ToSchema)]
#[schema(value_type = String, example = "EUR", min_length = 3, max_length = 3)]
pub struct CurrencyCode([u8; 3]);

impl CurrencyCode {
    pub const EUR: Self = Self(*b"EUR");
    pub const USD: Self = Self(*b"USD");
    pub const GBP: Self = Self(*b"GBP");
    pub const CHF: Self = Self(*b"CHF");

    /// Parse and validate an ISO 4217 3-letter ASCII uppercase code.
    pub fn parse(input: &str) -> Result<Self, CurrencyCodeError> {
        let bytes = input.as_bytes();
        if bytes.len() == 3 && bytes.iter().all(u8::is_ascii_uppercase) {
            Ok(Self([bytes[0], bytes[1], bytes[2]]))
        } else {
            Err(CurrencyCodeError::InvalidFormat(input.to_owned()))
        }
    }

    /// Return the 3-letter uppercase code as `&str`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        // SAFETY invariant: constructor only accepts ASCII uppercase bytes (valid UTF-8).
        std::str::from_utf8(&self.0).unwrap_or("EUR")
    }

    /// Default ISO 4217 minor units for common currencies (defaults to 2).
    #[must_use]
    pub fn default_minor_units(self) -> u32 {
        match self.as_str() {
            "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF"
            | "UGX" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
            "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
            _ => 2,
        }
    }

    /// Human-readable currency symbol for customer-facing locale display (falls back to ISO 4217 code).
    #[must_use]
    pub fn symbol(&self) -> &str {
        match self.as_str() {
            "EUR" => "€",
            "USD" => "$",
            "GBP" => "£",
            "JPY" | "CNY" => "¥",
            "CHF" => "CHF",
            "CAD" => "CA$",
            "AUD" => "A$",
            "PLN" => "zł",
            "SEK" | "NOK" | "DKK" => "kr",
            other => other,
        }
    }
}

impl fmt::Display for CurrencyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CurrencyCode {
    type Err = CurrencyCodeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for CurrencyCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for CurrencyCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Monetary amount paired with its ISO 4217 currency code.
///
/// `amount` is strictly serialized as a JSON **`string`** (never a JSON float).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Money {
    /// Exact base-10 monetary value serialized strictly as a JSON string.
    #[serde(with = "rust_decimal::serde::str")]
    #[schema(value_type = String, example = "19.99")]
    pub amount: Decimal,
    /// ISO 4217 3-letter currency code.
    pub currency: CurrencyCode,
}

impl Money {
    /// Construct a `Money` value from an exact [`Decimal`] and [`CurrencyCode`].
    #[must_use]
    pub const fn new(amount: Decimal, currency: CurrencyCode) -> Self {
        Self { amount, currency }
    }

    /// Construct a `Money` value rounded via [`round_currency`] to `minor_units`.
    #[must_use]
    pub fn rounded(amount: Decimal, currency: CurrencyCode, minor_units: u32) -> Self {
        Self {
            amount: round_currency(amount, minor_units),
            currency,
        }
    }

    /// Return a new `Money` rounded via [`round_currency`] to `minor_units`.
    #[must_use]
    pub fn round(self, minor_units: u32) -> Self {
        Self::rounded(self.amount, self.currency, minor_units)
    }

    /// Convert to integer minor units (e.g. cents for Meilisearch range filters/sorting)
    /// using commercial rounding first.
    pub fn to_minor_units(self, minor_units: u32) -> Option<i64> {
        let rounded = round_currency(self.amount, minor_units);
        let factor = 10_i64.checked_pow(minor_units)?;
        let scaled = rounded.checked_mul(Decimal::from(factor))?;
        i64::try_from(scaled).ok()
    }

    /// Single authorized display formatter for monetary amounts using `minor_units`.
    ///
    /// Always rounds via [`round_currency`] before formatting, avoiding the truncation trap
    /// of `format!("{:.2}", dec)` (`0.999 -> "0.99"`).
    #[must_use]
    pub fn display_with_minor_units(&self, minor_units: u32) -> String {
        let rounded = round_currency(self.amount, minor_units);
        let mut s = rounded.to_string();
        if minor_units == 0 {
            if let Some((whole, _)) = s.split_once('.') {
                return whole.to_owned();
            }
            return s;
        }
        let target = minor_units as usize;
        if let Some(dot_idx) = s.find('.') {
            let frac_len = s.len() - dot_idx - 1;
            if frac_len < target {
                for _ in 0..(target - frac_len) {
                    s.push('0');
                }
            } else if frac_len > target {
                s.truncate(dot_idx + 1 + target);
            }
        } else {
            s.push('.');
            for _ in 0..target {
                s.push('0');
            }
        }
        s
    }

    /// Single authorized display formatter using the currency's ISO 4217 minor units.
    #[must_use]
    pub fn display(&self) -> String {
        self.display_with_minor_units(self.currency.default_minor_units())
    }

    /// Server-side locale-aware customer display built strictly on top of [`Self::display_with_minor_units`]
    /// (single source of truth; `docs/specs/vat-and-rounding.md §1.3`).
    ///
    /// - `fr` / `fr-*` (e.g. `fr-FR`): decimal comma, narrow no-break space (`U+202F`) as thousands
    ///   separator and before the currency symbol (`79,90\u{202F}€`, `1\u{202F}299,00\u{202F}€`).
    /// - `en` / `en-*` (e.g. `en-GB`, `en-US`) and fallback locales: decimal point, comma thousands
    ///   separator, prefixed currency symbol (`€79.90`, `€1,299.00`, `CHF 79.90`).
    #[must_use]
    pub fn display_for_locale_with_minor_units(&self, locale: &str, minor_units: u32) -> String {
        let canonical = self.display_with_minor_units(minor_units);
        let (is_neg, unsigned) = match canonical.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, canonical.as_str()),
        };
        let (int_part, frac_part) = match unsigned.split_once('.') {
            Some((i, f)) => (i, Some(f)),
            None => (unsigned, None),
        };
        let symbol = self.currency.symbol();
        let primary_lang = primary_language_subtag(locale);

        if primary_lang == "fr" {
            let grouped = group_thousands(int_part, "\u{202F}");
            let mut out = String::with_capacity(grouped.len() + 12);
            if is_neg {
                out.push('-');
            }
            out.push_str(&grouped);
            if let Some(frac) = frac_part {
                out.push(',');
                out.push_str(frac);
            }
            out.push(NARROW_NO_BREAK_SPACE);
            out.push_str(symbol);
            out
        } else {
            let grouped = group_thousands(int_part, ",");
            let mut out = String::with_capacity(grouped.len() + 12);
            if is_neg {
                out.push('-');
            }
            out.push_str(symbol);
            if symbol.chars().all(char::is_alphabetic) {
                out.push(' ');
            }
            out.push_str(&grouped);
            if let Some(frac) = frac_part {
                out.push('.');
                out.push_str(frac);
            }
            out
        }
    }

    /// Server-side locale-aware customer display using the currency's ISO 4217 minor units.
    #[must_use]
    pub fn display_for_locale(&self, locale: &str) -> String {
        self.display_for_locale_with_minor_units(locale, self.currency.default_minor_units())
    }

    /// Format a standardized unit price for `locale` (e.g. `29,80\u{202F}€ / l` in `fr-FR`,
    /// `€29.80 / l` in `en-GB`).
    #[must_use]
    pub fn display_unit_price_for_locale(
        &self,
        locale: &str,
        minor_units: u32,
        unit_label: &str,
    ) -> String {
        format!(
            "{} / {unit_label}",
            self.display_for_locale_with_minor_units(locale, minor_units)
        )
    }
}

fn primary_language_subtag(locale: &str) -> String {
    locale
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn group_thousands(int_digits: &str, sep: &str) -> String {
    let len = int_digits.len();
    if len <= 3 {
        return int_digits.to_owned();
    }
    let first_group = match len % 3 {
        0 => 3,
        rem => rem,
    };
    let mut out = String::with_capacity(len + ((len - 1) / 3) * sep.len());
    out.push_str(&int_digits[..first_group]);
    let mut idx = first_group;
    while idx < len {
        out.push_str(sep);
        out.push_str(&int_digits[idx..idx + 3]);
        idx += 3;
    }
    out
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use proptest::prelude::*;
    use rust_decimal::Decimal;

    use super::*;

    #[test]
    fn fits_minor_units_rejects_extra_precision_but_accepts_trailing_zeros() {
        let d = |s: &str| Decimal::from_str(s).unwrap();
        assert!(fits_minor_units(d("12.34"), 2));
        assert!(fits_minor_units(d("12.3400"), 2));
        assert!(fits_minor_units(d("12"), 2));
        assert!(fits_minor_units(d("1200"), 0));
        assert!(!fits_minor_units(d("12.345"), 2));
        assert!(!fits_minor_units(d("12.001"), 2));
        assert!(!fits_minor_units(d("12.5"), 0));
    }

    #[test]
    fn round_currency_uses_midpoint_away_from_zero() {
        // Banker's rounding would yield 0.00 and 0.02; commercial rounding must yield 0.01 and 0.03.
        assert_eq!(
            round_currency(Decimal::from_str("0.005").unwrap(), 2),
            Decimal::from_str("0.01").unwrap()
        );
        assert_eq!(
            round_currency(Decimal::from_str("0.015").unwrap(), 2),
            Decimal::from_str("0.02").unwrap()
        );
        assert_eq!(
            round_currency(Decimal::from_str("0.025").unwrap(), 2),
            Decimal::from_str("0.03").unwrap()
        );
        assert_eq!(
            round_currency(Decimal::from_str("-0.005").unwrap(), 2),
            Decimal::from_str("-0.01").unwrap()
        );
        assert_eq!(
            round_currency(Decimal::from_str("-0.025").unwrap(), 2),
            Decimal::from_str("-0.03").unwrap()
        );
        assert_eq!(
            round_currency(Decimal::from_str("-0.001").unwrap(), 2).to_string(),
            "0.00"
        );
    }

    #[test]
    fn money_display_never_truncates_and_pads_trailing_zeros() {
        // Classic rust_decimal format!("{:.2}", 0.999) trap yields "0.99"; Money::display() must yield "1.00".
        let m = Money::new(Decimal::from_str("0.999").unwrap(), CurrencyCode::EUR);
        assert_eq!(m.display(), "1.00");

        let exact_int = Money::new(Decimal::from(42), CurrencyCode::EUR);
        assert_eq!(exact_int.display(), "42.00");

        let one_dp = Money::new(Decimal::from_str("19.5").unwrap(), CurrencyCode::EUR);
        assert_eq!(one_dp.display(), "19.50");

        let neg_tiny = Money::new(Decimal::from_str("-0.0004").unwrap(), CurrencyCode::EUR);
        assert_eq!(neg_tiny.display(), "0.00");

        let jpy = Money::new(
            Decimal::from_str("1234.5").unwrap(),
            CurrencyCode::parse("JPY").unwrap(),
        );
        assert_eq!(jpy.display(), "1235");

        let kwd = Money::new(
            Decimal::from_str("12.3455").unwrap(),
            CurrencyCode::parse("KWD").unwrap(),
        );
        assert_eq!(kwd.display(), "12.346");
    }

    #[test]
    fn money_serializes_amount_strictly_as_json_string() {
        let m = Money::rounded(Decimal::from_str("19.995").unwrap(), CurrencyCode::EUR, 2);
        let value = serde_json::to_value(m).unwrap();
        assert_eq!(value["amount"], serde_json::json!("20.00"));
        assert_eq!(value["currency"], serde_json::json!("EUR"));
        assert!(value["amount"].is_string());

        let roundtrip: Money = serde_json::from_value(value).unwrap();
        assert_eq!(roundtrip, m);
    }

    #[test]
    fn money_to_minor_units_rounds_first() {
        let m = Money::new(Decimal::from_str("19.995").unwrap(), CurrencyCode::EUR);
        assert_eq!(m.to_minor_units(2), Some(2000));
    }

    #[test]
    fn currency_code_validation_rejects_invalid_inputs() {
        assert!(CurrencyCode::parse("EUR").is_ok());
        assert!(CurrencyCode::parse("eur").is_err());
        assert!(CurrencyCode::parse("EU").is_err());
        assert!(CurrencyCode::parse("EURO").is_err());
        assert!(CurrencyCode::parse("EU1").is_err());
    }

    #[test]
    fn locale_aware_money_display_formats_fr_en_and_unit_prices() {
        let nbsp = NARROW_NO_BREAK_SPACE;
        let price = Money::new(Decimal::from_str("79.90").unwrap(), CurrencyCode::EUR);
        assert_eq!(price.display_for_locale("fr-FR"), format!("79,90{nbsp}€"));
        assert_eq!(price.display_for_locale("fr"), format!("79,90{nbsp}€"));
        assert_eq!(price.display_for_locale("en-US"), "€79.90");
        assert_eq!(price.display_for_locale("en-GB"), "€79.90");

        let big = Money::new(Decimal::from_str("1299.00").unwrap(), CurrencyCode::EUR);
        assert_eq!(
            big.display_for_locale("fr-FR"),
            format!("1{nbsp}299,00{nbsp}€")
        );
        assert_eq!(big.display_for_locale("en-GB"), "€1,299.00");

        let huge = Money::new(Decimal::from_str("1234567.895").unwrap(), CurrencyCode::EUR);
        assert_eq!(
            huge.display_for_locale("fr-FR"),
            format!("1{nbsp}234{nbsp}567,90{nbsp}€")
        );
        assert_eq!(huge.display_for_locale("en-US"), "€1,234,567.90");

        // Round-before-format never truncates 0.999 -> 0,99.
        let trap = Money::new(Decimal::from_str("0.999").unwrap(), CurrencyCode::EUR);
        assert_eq!(trap.display_for_locale("fr-FR"), format!("1,00{nbsp}€"));
        assert_eq!(trap.display_for_locale("en-US"), "€1.00");

        // Negative zero normalizes to positive zero.
        let neg_zero = Money::new(Decimal::from_str("-0.001").unwrap(), CurrencyCode::EUR);
        assert_eq!(neg_zero.display_for_locale("fr-FR"), format!("0,00{nbsp}€"));
        assert_eq!(neg_zero.display_for_locale("en-US"), "€0.00");

        // Unit prices.
        let unit = Money::new(Decimal::from_str("29.80").unwrap(), CurrencyCode::EUR);
        assert_eq!(
            unit.display_unit_price_for_locale("fr-FR", 2, "l"),
            format!("29,80{nbsp}€ / l")
        );
        assert_eq!(
            unit.display_unit_price_for_locale("en-GB", 2, "l"),
            "€29.80 / l"
        );

        // Multi-letter code symbol (CHF) gets a separating space in en-*.
        let chf = Money::new(Decimal::from_str("79.90").unwrap(), CurrencyCode::CHF);
        assert_eq!(chf.display_for_locale("fr-CH"), format!("79,90{nbsp}CHF"));
        assert_eq!(chf.display_for_locale("en-US"), "CHF 79.90");

        // Zero-minor-unit currency (JPY).
        let jpy = Money::new(
            Decimal::from_str("1234.5").unwrap(),
            CurrencyCode::parse("JPY").unwrap(),
        );
        assert_eq!(
            jpy.display_for_locale("fr-FR"),
            format!("1{nbsp}235{nbsp}¥")
        );
        assert_eq!(jpy.display_for_locale("en-US"), "¥1,235");
    }

    #[test]
    fn rate_and_tier_discount_display_format_cleanly() {
        let nbsp = NARROW_NO_BREAK_SPACE;
        assert_eq!(
            format_rate_display_for_locale(Decimal::from_str("20.0000").unwrap(), "fr-FR"),
            format!("20{nbsp}%")
        );
        assert_eq!(
            format_rate_display_for_locale(Decimal::from_str("5.5000").unwrap(), "fr-FR"),
            format!("5,5{nbsp}%")
        );
        assert_eq!(
            format_rate_display_for_locale(Decimal::from_str("2.1000").unwrap(), "fr-FR"),
            format!("2,1{nbsp}%")
        );
        assert_eq!(
            format_rate_display_for_locale(Decimal::from_str("0.0000").unwrap(), "fr-FR"),
            format!("0{nbsp}%")
        );
        assert_eq!(
            format_rate_display_for_locale(Decimal::from_str("5.5000").unwrap(), "en-GB"),
            "5.5%"
        );

        assert_eq!(
            format_discount_percent_display_for_locale(
                Decimal::from_str("89.90").unwrap(),
                Decimal::from_str("84.90").unwrap(),
                "fr-FR"
            ),
            Some(format!("-5,6{nbsp}%"))
        );
        assert_eq!(
            format_discount_percent_display_for_locale(
                Decimal::from_str("100.00").unwrap(),
                Decimal::from_str("90.00").unwrap(),
                "fr-FR"
            ),
            Some(format!("-10{nbsp}%"))
        );
        assert_eq!(
            format_discount_percent_display_for_locale(
                Decimal::from_str("89.90").unwrap(),
                Decimal::from_str("89.90").unwrap(),
                "fr-FR"
            ),
            None
        );
    }

    proptest! {
        #[test]
        fn prop_round_currency_is_idempotent(mantissa in -10_000_000_i64..=10_000_000_i64, scale in 0_u32..=6_u32, dp in 0_u32..=4_u32) {
            let d = Decimal::new(mantissa, scale);
            let r1 = round_currency(d, dp);
            let r2 = round_currency(r1, dp);
            prop_assert_eq!(r1, r2);
            prop_assert_eq!(round_currency(-d, dp), -r1);
        }

        #[test]
        fn prop_money_display_always_has_exact_decimal_places(mantissa in -10_000_000_i64..=10_000_000_i64, scale in 0_u32..=6_u32, dp in 0_u32..=4_u32) {
            let m = Money::new(Decimal::new(mantissa, scale), CurrencyCode::EUR);
            let formatted = m.display_with_minor_units(dp);
            prop_assert!(!formatted.starts_with("-0.") || formatted.chars().any(|c| ('1'..='9').contains(&c)));
            prop_assert_ne!(formatted.as_str(), "-0");
            if dp == 0 {
                prop_assert!(!formatted.contains('.'));
            } else {
                let parts: Vec<&str> = formatted.split('.').collect();
                prop_assert_eq!(parts.len(), 2);
                prop_assert_eq!(parts[1].len(), dp as usize);
            }
            let parsed = Decimal::from_str(&formatted).unwrap();
            prop_assert_eq!(parsed, round_currency(m.amount, dp));
        }

        #[test]
        fn prop_money_display_fr_fr_uses_u202f_and_roundtrips_exactly(mantissa in -100_000_000_i64..=100_000_000_i64, scale in 0_u32..=6_u32, dp in 0_u32..=4_u32) {
            let m = Money::new(Decimal::new(mantissa, scale), CurrencyCode::EUR);
            let fr = m.display_for_locale_with_minor_units("fr-FR", dp);
            let expected_rounded = round_currency(m.amount, dp);

            // Suffix MUST be U+202F followed by € (never regular ASCII space).
            let suffix = format!("{NARROW_NO_BREAK_SPACE}€");
            prop_assert!(fr.ends_with(&suffix));
            prop_assert!(!fr.contains(' '));
            prop_assert!(!fr.contains('.'));

            // Strip trailing `\u{202F}€`, check grouping & decimal precision, then parse back.
            let num_part = fr.strip_suffix(&suffix).unwrap();
            let (is_neg, unsigned) = match num_part.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, num_part),
            };
            prop_assert!(!(is_neg && expected_rounded.is_zero()));
            let (int_part, frac_opt) = match unsigned.split_once(',') {
                Some((i, f)) => (i, Some(f)),
                None => (unsigned, None),
            };
            if dp == 0 {
                prop_assert!(frac_opt.is_none());
            } else {
                prop_assert_eq!(frac_opt.unwrap().len(), dp as usize);
            }
            let groups: Vec<&str> = int_part.split(NARROW_NO_BREAK_SPACE).collect();
            prop_assert!((1..=3).contains(&groups[0].len()));
            for g in &groups[1..] {
                prop_assert_eq!(g.len(), 3);
            }

            let canonical = num_part.replace(NARROW_NO_BREAK_SPACE, "").replace(',', ".");
            let parsed = Decimal::from_str(&canonical).unwrap();
            prop_assert_eq!(parsed, expected_rounded);

            // en-GB prefix format also round-trips cleanly.
            let en = m.display_for_locale_with_minor_units("en-GB", dp);
            let en_canonical = en.replace(['€', ','], "");
            let parsed_en = Decimal::from_str(&en_canonical).unwrap();
            prop_assert_eq!(parsed_en, expected_rounded);
        }
    }
}
