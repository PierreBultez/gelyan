//! Exact weight conversion to whole grams (P1.4d product import, `product-csv-import.md` §3.3).
//!
//! Like [`crate::round_currency`], this is the single place where a weight is rounded, with
//! [`RoundingStrategy::MidpointAwayFromZero`] (`0.5 g` → `1 g`), from an exact [`Decimal`]
//! (never a float).

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};

/// Unit of the weights found in an imported file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeightUnit {
    Kilogram,
    Pound,
}

/// Grams in one avoirdupois pound (exact definition, 1959 international agreement).
const GRAMS_PER_POUND: Decimal = Decimal::from_parts(45_359_237, 0, 0, false, 5);
/// Grams in one kilogram.
const GRAMS_PER_KILOGRAM: Decimal = Decimal::from_parts(1_000, 0, 0, false, 0);

/// Convert `value` expressed in `unit` to whole grams, rounded half away from zero.
///
/// Returns `None` when the value is negative or the result does not fit an `i32`
/// (the `products.weight_grams` column).
#[allow(clippy::disallowed_methods)]
#[must_use]
pub fn weight_to_grams(value: Decimal, unit: WeightUnit) -> Option<i32> {
    if value.is_sign_negative() && !value.is_zero() {
        return None;
    }
    let factor = match unit {
        WeightUnit::Kilogram => GRAMS_PER_KILOGRAM,
        WeightUnit::Pound => GRAMS_PER_POUND,
    };
    let grams = value
        .checked_mul(factor)?
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero);
    grams.to_i32()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn dec(raw: &str) -> Decimal {
        Decimal::from_str(raw).unwrap()
    }

    #[test]
    fn kilograms_round_half_away_from_zero() {
        assert_eq!(
            weight_to_grams(dec("1.0000"), WeightUnit::Kilogram),
            Some(1_000)
        );
        assert_eq!(
            weight_to_grams(dec("0.2505"), WeightUnit::Kilogram),
            Some(251)
        );
        assert_eq!(
            weight_to_grams(dec("0.2504"), WeightUnit::Kilogram),
            Some(250)
        );
        assert_eq!(
            weight_to_grams(dec("0.0005"), WeightUnit::Kilogram),
            Some(1)
        );
        assert_eq!(
            weight_to_grams(dec("0.0004"), WeightUnit::Kilogram),
            Some(0)
        );
        assert_eq!(weight_to_grams(dec("0"), WeightUnit::Kilogram), Some(0));
    }

    #[test]
    fn pounds_use_the_exact_factor() {
        assert_eq!(weight_to_grams(dec("1"), WeightUnit::Pound), Some(454));
        assert_eq!(weight_to_grams(dec("2.5"), WeightUnit::Pound), Some(1_134));
        assert_eq!(weight_to_grams(dec("0.001"), WeightUnit::Pound), Some(0));
    }

    #[test]
    fn negative_or_huge_values_are_refused() {
        assert_eq!(weight_to_grams(dec("-1"), WeightUnit::Kilogram), None);
        assert_eq!(weight_to_grams(dec("3000000"), WeightUnit::Kilogram), None);
        assert_eq!(weight_to_grams(dec("-0"), WeightUnit::Kilogram), Some(0));
    }

    proptest::proptest! {
        #[test]
        fn grams_never_drift_more_than_half_a_gram(milli in 0_i64..2_000_000_000) {
            // `milli` thousandths of a gram expressed in kilograms (6 decimals).
            let kg = Decimal::new(milli, 6);
            let grams = weight_to_grams(kg, WeightUnit::Kilogram).unwrap();
            let exact = Decimal::new(milli, 3);
            let diff = (Decimal::from(grams) - exact).abs();
            proptest::prop_assert!(diff <= Decimal::new(5, 1));
        }
    }
}
