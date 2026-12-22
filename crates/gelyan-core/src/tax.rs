//! EN 16931 Rate-Level VAT Engine, Territoriality Resolution & Largest-Remainder Allocation.
//!
//! Normative reference: `docs/specs/vat-and-rounding.md`.
//! All monetary rounding uses [`gelyan_types::round_currency`] (`MidpointAwayFromZero`),
//! floor truncation for remainder allocation uses [`gelyan_types::floor_minor_units`],
//! and display serialization uses [`gelyan_types::Money::display_with_minor_units`].

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};

use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, ConfigSelectOptionWithMetadata, CurrencyCode,
    DEFAULT_DISPLAY_LOCALE, GelyanError, Money, ScopeLevel, VatCategoryCode,
    calendar_year_bounds_utc, calendar_year_in_timezone, floor_minor_units, format_rate,
    format_rate_display_for_locale, parse_local_date_midnight_utc, round_currency,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

/// Core configuration module identifier (`docs/specs/vat-and-rounding.md §5.2–5.3`).
pub const CORE_MODULE_ID: &str = "core";
/// Declarative config path for voluntary EU OSS opt-in (`Boolean`, default `false`).
pub const CONFIG_TAX_OSS_OPTED_IN: &str = "tax.oss_opted_in";
/// Declarative config path for EU cross-border pricing policy (`fixed_gross` | `fixed_net`).
pub const CONFIG_TAX_EU_CROSS_BORDER_POLICY: &str = "tax.eu_cross_border_pricing_policy";

/// Annual intra-EU B2C distance-sales threshold under EU VAT Directive Art. 59c (`10,000.00 EUR`).
pub const EU_OSS_THRESHOLD_EUR: Decimal = Decimal::from_parts(1_000_000, 0, 0, false, 2);
/// Admin early-warning alert threshold (`80%` = `8,000.00 EUR`).
pub const EU_OSS_WARNING_THRESHOLD_EUR: Decimal = Decimal::from_parts(800_000, 0, 0, false, 2);

/// French statutory Art. 293 B CGI VATEX code (`docs/specs/vat-and-rounding.md §2.3.1`).
pub const VATEX_FR_FRANCHISE: &str = "VATEX-FR-FRANCHISE";
/// Export outside EU VAT territory VATEX code.
pub const VATEX_EU_EXPORT: &str = "VATEX-EU-G";
/// Intra-EU B2B reverse charge VATEX code.
pub const VATEX_EU_INTRA_B2B: &str = "VATEX-EU-IC";

pub const DEFAULT_EXPORT_MENTION: &str = "Exonération de TVA, art. 262 I / 294 du CGI";
pub const DEFAULT_INTRA_EU_B2B_MENTION: &str =
    "Autoliquidation / Exonération de TVA, art. 262 ter I du CGI";

/// Effective EU VAT Directive 2006/112/EC territory classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VatTerritory {
    /// Territory assimilated to a domestic EU Member State (e.g. Monaco `MC` → `FR`).
    EuVatDomesticEquivalent { effective_country: String },
    /// Standard EU VAT territory (including `XI` / `GB BT*` for physical goods).
    EuVatTerritory { effective_country: String },
    /// Outside EU VAT territory (French DOM, COM, Åland, excluded postal zones, non-EU).
    OutsideEuVat,
}

impl VatTerritory {
    #[must_use]
    pub fn is_inside_eu_vat(&self) -> bool {
        !matches!(self, Self::OutsideEuVat)
    }

    #[must_use]
    pub fn effective_country(&self) -> Option<&str> {
        match self {
            Self::EuVatDomesticEquivalent { effective_country }
            | Self::EuVatTerritory { effective_country } => Some(effective_country.as_str()),
            Self::OutsideEuVat => None,
        }
    }
}

/// Pure deterministic territoriality resolution (`docs/specs/vat-and-rounding.md §5.1`).
///
/// Always inspects `country_is_eu_vat_territory` (NEVER political `eu_member`), after applying
/// special jurisdiction (Monaco `MC`, Northern Ireland `XI` / `GB BT*`) and postal-code exclusions.
#[must_use]
pub fn resolve_vat_territory(
    country_code: &str,
    postcode: &str,
    is_physical_goods: bool,
    country_is_eu_vat_territory: bool,
) -> VatTerritory {
    let country = country_code.trim().to_ascii_uppercase();
    let normalized_postcode: String = postcode
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();

    // 1. Monaco is assimilated to Metropolitan France (Art. 7(2) EU VAT Directive).
    if country == "MC" {
        return VatTerritory::EuVatDomesticEquivalent {
            effective_country: "FR".to_owned(),
        };
    }

    // 2. Northern Ireland (Windsor Framework / NI Protocol) for physical goods.
    if is_physical_goods
        && (country == "XI" || (country == "GB" && normalized_postcode.starts_with("BT")))
    {
        return VatTerritory::EuVatTerritory {
            effective_country: "XI".to_owned(),
        };
    }

    // 3. Postal-code-identified VAT-excluded zones inside EU Member States.
    if is_excluded_postal_zone(&country, &normalized_postcode) {
        return VatTerritory::OutsideEuVat;
    }

    // 4. Fallback to `countries.is_eu_vat_territory`.
    if country_is_eu_vat_territory {
        VatTerritory::EuVatTerritory {
            effective_country: country,
        }
    } else {
        VatTerritory::OutsideEuVat
    }
}

/// Postal-code-identified territories that sit outside the EU VAT territory although the shopper
/// selected the Member State itself (`docs/specs/vat-and-rounding.md §5.1`, step 4).
///
/// `normalized_postcode` is uppercase without spaces or hyphens. Review Lot C:
/// - `M4`: `FR` + `97xxx` / `98xxx` (DOM `971`–`974`/`976`, COM `975`/`977`/`978`, TAAF `984`,
///   `986`–`988`) is exported like `GP`/`MQ`/`GF`/`RE`/`YT`; Monaco's `980xx` stays domestic French VAT.
/// - `m13`: Campione d'Italia is `22061` (not `22060`, a different municipality of Como), and
///   Åland typed as `FI` + `22xxx` (or `AX-22xxx`) is outside the EU VAT territory like `AX`.
#[must_use]
pub fn is_excluded_postal_zone(country: &str, normalized_postcode: &str) -> bool {
    let pc = normalized_postcode;
    match country {
        "FR" => (pc.starts_with("97") || pc.starts_with("98")) && !pc.starts_with("980"),
        "ES" => ["35", "38", "51", "52"].iter().any(|p| pc.starts_with(p)),
        "IT" => pc == "23041" || pc == "22061",
        "DE" => pc == "27498" || pc == "78266",
        "GR" => pc == "63086",
        "FI" => pc.starts_with("22") || pc.starts_with("AX"),
        _ => false,
    }
}

/// Per-channel EU cross-border pricing policy (`docs/specs/vat-and-rounding.md §5.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EuCrossBorderPricingPolicy {
    /// Default B2C retail policy: EU shoppers pay the identical advertised TTC price;
    /// exports (`G`) and intra-EU B2B (`K`) still strip origin VAT.
    #[default]
    FixedGross,
    /// Strip origin VAT first, then apply destination VAT rate.
    FixedNet,
}

/// Seller tax profile extracted from `legal_entities` and `channels`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SellerTaxProfile {
    pub origin_country: String,
    pub origin_is_eu_vat_territory: bool,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
    pub cross_border_policy: EuCrossBorderPricingPolicy,
}

/// Resolved VAT rate and EN 16931 metadata for a single taxable line or shipping entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedTaxRate {
    pub vat_category_code: VatCategoryCode,
    /// Rate in percentage points (e.g. `20.0000`, `5.5000`, `0.0000`).
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    pub name: String,
    pub exemption_reason_code: Option<String>,
    pub exemption_mention: Option<String>,
}

/// Candidate database `tax_rules` entry passed into [`resolve_tax_rate_with_short_circuits`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaxRuleCandidate {
    pub rate: Decimal,
    pub name: String,
    pub vat_category_code: VatCategoryCode,
    pub exemption_reason_code: Option<String>,
    pub exemption_mention: Option<String>,
}

/// Resolve the applicable VAT rate using the short-circuit hierarchy (`§2.3`).
pub fn resolve_tax_rate_with_short_circuits(
    seller: &SellerTaxProfile,
    dest_territory: &VatTerritory,
    buyer_vat_validated: bool,
    rule_rate: Option<TaxRuleCandidate>,
) -> Result<ResolvedTaxRate, GelyanError> {
    // 1. Art. 293 B CGI short-circuit (seller micro-enterprise franchise).
    if seller.is_vat_exempt {
        let mention = seller
            .vat_exemption_mention
            .clone()
            .filter(|m| !m.trim().is_empty())
            .ok_or_else(|| GelyanError::Internal {
                message: "vat-exempt legal entity is missing vat_exemption_mention".to_owned(),
            })?;
        return Ok(ResolvedTaxRate {
            vat_category_code: VatCategoryCode::E,
            rate: Decimal::ZERO,
            name: "TVA non applicable (art. 293 B CGI)".to_owned(),
            exemption_reason_code: Some(VATEX_FR_FRANCHISE.to_owned()),
            exemption_mention: Some(mention),
        });
    }

    // 2. Export / outside EU VAT territory short-circuit (DOM, COM, non-EU, excluded postcodes).
    if seller.origin_is_eu_vat_territory && !dest_territory.is_inside_eu_vat() {
        return Ok(ResolvedTaxRate {
            vat_category_code: VatCategoryCode::G,
            rate: Decimal::ZERO,
            name: "Export / Hors territoire TVA UE 0%".to_owned(),
            exemption_reason_code: Some(VATEX_EU_EXPORT.to_owned()),
            exemption_mention: Some(DEFAULT_EXPORT_MENTION.to_owned()),
        });
    }

    // 3. Intra-EU B2B reverse charge short-circuit.
    if seller.origin_is_eu_vat_territory
        && dest_territory.is_inside_eu_vat()
        && buyer_vat_validated
        && dest_territory
            .effective_country()
            .is_some_and(|dest| !dest.eq_ignore_ascii_case(&seller.origin_country))
    {
        return Ok(ResolvedTaxRate {
            vat_category_code: VatCategoryCode::K,
            rate: Decimal::ZERO,
            name: "Livraison intracommunautaire B2B 0%".to_owned(),
            exemption_reason_code: Some(VATEX_EU_INTRA_B2B.to_owned()),
            exemption_mention: Some(DEFAULT_INTRA_EU_B2B_MENTION.to_owned()),
        });
    }

    // 4. Lookup rule must be present (fail closed; never silently default to 0%).
    let TaxRuleCandidate {
        rate,
        name,
        vat_category_code: category,
        exemption_reason_code: reason_code,
        exemption_mention: mention,
    } = rule_rate.ok_or_else(|| GelyanError::Internal {
        message: "missing applicable tax_rules entry for active destination".to_owned(),
    })?;

    if rate > Decimal::ZERO {
        if matches!(category, VatCategoryCode::E | VatCategoryCode::Z) {
            return Err(GelyanError::Internal {
                message: format!(
                    "invalid tax configuration: positive rate {rate}% paired with category {category}"
                ),
            });
        }
        Ok(ResolvedTaxRate {
            vat_category_code: VatCategoryCode::S,
            rate,
            name,
            exemption_reason_code: None,
            exemption_mention: None,
        })
    } else {
        match category {
            VatCategoryCode::E => {
                let text = mention.filter(|m| !m.trim().is_empty()).ok_or_else(|| {
                    GelyanError::Internal {
                        message: "exempt tax class requires a non-empty exemption_mention"
                            .to_owned(),
                    }
                })?;
                Ok(ResolvedTaxRate {
                    vat_category_code: VatCategoryCode::E,
                    rate: Decimal::ZERO,
                    name,
                    exemption_reason_code: reason_code,
                    exemption_mention: Some(text),
                })
            }
            VatCategoryCode::Z => Ok(ResolvedTaxRate {
                vat_category_code: VatCategoryCode::Z,
                rate: Decimal::ZERO,
                name,
                exemption_reason_code: None,
                exemption_mention: None,
            }),
            other => Err(GelyanError::Internal {
                message: format!(
                    "invalid tax configuration: 0% tax rule paired with category {other}"
                ),
            }),
        }
    }
}

/// Entry passed into [`allocate_largest_remainder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocationEntry {
    /// `0` for product lines, `1` for shipping (`docs/specs/vat-and-rounding.md §2.4`).
    pub entry_kind_rank: u8,
    pub line_index: usize,
    pub item_id: Uuid,
    pub exact_share: Decimal,
}

/// Deterministic Largest-Remainder Allocation (`docs/specs/vat-and-rounding.md §2.4`).
///
/// Guarantees:
/// - `sum(output) == target` (exact, zero residual)
/// - `|output[i] - exact_share[i]| < 10^{-minor_units}`
/// - Zero-share entries always receive exact `0`
/// - Tie-breaking: `fractional_remainder DESC`, `entry_kind_rank ASC`, `line_index ASC`, `item_id ASC`.
pub fn allocate_largest_remainder(
    target: Decimal,
    entries: &[AllocationEntry],
    minor_units: u32,
) -> Result<Vec<Decimal>, GelyanError> {
    let target = round_currency(target, minor_units);
    let zero = Decimal::new(0, minor_units);
    let mut results = vec![zero; entries.len()];

    if entries.is_empty() || target.is_zero() {
        return Ok(results);
    }

    let factor =
        Decimal::from(
            10_i64
                .checked_pow(minor_units)
                .ok_or_else(|| GelyanError::Internal {
                    message: format!("unsupported currency minor_units {minor_units}"),
                })?,
        );
    let quantum = Decimal::new(1, minor_units);

    let mut positive: Vec<(usize, Decimal, Decimal)> = Vec::with_capacity(entries.len());
    let mut sum_floors = Decimal::ZERO;

    for (idx, entry) in entries.iter().enumerate() {
        if entry.exact_share <= Decimal::ZERO {
            results[idx] = zero;
            continue;
        }
        let floored = floor_minor_units(entry.exact_share, minor_units);
        let rem = entry.exact_share - floored;
        sum_floors += floored;
        positive.push((idx, floored, rem));
    }

    if positive.is_empty() {
        return Ok(results);
    }

    let delta_units_dec = round_currency((target - sum_floors) * factor, 0);
    let delta_units = i64::try_from(delta_units_dec).map_err(|_| GelyanError::Internal {
        message: "largest-remainder unit delta overflow".to_owned(),
    })?;

    if delta_units < 0 {
        // Defensive handling when upstream rounding pushed sum_floors slightly above target:
        // decrement smallest-remainder entries in deterministic reverse order.
        positive.sort_by(|(idx_a, _, rem_a), (idx_b, _, rem_b)| {
            let a = &entries[*idx_a];
            let b = &entries[*idx_b];
            rem_a
                .cmp(rem_b)
                .then_with(|| b.entry_kind_rank.cmp(&a.entry_kind_rank))
                .then_with(|| b.line_index.cmp(&a.line_index))
                .then_with(|| b.item_id.cmp(&a.item_id))
        });
        let steps = (-delta_units) as usize;
        for (pos, (idx, floored, _)) in positive.into_iter().enumerate() {
            results[idx] = if pos < steps && floored >= quantum {
                floored - quantum
            } else {
                floored
            };
        }
        return Ok(results);
    }

    // Standard case: 0 <= R <= k (proved mathematically in §2.4).
    positive.sort_by(|(idx_a, _, rem_a), (idx_b, _, rem_b)| {
        let a = &entries[*idx_a];
        let b = &entries[*idx_b];
        rem_b
            .cmp(rem_a)
            .then_with(|| a.entry_kind_rank.cmp(&b.entry_kind_rank))
            .then_with(|| a.line_index.cmp(&b.line_index))
            .then_with(|| a.item_id.cmp(&b.item_id))
    });

    let remainder_count = delta_units as usize;
    for (pos, (idx, floored, _)) in positive.into_iter().enumerate() {
        results[idx] = if pos < remainder_count {
            floored + quantum
        } else {
            floored
        };
    }

    Ok(results)
}

/// Product line input for cart/order EN 16931 calculation.
#[derive(Debug, Clone)]
pub struct CalculationLineInput {
    pub item_id: Uuid,
    pub qty: Decimal,
    /// Raw catalog unit price (either TTC or HT according to `price_tax_included`).
    pub unit_price: Decimal,
    pub price_tax_included: bool,
    /// Origin channel domestic VAT rate in percentage points (used when normalizing or stripping origin VAT).
    pub origin_tax_rate: Decimal,
    /// Applicable destination VAT rate & EN 16931 category.
    pub tax: ResolvedTaxRate,
}

/// Optional shipping input for cart/order EN 16931 calculation.
#[derive(Debug, Clone)]
pub struct CalculationShippingInput {
    pub price: Decimal,
    pub price_tax_included: bool,
    pub discount: Decimal,
    pub origin_tax_rate: Decimal,
    pub tax: ResolvedTaxRate,
}

/// Full cart/order calculation input.
#[derive(Debug, Clone)]
pub struct CartCalculationInput {
    pub currency: CurrencyCode,
    pub minor_units: u32,
    /// Channel calculation mode (`channels.default_tax_included`: `true` = TTC Mode B, `false` = HT Mode A).
    pub channel_tax_included: bool,
    pub seller: SellerTaxProfile,
    pub lines: Vec<CalculationLineInput>,
    pub shipping: Option<CalculationShippingInput>,
    /// Optional cart-level merchandise discount (expressed in channel mode: TTC in Mode B, HT in Mode A).
    pub cart_discount_amount: Decimal,
}

/// Computed amounts for a single product line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalculatedLine {
    pub item_id: Uuid,
    pub(crate) vat_group: ResolvedTaxRate,
    pub unit_price_excl_tax: Decimal,
    pub unit_price_incl_tax: Decimal,
    pub tax_rate: Decimal,
    pub vat_category_code: VatCategoryCode,
    pub row_discount_amount: Decimal,
    pub row_tax_amount: Decimal,
    pub row_total_excl_tax: Decimal,
    pub row_total_incl_tax: Decimal,
}

/// Normative EN 16931 `tax_breakdown_snapshot` entry (`docs/specs/vat-and-rounding.md §2.9`).
///
/// All monetary values are formatted strings via `Money::display_with_minor_units(d)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxBreakdownEntry {
    pub vat_category_code: VatCategoryCode,
    /// Tax rate in percentage points formatted with 4 decimal places (e.g. `"20.0000"`).
    pub rate: String,
    pub name: String,
    pub taxable_amount: String,
    pub vat_amount: String,
    pub gross_total: String,
    pub exemption_reason_code: Option<String>,
    pub exemption_mention: Option<String>,
}

/// Complete computed totals for a cart or order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CartCalculationOutput {
    pub lines: Vec<CalculatedLine>,
    pub subtotal_excl_tax: Decimal,
    pub subtotal_incl_tax: Decimal,
    pub discount_amount: Decimal,
    pub shipping_excl_tax: Decimal,
    pub shipping_tax_amount: Decimal,
    pub shipping_incl_tax: Decimal,
    pub tax_amount: Decimal,
    pub grand_total: Decimal,
    pub tax_breakdown: Vec<TaxBreakdownEntry>,
}

fn rate_to_multiplier(rate_pct: Decimal) -> Decimal {
    rate_pct / Decimal::from(100)
}

pub(crate) fn format_tax_rate_4dp(rate: Decimal) -> String {
    format_rate(rate, 4)
}

/// Resolve effective unit price in channel mode (normalizing mismatched row flags and applying
/// cross-border stripping / `fixed_net` conversion per `§2.5` & `§5.3`).
pub(crate) fn effective_unit_price(
    raw_price: Decimal,
    price_tax_included: bool,
    channel_tax_included: bool,
    origin_rate_pct: Decimal,
    dest_tax: &ResolvedTaxRate,
    seller: &SellerTaxProfile,
    minor_units: u32,
) -> Decimal {
    // Under Art. 293 B micro-enterprise exemption, catalog prices are taken at face value (§4.2.2).
    if seller.is_vat_exempt {
        return raw_price;
    }

    let origin_factor = Decimal::ONE + rate_to_multiplier(origin_rate_pct);
    let dest_factor = Decimal::ONE + rate_to_multiplier(dest_tax.rate);

    if channel_tax_included {
        // Mode B (TTC): start with catalog TTC price.
        let catalog_ttc = if price_tax_included {
            raw_price
        } else {
            round_currency(raw_price * origin_factor, minor_units)
        };

        // Strip origin VAT for Exports (G) and Intra-EU B2B (K) under BOTH policies (§5.3).
        if matches!(
            dest_tax.vat_category_code,
            VatCategoryCode::G | VatCategoryCode::K
        ) {
            return round_currency(catalog_ttc / origin_factor, minor_units);
        }

        // Apply cross-border policy when destination rate differs from origin rate.
        match seller.cross_border_policy {
            EuCrossBorderPricingPolicy::FixedGross => catalog_ttc,
            EuCrossBorderPricingPolicy::FixedNet => {
                if dest_tax.rate == origin_rate_pct {
                    catalog_ttc
                } else {
                    let net = catalog_ttc / origin_factor;
                    round_currency(net * dest_factor, minor_units)
                }
            }
        }
    } else {
        // Mode A (HT): start with catalog HT price.
        if price_tax_included {
            round_currency(raw_price / origin_factor, 4)
        } else {
            raw_price
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct GroupKey {
    category: VatCategoryCode,
    /// Negated rate so BTreeMap iterates `(vat_category_code ASC, rate DESC)` per §2.6 / §2.7 / §2.9.
    neg_rate: Decimal,
    /// Review Lot C `m16`: EN 16931 BG-23 needs one breakdown per exemption reason (BT-121), so two
    /// `E` lines with different VATEX codes never merge. `None` sorts first.
    exemption_reason_code: Option<String>,
}

struct GroupMember {
    /// `None` = shipping, `Some(idx)` = product line index.
    line_idx: Option<usize>,
    item_id: Uuid,
    /// Net amount in Mode A (HT) or gross amount in Mode B (TTC).
    amount: Decimal,
}

struct GroupBucket {
    tax: ResolvedTaxRate,
    members: Vec<GroupMember>,
}

/// Compute cart/order line totals, discounts, shipping, EN 16931 per-rate VAT groups, and headers.
pub fn calculate_cart_totals(
    input: &CartCalculationInput,
) -> Result<CartCalculationOutput, GelyanError> {
    calculate_cart_totals_with_line_discounts(input, None)
}

/// Compute cart/order totals using either pre-allocated per-line discounts from the cart price
/// rule engine (`docs/specs/cart-price-rules-and-coupons.md §3`) or a flat `cart_discount_amount`.
pub fn calculate_cart_totals_with_line_discounts(
    input: &CartCalculationInput,
    preallocated_line_discounts: Option<&[Decimal]>,
) -> Result<CartCalculationOutput, GelyanError> {
    let d = input.minor_units;
    let zero = Decimal::new(0, d);

    // 1. Resolve effective unit prices & raw line totals in channel mode.
    let mut unit_prices = Vec::with_capacity(input.lines.len());
    let mut raw_totals = Vec::with_capacity(input.lines.len());
    let mut eligible_sum = Decimal::ZERO;

    for line in &input.lines {
        let eff_unit = effective_unit_price(
            line.unit_price,
            line.price_tax_included,
            input.channel_tax_included,
            line.origin_tax_rate,
            &line.tax,
            &input.seller,
            d,
        );
        let raw = round_currency(eff_unit * line.qty, d);
        unit_prices.push(eff_unit);
        raw_totals.push(raw);
        eligible_sum += raw;
    }

    // 2. Allocate cart-level merchandise discounts BEFORE rate grouping (§7.1).
    let (capped_discount, line_discounts) = if let Some(preallocated) = preallocated_line_discounts
    {
        if preallocated.len() != input.lines.len() {
            return Err(GelyanError::Internal {
                message: format!(
                    "preallocated line discounts length ({}) does not match cart lines ({})",
                    preallocated.len(),
                    input.lines.len()
                ),
            });
        }
        let mut clamped = Vec::with_capacity(preallocated.len());
        let mut total = zero;
        for (idx, raw_disc) in preallocated.iter().enumerate() {
            let share = round_currency((*raw_disc).max(Decimal::ZERO).min(raw_totals[idx]), d);
            total += share;
            clamped.push(share);
        }
        (total, clamped)
    } else {
        let capped = if input.cart_discount_amount > Decimal::ZERO && eligible_sum > Decimal::ZERO {
            round_currency(input.cart_discount_amount.min(eligible_sum), d)
        } else {
            zero
        };

        let discounts = if capped > Decimal::ZERO {
            let alloc_entries: Vec<AllocationEntry> = input
                .lines
                .iter()
                .enumerate()
                .map(|(idx, line)| AllocationEntry {
                    entry_kind_rank: 0,
                    line_index: idx,
                    item_id: line.item_id,
                    exact_share: capped * raw_totals[idx] / eligible_sum,
                })
                .collect();
            allocate_largest_remainder(capped, &alloc_entries, d)?
        } else {
            vec![zero; input.lines.len()]
        };
        (capped, discounts)
    };

    // 3. Resolve effective shipping amount (after any shipping discount).
    let shipping_eff_raw = input.shipping.as_ref().map(|ship| {
        let eff = effective_unit_price(
            ship.price,
            ship.price_tax_included,
            input.channel_tax_included,
            ship.origin_tax_rate,
            &ship.tax,
            &input.seller,
            d,
        );
        let after_disc = (eff - ship.discount).max(Decimal::ZERO);
        round_currency(after_disc, d)
    });

    // 4. Build deterministic rate groups sorted by (vat_category_code ASC, rate DESC).
    let mut groups: BTreeMap<GroupKey, GroupBucket> = BTreeMap::new();

    for (idx, line) in input.lines.iter().enumerate() {
        let net_or_gross = raw_totals[idx] - line_discounts[idx];
        let key = GroupKey {
            category: line.tax.vat_category_code,
            neg_rate: -line.tax.rate,
            exemption_reason_code: line.tax.exemption_reason_code.clone(),
        };
        groups
            .entry(key)
            .or_insert_with(|| GroupBucket {
                tax: line.tax.clone(),
                members: Vec::new(),
            })
            .members
            .push(GroupMember {
                line_idx: Some(idx),
                item_id: line.item_id,
                amount: net_or_gross,
            });
    }

    if let (Some(ship), Some(ship_amount)) = (&input.shipping, shipping_eff_raw)
        && ship_amount > Decimal::ZERO
    {
        let key = GroupKey {
            category: ship.tax.vat_category_code,
            neg_rate: -ship.tax.rate,
            exemption_reason_code: ship.tax.exemption_reason_code.clone(),
        };
        groups
            .entry(key)
            .or_insert_with(|| GroupBucket {
                tax: ship.tax.clone(),
                members: Vec::new(),
            })
            .members
            .push(GroupMember {
                line_idx: None,
                item_id: Uuid::nil(),
                amount: ship_amount,
            });
    }

    // 5. Evaluate each rate group and allocate per-entry net/VAT.
    let mut line_excl = vec![zero; input.lines.len()];
    let mut line_tax = vec![zero; input.lines.len()];
    let mut line_incl = vec![zero; input.lines.len()];
    let mut shipping_excl_tax = zero;
    let mut shipping_tax_amount = zero;
    let mut shipping_incl_tax = zero;
    let mut tax_breakdown = Vec::with_capacity(groups.len());
    let mut total_tax = zero;

    for bucket in groups.values() {
        let ratio = rate_to_multiplier(bucket.tax.rate);

        let (group_base, group_vat, group_gross) = if input.channel_tax_included {
            // Mode B (TTC): preserve consumer TTC sum, back-calculate taxable base, allocate base.
            let target_gross: Decimal = bucket.members.iter().map(|m| m.amount).sum();
            let (base, vat) = if ratio.is_zero() {
                (target_gross, zero)
            } else {
                let b = round_currency(target_gross / (Decimal::ONE + ratio), d);
                (b, target_gross - b)
            };

            let alloc_entries: Vec<AllocationEntry> = bucket
                .members
                .iter()
                .map(|m| AllocationEntry {
                    entry_kind_rank: if m.line_idx.is_some() { 0 } else { 1 },
                    line_index: m.line_idx.unwrap_or(usize::MAX),
                    item_id: m.item_id,
                    exact_share: if ratio.is_zero() {
                        m.amount
                    } else {
                        m.amount / (Decimal::ONE + ratio)
                    },
                })
                .collect();

            let allocated_bases = allocate_largest_remainder(base, &alloc_entries, d)?;
            for (member, alloc_base) in bucket.members.iter().zip(allocated_bases) {
                let member_vat = member.amount - alloc_base;
                match member.line_idx {
                    Some(idx) => {
                        line_excl[idx] = alloc_base;
                        line_tax[idx] = member_vat;
                        line_incl[idx] = member.amount;
                    }
                    None => {
                        shipping_excl_tax = alloc_base;
                        shipping_tax_amount = member_vat;
                        shipping_incl_tax = member.amount;
                    }
                }
            }
            (base, vat, target_gross)
        } else {
            // Mode A (HT): sum net base, compute VAT once on group base, allocate VAT.
            let base: Decimal = bucket.members.iter().map(|m| m.amount).sum();
            let vat = if ratio.is_zero() {
                zero
            } else {
                round_currency(base * ratio, d)
            };
            let gross = base + vat;

            let alloc_entries: Vec<AllocationEntry> = bucket
                .members
                .iter()
                .map(|m| AllocationEntry {
                    entry_kind_rank: if m.line_idx.is_some() { 0 } else { 1 },
                    line_index: m.line_idx.unwrap_or(usize::MAX),
                    item_id: m.item_id,
                    exact_share: m.amount * ratio,
                })
                .collect();

            let allocated_vats = allocate_largest_remainder(vat, &alloc_entries, d)?;
            for (member, alloc_vat) in bucket.members.iter().zip(allocated_vats) {
                let member_gross = member.amount + alloc_vat;
                match member.line_idx {
                    Some(idx) => {
                        line_excl[idx] = member.amount;
                        line_tax[idx] = alloc_vat;
                        line_incl[idx] = member_gross;
                    }
                    None => {
                        shipping_excl_tax = member.amount;
                        shipping_tax_amount = alloc_vat;
                        shipping_incl_tax = member_gross;
                    }
                }
            }
            (base, vat, gross)
        };

        total_tax += group_vat;

        tax_breakdown.push(TaxBreakdownEntry {
            vat_category_code: bucket.tax.vat_category_code,
            rate: format_tax_rate_4dp(bucket.tax.rate),
            name: bucket.tax.name.clone(),
            taxable_amount: Money::new(group_base, input.currency).display_with_minor_units(d),
            vat_amount: Money::new(group_vat, input.currency).display_with_minor_units(d),
            gross_total: Money::new(group_gross, input.currency).display_with_minor_units(d),
            exemption_reason_code: bucket.tax.exemption_reason_code.clone(),
            exemption_mention: bucket.tax.exemption_mention.clone(),
        });
    }

    // 6. Assemble calculated lines and document totals.
    let mut calculated_lines = Vec::with_capacity(input.lines.len());
    let mut subtotal_excl_tax = zero;
    let mut subtotal_incl_tax = zero;

    for (idx, line) in input.lines.iter().enumerate() {
        let ratio = rate_to_multiplier(line.tax.rate);
        let (unit_excl, unit_incl) = if input.channel_tax_included {
            let u_incl = round_currency(unit_prices[idx], d);
            let u_excl = if ratio.is_zero() {
                round_currency(u_incl, 4)
            } else {
                round_currency(unit_prices[idx] / (Decimal::ONE + ratio), 4)
            };
            (u_excl, u_incl)
        } else {
            let u_excl = round_currency(unit_prices[idx], 4);
            let u_incl = round_currency(unit_prices[idx] * (Decimal::ONE + ratio), d);
            (u_excl, u_incl)
        };

        subtotal_excl_tax += line_excl[idx];
        subtotal_incl_tax += line_incl[idx];

        calculated_lines.push(CalculatedLine {
            vat_group: line.tax.clone(),
            item_id: line.item_id,
            unit_price_excl_tax: unit_excl,
            unit_price_incl_tax: unit_incl,
            tax_rate: line.tax.rate,
            vat_category_code: line.tax.vat_category_code,
            row_discount_amount: line_discounts[idx],
            row_tax_amount: line_tax[idx],
            row_total_excl_tax: line_excl[idx],
            row_total_incl_tax: line_incl[idx],
        });
    }

    let grand_total = subtotal_excl_tax + shipping_excl_tax + total_tax;

    Ok(CartCalculationOutput {
        lines: calculated_lines,
        subtotal_excl_tax,
        subtotal_incl_tax,
        discount_amount: capped_discount,
        shipping_excl_tax,
        shipping_tax_amount,
        shipping_incl_tax,
        tax_amount: total_tax,
        grand_total,
        tax_breakdown,
    })
}

// ============================================================================
// Core Declarative Tax Configuration (`docs/specs/vat-and-rounding.md §5.2–5.3`)
// ============================================================================

/// Declarative Global configuration schema for EU OSS opt-in (`module_id = "core"`, `section_id = "oss"`).
///
/// Scoped strictly to `ScopeLevel::Global` (`m16`) so OSS registration is consistent across every
/// channel operated by the legal entity under EU VAT Directive Art. 59c.
#[must_use]
pub fn core_oss_config_section() -> gelyan_types::ConfigSectionSchema {
    core_oss_config_section_with_metadata().into()
}

#[must_use]
pub fn core_oss_config_section_with_metadata() -> ConfigSectionSchemaWithMetadata {
    let fr = |label: &str, desc: Option<&str>| {
        BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
    };
    ConfigSectionSchemaWithMetadata {
        module_id: CORE_MODULE_ID.to_owned(),
        section_id: "oss".to_owned(),
        label: "EU VAT One-Stop Shop (OSS)".to_owned(),
        description: Some(
            "Voluntary EU OSS election applied globally to the legal entity.".to_owned(),
        ),
        scope_level: ScopeLevel::Global,
        category: ConfigSectionCategory::Tax,
        order: 10,
        i18n: fr(
            "Guichet unique TVA (OSS UE)",
            Some("Option volontaire au guichet unique, valable pour toutes vos boutiques."),
        ),
        fields: vec![ConfigFieldSchemaWithMetadata {
            path: CONFIG_TAX_OSS_OPTED_IN.to_owned(),
            label: "Apply destination-country VAT from the first euro (voluntary OSS)".to_owned(),
            description: Some(
                "Applies destination-country VAT on intra-EU B2C sales even below the annual EUR 10,000 threshold (VAT Directive Art. 59c)."
                    .to_owned(),
            ),
            field_type: ConfigFieldType::Boolean,
            required: false,
            default_value: Some(json!(false)),
            options: Vec::new(),
            min: None,
            max: None,
            advanced: false,
            unit: None,
            i18n: fr(
                "Appliquer dès le premier euro la TVA du pays du client",
                Some("Option volontaire au guichet unique, valable pour toutes vos boutiques même sous le seuil annuel de 10 000 € HT."),
            ),
        }],
    }
}

/// Declarative Channel configuration schema for EN 16931 cross-border pricing policy (`module_id = "core"`).
#[must_use]
pub fn core_tax_config_section() -> gelyan_types::ConfigSectionSchema {
    core_tax_config_section_with_metadata().into()
}

#[must_use]
pub fn core_tax_config_section_with_metadata() -> ConfigSectionSchemaWithMetadata {
    let fr = |label: &str, desc: Option<&str>| {
        BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
    };
    ConfigSectionSchemaWithMetadata {
        module_id: CORE_MODULE_ID.to_owned(),
        section_id: "tax".to_owned(),
        label: "EU Cross-Border Pricing Policy".to_owned(),
        description: Some(
            "Per-channel intra-EU pricing policy (fixed tax-inclusive price or fixed net price)."
                .to_owned(),
        ),
        scope_level: ScopeLevel::Channel,
        category: ConfigSectionCategory::Tax,
        order: 20,
        i18n: fr(
            "Prix affichés aux clients des autres pays de l'UE",
            Some("Politique tarifaire intracommunautaire appliquée par canal."),
        ),
        fields: vec![ConfigFieldSchemaWithMetadata {
            path: CONFIG_TAX_EU_CROSS_BORDER_POLICY.to_owned(),
            label: "EU cross-border pricing policy (TTC catalog)".to_owned(),
            description: Some(
                "fixed_gross keeps the same TTC price across the EU; fixed_net keeps the same HT price and adds destination VAT. Exports and intra-EU B2B always strip origin VAT."
                    .to_owned(),
            ),
            field_type: ConfigFieldType::Select,
            required: true,
            default_value: Some(json!("fixed_gross")),
            options: vec![
                ConfigSelectOptionWithMetadata {
                    value: "fixed_gross".to_owned(),
                    label: "Same TTC price everywhere".to_owned(),
                    i18n: fr(
                        "Même prix TTC partout",
                        Some("Vous absorbez l'écart de taux entre pays de l'UE."),
                    ),
                },
                ConfigSelectOptionWithMetadata {
                    value: "fixed_net".to_owned(),
                    label: "Same HT price, destination-country VAT".to_owned(),
                    i18n: fr(
                        "Même prix HT, TVA du pays du client",
                        Some("Le prix TTC affiché varie selon le taux de TVA du pays de livraison."),
                    ),
                },
            ],
            min: None,
            max: None,
            advanced: false,
            unit: None,
            i18n: fr(
                "Prix affichés aux clients des autres pays de l'UE",
                Some("Choisissez si vos prix TTC restent identiques dans toute l'UE ou s'adaptent au taux de TVA du client."),
            ),
        }],
    }
}

/// All built-in core configuration sections registered alongside module schemas.
#[must_use]
pub fn core_config_sections() -> Vec<gelyan_types::ConfigSectionSchema> {
    core_config_sections_with_metadata()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[must_use]
pub fn core_config_sections_with_metadata() -> Vec<ConfigSectionSchemaWithMetadata> {
    vec![
        core_oss_config_section_with_metadata(),
        core_tax_config_section_with_metadata(),
        crate::swatches::core_catalog_swatches_config_section_with_metadata(),
        crate::listing::core_catalog_listing_config_section_with_metadata(),
        crate::invoicing::core_sales_invoicing_config_section_with_metadata(),
        crate::mail::core_mail_config_section_with_metadata(),
        crate::cms::core_cms_config_section_with_metadata(),
    ]
}

/// Effective channel/store VAT settings resolved from `config_values`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelTaxSettings {
    pub oss_opted_in: bool,
    pub cross_border_policy: EuCrossBorderPricingPolicy,
}

impl Default for ChannelTaxSettings {
    fn default() -> Self {
        Self {
            oss_opted_in: false,
            cross_border_policy: EuCrossBorderPricingPolicy::FixedGross,
        }
    }
}

/// Resolve `core` tax configuration for `(channel_id, store_id)` inside an active transaction
/// following strict `Store -> Channel -> Global -> schema default` inheritance.
pub(crate) async fn load_channel_tax_settings_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    store_id: Option<Uuid>,
) -> Result<ChannelTaxSettings, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT scope_type, path, value_json
        FROM config_values
        WHERE module_id = 'core'
          AND path IN ('tax.oss_opted_in', 'tax.eu_cross_border_pricing_policy')
          AND (
              (scope_type = 'global' AND scope_id IS NULL)
              OR (scope_type = 'channel' AND scope_id = $1)
              OR ($2::uuid IS NOT NULL AND scope_type = 'store' AND scope_id = $2)
          )
        "#,
        channel_id,
        store_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(tax_db_err)?;

    Ok(resolve_channel_tax_settings_from_rows(
        rows.into_iter()
            .map(|r| (r.scope_type, r.path, r.value_json)),
    ))
}

fn resolve_channel_tax_settings_from_rows(
    rows: impl IntoIterator<Item = (String, String, Option<serde_json::Value>)>,
) -> ChannelTaxSettings {
    let mut by_scope: HashMap<(String, String), serde_json::Value> = HashMap::new();
    for (scope_type, path, value_json) in rows {
        if let Some(val) = value_json {
            by_scope.insert((scope_type, path), val);
        }
    }

    let lookup = |path: &str| -> Option<&serde_json::Value> {
        by_scope
            .get(&("store".to_owned(), path.to_owned()))
            .or_else(|| by_scope.get(&("channel".to_owned(), path.to_owned())))
            .or_else(|| by_scope.get(&("global".to_owned(), path.to_owned())))
    };

    let oss_opted_in = lookup(CONFIG_TAX_OSS_OPTED_IN)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let cross_border_policy =
        match lookup(CONFIG_TAX_EU_CROSS_BORDER_POLICY).and_then(serde_json::Value::as_str) {
            Some("fixed_net") => EuCrossBorderPricingPolicy::FixedNet,
            _ => EuCrossBorderPricingPolicy::FixedGross,
        };

    ChannelTaxSettings {
        oss_opted_in,
        cross_border_policy,
    }
}

// ============================================================================
// Normative `tax_rules` Postcode Matching & Lookup (`§2.3`)
// ============================================================================

fn normalize_postcode_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Match a destination postcode against a `tax_rules.postcode_pattern` and return its
/// deterministic specificity rank (`None` = no match; `Some(0)` = wildcard empty pattern;
/// longer prefix globs like `"75*"` score higher, exact matches score highest).
#[must_use]
pub fn postcode_matches_pattern(postcode: &str, pattern: &str) -> Option<usize> {
    let norm_pattern = normalize_postcode_token(pattern);
    if norm_pattern.is_empty() {
        return Some(0);
    }

    let norm_postcode = normalize_postcode_token(postcode);
    if norm_postcode.is_empty() {
        return None;
    }

    if let Some(prefix) = norm_pattern.strip_suffix('*') {
        if norm_postcode.starts_with(prefix) {
            // Prefix glob beats empty pattern (`0`) and ranks by prefix length.
            Some(prefix.len().saturating_add(1))
        } else {
            None
        }
    } else if norm_postcode == norm_pattern {
        // Exact match beats any prefix glob of comparable length.
        Some(1_000_000_usize.saturating_add(norm_pattern.len()))
    } else {
        None
    }
}

/// Rank of a tax rule for a destination, lowest first, or `None` when it does not cover it.
pub(crate) type TaxRuleOrder = (Reverse<i32>, Reverse<usize>, Reverse<bool>, Uuid);

/// Normative §2.3 precedence, shared by the cart and the price history: priority, then the most
/// specific postcode pattern, then a region before none, then the id.
pub(crate) fn tax_rule_order(
    priority: i32,
    rule_region: &str,
    postcode_pattern: &str,
    id: Uuid,
    region: &str,
    postcode: &str,
) -> Option<TaxRuleOrder> {
    let rule_region = rule_region.trim();
    if !rule_region.is_empty() && !rule_region.eq_ignore_ascii_case(region.trim()) {
        return None;
    }
    let specificity = postcode_matches_pattern(postcode, postcode_pattern)?;
    Some((
        Reverse(priority),
        Reverse(specificity),
        Reverse(!rule_region.is_empty()),
        id,
    ))
}

fn parse_vat_category_char(raw: Option<&str>) -> Result<VatCategoryCode, GelyanError> {
    match raw.map(str::trim) {
        Some("S") => Ok(VatCategoryCode::S),
        Some("Z") => Ok(VatCategoryCode::Z),
        Some("E") => Ok(VatCategoryCode::E),
        Some("G") => Ok(VatCategoryCode::G),
        Some("K") => Ok(VatCategoryCode::K),
        other => Err(GelyanError::Internal {
            message: format!("invalid or missing tax_classes.vat_category_code: {other:?}"),
        }),
    }
}

/// Look up the single winning `tax_rules` candidate for `(product_tax_class_id, customer_tax_class_code,
/// country_code, region_code, postcode)` at `now()`, reading EN 16931 metadata from `tax_classes`
/// and applying the exact §2.3 precedence (`priority DESC`, non-empty `postcode_pattern` longest
/// prefix first, non-empty `region_code` first, `id ASC`).
pub(crate) async fn lookup_tax_rule_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_tax_class_id: Uuid,
    customer_tax_class_code: &str,
    country_code: &str,
    region_code: &str,
    postcode: &str,
) -> Result<Option<TaxRuleCandidate>, GelyanError> {
    lookup_tax_rule_at_tx(
        tx,
        product_tax_class_id,
        customer_tax_class_code,
        country_code,
        region_code,
        postcode,
        None,
    )
    .await
}

pub(crate) async fn lookup_tax_rule_at_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_tax_class_id: Uuid,
    customer_tax_class_code: &str,
    country_code: &str,
    region_code: &str,
    postcode: &str,
    at: Option<OffsetDateTime>,
) -> Result<Option<TaxRuleCandidate>, GelyanError> {
    let country = country_code.trim().to_ascii_uppercase();
    let region = region_code.trim().to_ascii_uppercase();

    let rows = sqlx::query!(
        r#"
        SELECT
            tr.id,
            tr.region_code,
            tr.postcode_pattern,
            tr.rate,
            tr.name,
            tr.priority,
            ptc.vat_category_code,
            ptc.exemption_mention,
            ptc.exemption_reason_code
        FROM tax_rules tr
        JOIN tax_classes ptc ON ptc.id = tr.product_tax_class_id
        JOIN tax_classes ctc ON ctc.id = tr.customer_tax_class_id
        WHERE tr.product_tax_class_id = $1
          AND ctc.code = $2
          AND tr.country_code = $3
          AND tr.valid_period @> COALESCE($4::timestamptz, now())
        "#,
        product_tax_class_id,
        customer_tax_class_code,
        country,
        at,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(tax_db_err)?;

    let mut matched = Vec::new();
    for row in rows {
        if let Some(order) = tax_rule_order(
            row.priority,
            &row.region_code,
            &row.postcode_pattern,
            row.id,
            &region,
            postcode,
        ) {
            matched.push((order, row));
        }
    }

    let Some((_, winner)) = matched.into_iter().min_by_key(|(order, _)| *order) else {
        return Ok(None);
    };

    let vat_category_code = parse_vat_category_char(winner.vat_category_code.as_deref())?;

    Ok(Some(TaxRuleCandidate {
        rate: winner.rate,
        name: winner.name,
        vat_category_code,
        exemption_reason_code: winner.exemption_reason_code,
        exemption_mention: winner.exemption_mention,
    }))
}

// ============================================================================
// EU OSS €10,000 Distance-Sales Tracker (`docs/specs/vat-and-rounding.md §5.2`)
// ============================================================================

/// Admin OSS monitoring alert level (`80%` early warning, `100%` threshold exceeded).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OssAlertLevel {
    None,
    Warning80,
    Exceeded100,
}

/// Raw qualifying intra-EU B2C net (HT) totals in EUR for a legal entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OssTotals {
    pub previous_year: i16,
    pub current_year: i16,
    pub previous_year_total_eur: Decimal,
    pub current_year_total_eur: Decimal,
    pub qualifying_orders_previous_year: i64,
    pub qualifying_orders_current_year: i64,
}

impl OssTotals {
    /// Returns `true` when destination VAT (OSS) MUST apply under Art. 59c (`§5.2`):
    /// voluntary opt-in OR `S_prev > 10,000` OR `S_curr > 10,000` OR `S_curr + cart_net_eur > 10,000`.
    #[must_use]
    pub fn should_apply_destination_vat(&self, oss_opted_in: bool, cart_net_eur: Decimal) -> bool {
        oss_opted_in
            || self.previous_year_total_eur > EU_OSS_THRESHOLD_EUR
            || self.current_year_total_eur > EU_OSS_THRESHOLD_EUR
            || (self.current_year_total_eur + cart_net_eur) > EU_OSS_THRESHOLD_EUR
    }
}

/// Admin view of a legal entity's EU OSS €10,000 distance-sales status and alert state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OssLegalEntityStatusView {
    pub legal_entity_id: Uuid,
    pub legal_entity_code: String,
    pub legal_entity_name: String,
    pub origin_country: String,
    pub timezone: String,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
    pub oss_opted_in: bool,
    pub current_year: i16,
    pub previous_year: i16,
    pub previous_year_total_eur: Money,
    pub previous_year_total_display: String,
    pub current_year_total_eur: Money,
    pub current_year_total_display: String,
    pub threshold_eur: Money,
    pub threshold_display: String,
    pub percent_of_threshold: String,
    pub alert_level: OssAlertLevel,
    pub oss_active: bool,
    pub qualifying_orders_previous_year: i64,
    pub qualifying_orders_current_year: i64,
}

/// Compute qualifying intra-EU B2C HT totals (`S_prev`, `S_curr`) for a legal entity inside a
/// transaction using DST-safe calendar year boundaries in `legal_entities.timezone` via `jiff`.
///
/// Aggregated directly in PostgreSQL using partial index `idx_orders_oss_legal_entity_created_at`
/// (`M10`).
///
/// P0 scope notes (`M9`, `S3`):
/// - Attribution uses `orders.created_at` and counts `partially_refunded` gross until P1.2
///   `credit_memos` net adjustments arrive.
/// - Orders must be denominated in `EUR` or carry `base_currency_code = 'EUR'` with a positive
///   `currency_rate`; non-EUR unconvertible orders fail closed rather than adding 1:1 to EUR.
pub async fn compute_oss_totals_tx(
    tx: &mut Transaction<'_, Postgres>,
    legal_entity_id: Uuid,
    origin_country: &str,
    iana_timezone: &str,
    eval_ts: OffsetDateTime,
) -> Result<OssTotals, GelyanError> {
    let current_year =
        calendar_year_in_timezone(eval_ts, iana_timezone).map_err(|err| GelyanError::Internal {
            message: format!("failed to compute OSS calendar year: {err}"),
        })?;
    let previous_year = current_year
        .checked_sub(1)
        .ok_or_else(|| GelyanError::Internal {
            message: "OSS calendar year underflow".to_owned(),
        })?;

    let (prev_start, curr_start) =
        calendar_year_bounds_utc(previous_year, iana_timezone).map_err(|err| {
            GelyanError::Internal {
                message: format!("failed to compute previous OSS year bounds: {err}"),
            }
        })?;
    let (_, next_start) = calendar_year_bounds_utc(current_year, iana_timezone).map_err(|err| {
        GelyanError::Internal {
            message: format!("failed to compute current OSS year bounds: {err}"),
        }
    })?;

    let origin_norm = origin_country.trim().to_ascii_uppercase();

    let row = sqlx::query!(
        r#"
        WITH qualifying AS (
            SELECT o.id, o.created_at, o.subtotal_excl_tax + o.shipping_excl_tax AS sale_base,
                   CASE
                       WHEN o.currency_code = 'EUR' THEN 1::numeric
                       WHEN o.base_currency_code = 'EUR' AND o.currency_rate > 0 THEN o.currency_rate
                   END AS eur_rate
            -- Fiscal projection without personal data: restricted orders keep counting.
            FROM order_fiscal_facts o
            WHERE o.legal_entity_id = $1
              AND o.order_status IN ('confirmed', 'on_hold', 'completed')
              AND o.payment_status IN ('paid', 'partially_refunded', 'refunded')
              AND o.created_at < $3
              AND o.vat_destination_country IS NOT NULL
              AND o.vat_destination_country <> $5
              AND NOT EXISTS (
                  SELECT 1
                  FROM jsonb_array_elements(o.tax_breakdown_snapshot) AS tb
                  WHERE tb->>'vat_category_code' = 'K'
                     OR tb->>'exemption_reason_code' = 'VATEX-FR-FRANCHISE'
              )
        ), movements AS (
            SELECT created_at AS movement_at, ROUND(sale_base / eur_rate, 2) AS net_eur, TRUE AS sale
            FROM qualifying WHERE created_at >= $2
            UNION ALL
            SELECT cm.issued_at,
                   -ROUND((cm.subtotal_excl_tax - cm.discount_amount
                         + cm.shipping_excl_tax + cm.adjustment_amount) / q.eur_rate, 2),
                   FALSE
            FROM credit_memo_fiscal_facts cm JOIN qualifying q ON q.id = cm.order_id
            WHERE cm.issued_at >= $2 AND cm.issued_at < $3
        )
        SELECT
            COALESCE(SUM(net_eur) FILTER (WHERE movement_at < $4), 0::numeric) AS "prev_total_eur!",
            COALESCE(SUM(net_eur) FILTER (WHERE movement_at >= $4), 0::numeric) AS "curr_total_eur!",
            COUNT(*) FILTER (WHERE sale AND movement_at < $4 AND net_eur IS NOT NULL)::bigint AS "prev_count!",
            COUNT(*) FILTER (WHERE sale AND movement_at >= $4 AND net_eur IS NOT NULL)::bigint AS "curr_count!",
            COUNT(*) FILTER (WHERE net_eur IS NULL)::bigint AS "unconvertible_count!"
        FROM movements
        "#,
        legal_entity_id,
        prev_start,
        next_start,
        curr_start,
        origin_norm,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(tax_db_err)?;

    if row.unconvertible_count > 0 {
        return Err(GelyanError::Internal {
            message: format!(
                "cannot evaluate EU OSS EUR 10,000 threshold: {} qualifying intra-EU order(s) lack EUR currency or EUR base_currency_code with positive currency_rate",
                row.unconvertible_count
            ),
        });
    }

    Ok(OssTotals {
        previous_year,
        current_year,
        previous_year_total_eur: round_currency(row.prev_total_eur, 2),
        current_year_total_eur: round_currency(row.curr_total_eur, 2),
        qualifying_orders_previous_year: row.prev_count,
        qualifying_orders_current_year: row.curr_count,
    })
}

/// Return the EU OSS €10,000 distance-sales status and 80%/100% alert levels for every legal entity.
pub async fn list_oss_status(pool: &PgPool) -> Result<Vec<OssLegalEntityStatusView>, GelyanError> {
    let mut tx = pool.begin().await.map_err(tax_db_err)?;
    let eval_ts: OffsetDateTime = sqlx::query_scalar!(r#"SELECT now() AS "now!""#)
        .fetch_one(&mut *tx)
        .await
        .map_err(tax_db_err)?;

    let entities = sqlx::query!(
        r#"
        SELECT
            le.id,
            le.code,
            le.legal_name,
            le.timezone,
            le.is_vat_exempt,
            le.vat_exemption_mention,
            (
                SELECT ch.id
                FROM channels ch
                WHERE ch.legal_entity_id = le.id
                ORDER BY ch.is_active DESC, ch.code ASC
                LIMIT 1
            ) AS primary_channel_id,
            COALESCE(
                (
                    SELECT ch.default_country
                    FROM channels ch
                    WHERE ch.legal_entity_id = le.id
                    ORDER BY ch.is_active DESC, ch.code ASC
                    LIMIT 1
                ),
                'FR'
            ) AS "origin_country!"
        FROM legal_entities le
        ORDER BY le.code ASC
        "#
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(tax_db_err)?;

    let mut out = Vec::with_capacity(entities.len());
    let threshold_money = Money::rounded(EU_OSS_THRESHOLD_EUR, CurrencyCode::EUR, 2);
    let threshold_display =
        threshold_money.display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, 2);

    for ent in entities {
        let origin_country = ent.origin_country.trim().to_ascii_uppercase();
        let settings = if let Some(ch_id) = ent.primary_channel_id {
            load_channel_tax_settings_tx(&mut tx, ch_id, None).await?
        } else {
            ChannelTaxSettings::default()
        };

        let totals =
            compute_oss_totals_tx(&mut tx, ent.id, &origin_country, &ent.timezone, eval_ts).await?;

        let max_total = totals
            .current_year_total_eur
            .max(totals.previous_year_total_eur);
        let pct = round_currency(
            (totals.current_year_total_eur * Decimal::from(100)) / EU_OSS_THRESHOLD_EUR,
            2,
        );

        // Strict `>` matches EU VAT Directive Art. 59c ("exceeds EUR 10,000").
        let alert_level = if ent.is_vat_exempt {
            OssAlertLevel::None
        } else if max_total > EU_OSS_THRESHOLD_EUR {
            OssAlertLevel::Exceeded100
        } else if totals.current_year_total_eur >= EU_OSS_WARNING_THRESHOLD_EUR {
            OssAlertLevel::Warning80
        } else {
            OssAlertLevel::None
        };

        let oss_active = !ent.is_vat_exempt
            && totals.should_apply_destination_vat(settings.oss_opted_in, Decimal::ZERO);

        let prev_money = Money::rounded(totals.previous_year_total_eur, CurrencyCode::EUR, 2);
        let curr_money = Money::rounded(totals.current_year_total_eur, CurrencyCode::EUR, 2);

        out.push(OssLegalEntityStatusView {
            legal_entity_id: ent.id,
            legal_entity_code: ent.code,
            legal_entity_name: ent.legal_name,
            origin_country,
            timezone: ent.timezone,
            is_vat_exempt: ent.is_vat_exempt,
            vat_exemption_mention: ent.vat_exemption_mention,
            oss_opted_in: settings.oss_opted_in,
            current_year: totals.current_year,
            previous_year: totals.previous_year,
            previous_year_total_eur: prev_money,
            previous_year_total_display: prev_money
                .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, 2),
            current_year_total_eur: curr_money,
            current_year_total_display: curr_money
                .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, 2),
            threshold_eur: threshold_money,
            threshold_display: threshold_display.clone(),
            percent_of_threshold: format_rate(pct, 2),
            alert_level,
            oss_active,
            qualifying_orders_previous_year: totals.qualifying_orders_previous_year,
            qualifying_orders_current_year: totals.qualifying_orders_current_year,
        });
    }

    tx.commit().await.map_err(tax_db_err)?;
    Ok(out)
}

// ============================================================================
// Admin Tax Rules CRUD (`tax_rules` with `WITHOUT OVERLAPS`) & Art. 293 B
// ============================================================================

/// Tax rule record returned by Admin APIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxRuleView {
    pub id: Uuid,
    pub product_tax_class_id: Uuid,
    pub product_tax_class_code: String,
    pub product_tax_class_name: String,
    pub customer_tax_class_id: Uuid,
    pub customer_tax_class_code: String,
    pub customer_tax_class_name: String,
    pub country_code: String,
    pub region_code: String,
    pub postcode_pattern: String,
    pub rate: String,
    /// Server-formatted `fr-FR` display rate (e.g. `"20\u{202F}%"`, `"5,5\u{202F}%"`).
    pub rate_display: String,
    pub name: String,
    pub priority: i32,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
    pub product_count: i64,
    pub created_at: OffsetDateTime,
}

/// Input payload for atomically scheduling a future VAT rate change at midnight `Europe/Paris`.
#[derive(Debug, Clone)]
pub struct ScheduleTaxRateChangeInput {
    pub new_rate: Decimal,
    /// Calendar date in `YYYY-MM-DD` format (switchover occurs at `00:00:00` in `Europe/Paris`).
    pub effective_from: String,
}

/// Pair of closed current rule and newly created future rule returned by [`schedule_tax_rate_change`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledTaxRateChangeView {
    pub closed_rule: TaxRuleView,
    pub scheduled_rule: TaxRuleView,
}

/// Optional filters for `GET /api/admin/v1/tax-rules`.
#[derive(Debug, Clone, Default)]
pub struct TaxRuleListFilter {
    pub country_code: Option<String>,
    pub product_tax_class_id: Option<Uuid>,
    pub customer_tax_class_id: Option<Uuid>,
    pub active_only: bool,
}

/// Input payload for creating a `tax_rules` entry.
#[derive(Debug, Clone)]
pub struct CreateTaxRuleInput {
    pub product_tax_class_id: Uuid,
    pub customer_tax_class_id: Uuid,
    pub country_code: String,
    pub region_code: String,
    pub postcode_pattern: String,
    pub rate: Decimal,
    pub name: String,
    pub priority: i32,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
}

/// Input payload for updating an existing `tax_rules` entry.
#[derive(Debug, Clone)]
pub struct UpdateTaxRuleInput {
    pub rate: Option<Decimal>,
    pub name: Option<String>,
    pub priority: Option<i32>,
    pub valid_from: Option<OffsetDateTime>,
    /// `Some(Some(ts))` sets an end bound; `Some(None)` opens the upper bound (`NULL`); `None` keeps existing.
    pub valid_to: Option<Option<OffsetDateTime>>,
}

/// Updated legal entity VAT regime returned after toggling Art. 293 B CGI exemption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegalEntityTaxRegimeView {
    pub id: Uuid,
    pub code: String,
    pub legal_name: String,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
    pub updated_at: OffsetDateTime,
}

fn validate_tax_rule_fields(
    country_code: &str,
    region_code: &str,
    postcode_pattern: &str,
    rate: Decimal,
    name: &str,
    valid_from: OffsetDateTime,
    valid_to: Option<OffsetDateTime>,
) -> Result<(String, String, String), GelyanError> {
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let country = country_code.trim().to_ascii_uppercase();
    if country.len() != 2 || !country.bytes().all(|b| b.is_ascii_alphabetic()) {
        fields.insert(
            "country_code".to_owned(),
            vec!["must be a 2-letter ISO 3166-1 alpha-2 country code".to_owned()],
        );
    }
    let region = region_code.trim().to_ascii_uppercase();
    if region.len() > 32
        || !region
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b' '))
    {
        fields.insert(
            "region_code".to_owned(),
            vec![
                "must be at most 32 ASCII alphanumeric characters (plus '-', '_', or space)"
                    .to_owned(),
            ],
        );
    }
    let postcode = normalize_postcode_token(postcode_pattern);
    if !postcode.is_empty() {
        let prefix = postcode.strip_suffix('*').unwrap_or(postcode.as_str());
        let valid_chars = prefix.bytes().all(|b| b.is_ascii_alphanumeric());
        let trailing_star_only = !prefix.contains('*');
        if postcode.len() > 32 || !valid_chars || !trailing_star_only {
            fields.insert(
                "postcode_pattern".to_owned(),
                vec![
                    "must be empty or alphanumeric with at most one trailing '*' wildcard (e.g. '75*' or '75001')"
                        .to_owned(),
                ],
            );
        }
    }
    if rate < Decimal::ZERO || rate >= Decimal::from(100) {
        fields.insert(
            "rate".to_owned(),
            vec!["must be between 0.0000 and 99.9999".to_owned()],
        );
    }
    if name.trim().is_empty() {
        fields.insert("name".to_owned(), vec!["must not be empty".to_owned()]);
    }
    if let Some(end) = valid_to
        && end <= valid_from
    {
        fields.insert(
            "valid_to".to_owned(),
            vec!["must be strictly after valid_from".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "tax rule validation failed".to_owned(),
            fields,
        });
    }
    Ok((country, region, postcode))
}

fn map_tax_rule_db_err(err: sqlx::Error) -> GelyanError {
    if let sqlx::Error::Database(ref db) = err {
        match db.code().as_deref() {
            // PostgreSQL `WITHOUT OVERLAPS` temporal uniqueness exclusion violation
            Some("23P01") | Some("23505") => {
                return GelyanError::Conflict {
                    code: "tax_rule_overlap".to_owned(),
                    message: "a tax rule already covers an overlapping validity period for this product class, customer class, country, region, and postcode pattern".to_owned(),
                };
            }
            Some("23503") => {
                return GelyanError::Validation {
                    code: "invalid_reference".to_owned(),
                    message: "referenced tax class or country does not exist".to_owned(),
                    fields: BTreeMap::new(),
                };
            }
            Some("23514") => {
                return GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: format!("tax rule constraint violation: {}", db.message()),
                    fields: BTreeMap::new(),
                };
            }
            _ => {}
        }
    }
    tax_db_err(err)
}

/// List `tax_rules` with joined product/customer tax class labels.
pub async fn list_tax_rules(
    pool: &PgPool,
    filter: &TaxRuleListFilter,
) -> Result<Vec<TaxRuleView>, GelyanError> {
    let country_filter = filter
        .country_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase);

    let rows = sqlx::query!(
        r#"
        SELECT
            tr.id,
            tr.product_tax_class_id,
            ptc.code AS product_tax_class_code,
            ptc.name AS product_tax_class_name,
            tr.customer_tax_class_id,
            ctc.code AS customer_tax_class_code,
            ctc.name AS customer_tax_class_name,
            tr.country_code,
            tr.region_code,
            tr.postcode_pattern,
            tr.rate,
            tr.name,
            tr.priority,
            lower(tr.valid_period) AS "valid_from!",
            CASE WHEN upper_inf(tr.valid_period) THEN NULL ELSE upper(tr.valid_period) END AS "valid_to?",
            (
                SELECT COUNT(*)::bigint
                FROM products p
                WHERE p.tax_class_id = tr.product_tax_class_id
                  AND p.status <> 'archived'
            ) AS "product_count!",
            tr.created_at
        FROM tax_rules tr
        JOIN tax_classes ptc ON ptc.id = tr.product_tax_class_id
        JOIN tax_classes ctc ON ctc.id = tr.customer_tax_class_id
        WHERE ($1::text IS NULL OR tr.country_code = $1)
          AND ($2::uuid IS NULL OR tr.product_tax_class_id = $2)
          AND ($3::uuid IS NULL OR tr.customer_tax_class_id = $3)
          AND (NOT $4::boolean OR tr.valid_period @> now())
        ORDER BY tr.country_code ASC, tr.priority DESC, ptc.code ASC, ctc.code ASC, lower(tr.valid_period) DESC
        "#,
        country_filter,
        filter.product_tax_class_id,
        filter.customer_tax_class_id,
        filter.active_only,
    )
    .fetch_all(pool)
    .await
    .map_err(tax_db_err)?;

    Ok(rows
        .into_iter()
        .map(|r| TaxRuleView {
            id: r.id,
            product_tax_class_id: r.product_tax_class_id,
            product_tax_class_code: r.product_tax_class_code,
            product_tax_class_name: r.product_tax_class_name,
            customer_tax_class_id: r.customer_tax_class_id,
            customer_tax_class_code: r.customer_tax_class_code,
            customer_tax_class_name: r.customer_tax_class_name,
            country_code: r.country_code.trim().to_owned(),
            region_code: r.region_code,
            postcode_pattern: r.postcode_pattern,
            rate: format_tax_rate_4dp(r.rate),
            rate_display: format_rate_display_for_locale(r.rate, DEFAULT_DISPLAY_LOCALE),
            name: r.name,
            priority: r.priority,
            valid_from: r.valid_from,
            valid_to: r.valid_to,
            product_count: r.product_count,
            created_at: r.created_at,
        })
        .collect())
}

async fn load_tax_rule_view(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<TaxRuleView, GelyanError> {
    let row = sqlx::query!(
        r#"
        SELECT
            tr.id,
            tr.product_tax_class_id,
            ptc.code AS product_tax_class_code,
            ptc.name AS product_tax_class_name,
            tr.customer_tax_class_id,
            ctc.code AS customer_tax_class_code,
            ctc.name AS customer_tax_class_name,
            tr.country_code,
            tr.region_code,
            tr.postcode_pattern,
            tr.rate,
            tr.name,
            tr.priority,
            lower(tr.valid_period) AS "valid_from!",
            CASE WHEN upper_inf(tr.valid_period) THEN NULL ELSE upper(tr.valid_period) END AS "valid_to?",
            (
                SELECT COUNT(*)::bigint
                FROM products p
                WHERE p.tax_class_id = tr.product_tax_class_id
                  AND p.status <> 'archived'
            ) AS "product_count!",
            tr.created_at
        FROM tax_rules tr
        JOIN tax_classes ptc ON ptc.id = tr.product_tax_class_id
        JOIN tax_classes ctc ON ctc.id = tr.customer_tax_class_id
        WHERE tr.id = $1
        "#,
        id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(tax_db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("tax_rule {id}"),
    })?;

    Ok(TaxRuleView {
        id: row.id,
        product_tax_class_id: row.product_tax_class_id,
        product_tax_class_code: row.product_tax_class_code,
        product_tax_class_name: row.product_tax_class_name,
        customer_tax_class_id: row.customer_tax_class_id,
        customer_tax_class_code: row.customer_tax_class_code,
        customer_tax_class_name: row.customer_tax_class_name,
        country_code: row.country_code.trim().to_owned(),
        region_code: row.region_code,
        postcode_pattern: row.postcode_pattern,
        rate: format_tax_rate_4dp(row.rate),
        rate_display: format_rate_display_for_locale(row.rate, DEFAULT_DISPLAY_LOCALE),
        name: row.name,
        priority: row.priority,
        valid_from: row.valid_from,
        valid_to: row.valid_to,
        product_count: row.product_count,
        created_at: row.created_at,
    })
}

/// Create a new temporal EN 16931 `tax_rules` row (guarded by `WITHOUT OVERLAPS` & `ON DELETE RESTRICT`).
pub async fn create_tax_rule(
    pool: &PgPool,
    input: &CreateTaxRuleInput,
) -> Result<TaxRuleView, GelyanError> {
    let (country, region_code, postcode_pattern) = validate_tax_rule_fields(
        &input.country_code,
        &input.region_code,
        &input.postcode_pattern,
        input.rate,
        &input.name,
        input.valid_from,
        input.valid_to,
    )?;
    let rate = round_currency(input.rate, 4);

    let mut tx = pool.begin().await.map_err(tax_db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;

    // Verify class types and EN 16931 category compatibility before insert.
    let product_class = sqlx::query!(
        "SELECT class_type, vat_category_code FROM tax_classes WHERE id = $1",
        input.product_tax_class_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(tax_db_err)?
    .ok_or_else(|| GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: "unknown product_tax_class_id".to_owned(),
        fields: BTreeMap::from([(
            "product_tax_class_id".to_owned(),
            vec!["tax class does not exist".to_owned()],
        )]),
    })?;
    if product_class.class_type != "product" {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "product_tax_class_id must reference a product tax class".to_owned(),
            fields: BTreeMap::from([(
                "product_tax_class_id".to_owned(),
                vec!["must be of class_type 'product'".to_owned()],
            )]),
        });
    }
    let category = product_class.vat_category_code.as_deref().map(str::trim);
    if (rate > Decimal::ZERO && matches!(category, Some("E" | "Z")))
        || (rate == Decimal::ZERO && !matches!(category, Some("E" | "Z")))
    {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message:
                "tax rule rate is incompatible with product tax class EN 16931 vat_category_code"
                    .to_owned(),
            fields: BTreeMap::from([(
                "rate".to_owned(),
                vec![format!(
                    "rate {rate}% is incompatible with product tax class category {category:?}"
                )],
            )]),
        });
    }

    let customer_class = sqlx::query!(
        "SELECT class_type FROM tax_classes WHERE id = $1",
        input.customer_tax_class_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(tax_db_err)?
    .ok_or_else(|| GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: "unknown customer_tax_class_id".to_owned(),
        fields: BTreeMap::from([(
            "customer_tax_class_id".to_owned(),
            vec!["tax class does not exist".to_owned()],
        )]),
    })?;
    if customer_class.class_type != "customer" {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "customer_tax_class_id must reference a customer tax class".to_owned(),
            fields: BTreeMap::from([(
                "customer_tax_class_id".to_owned(),
                vec!["must be of class_type 'customer'".to_owned()],
            )]),
        });
    }

    let id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO tax_rules (
            product_tax_class_id,
            customer_tax_class_id,
            country_code,
            region_code,
            postcode_pattern,
            rate,
            name,
            priority,
            valid_period
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8,
            tstzrange($9, $10, '[)')
        )
        RETURNING id
        "#,
        input.product_tax_class_id,
        input.customer_tax_class_id,
        country,
        region_code,
        postcode_pattern,
        rate,
        input.name.trim(),
        input.priority,
        input.valid_from,
        input.valid_to,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_tax_rule_db_err)?;

    let view = load_tax_rule_view(&mut tx, id).await?;
    tx.commit().await.map_err(tax_db_err)?;
    Ok(view)
}

/// Update rate, label, priority, or validity period of an existing `tax_rules` row.
pub async fn update_tax_rule(
    pool: &PgPool,
    id: Uuid,
    input: &UpdateTaxRuleInput,
) -> Result<TaxRuleView, GelyanError> {
    let mut tx = pool.begin().await.map_err(tax_db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;

    let current = sqlx::query!(
        r#"
        SELECT
            tr.country_code,
            tr.region_code,
            tr.postcode_pattern,
            tr.rate,
            tr.name,
            tr.priority,
            lower(tr.valid_period) AS "valid_from!",
            CASE WHEN upper_inf(tr.valid_period) THEN NULL ELSE upper(tr.valid_period) END AS "valid_to?",
            ptc.vat_category_code
        FROM tax_rules tr
        JOIN tax_classes ptc ON ptc.id = tr.product_tax_class_id
        WHERE tr.id = $1
        FOR UPDATE OF tr
        "#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(tax_db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("tax_rule {id}"),
    })?;

    let new_rate = round_currency(input.rate.unwrap_or(current.rate), 4);
    let new_name = input
        .name
        .as_deref()
        .map(str::trim)
        .unwrap_or(current.name.as_str())
        .to_owned();
    let new_priority = input.priority.unwrap_or(current.priority);
    let new_valid_from = input.valid_from.unwrap_or(current.valid_from);
    let new_valid_to = match input.valid_to {
        Some(explicit) => explicit,
        None => current.valid_to,
    };

    let _ = validate_tax_rule_fields(
        current.country_code.trim(),
        current.region_code.trim(),
        current.postcode_pattern.trim(),
        new_rate,
        &new_name,
        new_valid_from,
        new_valid_to,
    )?;

    let category = current.vat_category_code.as_deref().map(str::trim);
    if (new_rate > Decimal::ZERO && matches!(category, Some("E" | "Z")))
        || (new_rate == Decimal::ZERO && !matches!(category, Some("E" | "Z")))
    {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message:
                "tax rule rate is incompatible with product tax class EN 16931 vat_category_code"
                    .to_owned(),
            fields: BTreeMap::from([(
                "rate".to_owned(),
                vec![format!(
                    "rate {new_rate}% is incompatible with product tax class category {category:?}"
                )],
            )]),
        });
    }

    sqlx::query!(
        r#"
        UPDATE tax_rules
        SET rate = $1,
            name = $2,
            priority = $3,
            valid_period = tstzrange($4, $5, '[)')
        WHERE id = $6
        "#,
        new_rate,
        new_name,
        new_priority,
        new_valid_from,
        new_valid_to,
        id,
    )
    .execute(&mut *tx)
    .await
    .map_err(map_tax_rule_db_err)?;

    let view = load_tax_rule_view(&mut tx, id).await?;
    tx.commit().await.map_err(tax_db_err)?;
    Ok(view)
}

/// Atomically schedule a future VAT rate change for an existing `tax_rules` row:
/// closes the current rule at `effective_from` 00:00:00 `Europe/Paris` (DST-safe via `jiff`)
/// and inserts the successor rule `[switch_at, NULL)` inside ONE PostgreSQL transaction.
///
/// Rejects past dates (`422`), invalid rates or EN 16931 category mismatches (`422`), and
/// dates falling inside or after an already-scheduled change (`409 tax_rule_overlap`, enforced
/// both explicitly and by PostgreSQL 18 `WITHOUT OVERLAPS`).
pub async fn schedule_tax_rate_change(
    pool: &PgPool,
    id: Uuid,
    input: &ScheduleTaxRateChangeInput,
) -> Result<ScheduledTaxRateChangeView, GelyanError> {
    let switch_at =
        parse_local_date_midnight_utc(&input.effective_from, "Europe/Paris").map_err(|_| {
            GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "effective_from must be a valid ISO calendar date (YYYY-MM-DD)".to_owned(),
                fields: BTreeMap::from([(
                    "effective_from".to_owned(),
                    vec!["must be a valid calendar date in YYYY-MM-DD format".to_owned()],
                )]),
            }
        })?;

    let new_rate = round_currency(input.new_rate, 4);
    if input.new_rate < Decimal::ZERO || new_rate >= Decimal::from(100) {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "tax rule validation failed".to_owned(),
            fields: BTreeMap::from([(
                "new_rate".to_owned(),
                vec!["must be between 0.0000 and 99.9999".to_owned()],
            )]),
        });
    }
    let mut tx = pool.begin().await.map_err(tax_db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;

    let current = sqlx::query!(
        r#"
        SELECT
            tr.product_tax_class_id,
            tr.customer_tax_class_id,
            tr.country_code,
            tr.region_code,
            tr.postcode_pattern,
            tr.priority,
            lower(tr.valid_period) AS "valid_from!",
            CASE WHEN upper_inf(tr.valid_period) THEN NULL ELSE upper(tr.valid_period) END AS "valid_to?",
            tr.name,
            tr.rate,
            ptc.vat_category_code
        FROM tax_rules tr
        JOIN tax_classes ptc ON ptc.id = tr.product_tax_class_id
        WHERE tr.id = $1
        FOR UPDATE OF tr
        "#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(tax_db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("tax_rule {id}"),
    })?;

    let tx_now: OffsetDateTime = sqlx::query_scalar!(r#"SELECT clock_timestamp() AS "now!""#)
        .fetch_one(&mut *tx)
        .await
        .map_err(tax_db_err)?;

    if switch_at <= tx_now {
        return Err(GelyanError::Validation {
            code: "effective_from_in_past".to_owned(),
            message: "effective_from must be a future date in Europe/Paris".to_owned(),
            fields: BTreeMap::from([(
                "effective_from".to_owned(),
                vec!["must be strictly in the future (Europe/Paris midnight)".to_owned()],
            )]),
        });
    }

    let category = current.vat_category_code.as_deref().map(str::trim);
    if (new_rate > Decimal::ZERO && matches!(category, Some("E" | "Z")))
        || (new_rate == Decimal::ZERO && !matches!(category, Some("E" | "Z")))
    {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message:
                "tax rule rate is incompatible with product tax class EN 16931 vat_category_code"
                    .to_owned(),
            fields: BTreeMap::from([(
                "new_rate".to_owned(),
                vec![format!(
                    "rate {new_rate}% is incompatible with product tax class category {category:?}"
                )],
            )]),
        });
    }

    if switch_at <= current.valid_from {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "effective_from must be strictly after the current rule's valid_from"
                .to_owned(),
            fields: BTreeMap::from([(
                "effective_from".to_owned(),
                vec!["must be strictly after the current rule start date".to_owned()],
            )]),
        });
    }

    if current.valid_to.is_some() {
        return Err(GelyanError::Conflict {
            code: "tax_rule_overlap".to_owned(),
            message: "this tax rule already has a scheduled end date".to_owned(),
        });
    }
    if new_rate == current.rate {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "the successor must change the VAT rate".to_owned(),
            fields: BTreeMap::from([(
                "new_rate".to_owned(),
                vec!["must differ from the current rate".to_owned()],
            )]),
        });
    }

    // 1. Close the current rule at `switch_at` (half-open `[valid_from, switch_at)`).
    sqlx::query!(
        r#"
        UPDATE tax_rules
        SET valid_period = tstzrange(lower(valid_period), $1, '[)')
        WHERE id = $2
        "#,
        switch_at,
        id,
    )
    .execute(&mut *tx)
    .await
    .map_err(map_tax_rule_db_err)?;

    // 2. Insert the successor rule `[switch_at, NULL)` in the same transaction;
    //    PostgreSQL 18 `WITHOUT OVERLAPS` rejects any overlap with a previously scheduled successor.
    let new_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO tax_rules (
            product_tax_class_id,
            customer_tax_class_id,
            country_code,
            region_code,
            postcode_pattern,
            rate,
            name,
            priority,
            valid_period
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8,
            tstzrange($9, NULL, '[)')
        )
        RETURNING id
        "#,
        current.product_tax_class_id,
        current.customer_tax_class_id,
        current.country_code.trim(),
        current.region_code.as_str(),
        current.postcode_pattern.as_str(),
        new_rate,
        current.name,
        current.priority,
        switch_at,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_tax_rule_db_err)?;

    let closed_rule = load_tax_rule_view(&mut tx, id).await?;
    let scheduled_rule = load_tax_rule_view(&mut tx, new_id).await?;
    tx.commit().await.map_err(tax_db_err)?;

    Ok(ScheduledTaxRateChangeView {
        closed_rule,
        scheduled_rule,
    })
}

/// Delete a `tax_rules` row by ID.
///
/// Refuses (`409 Conflict`, `last_active_tax_rule`) to delete the last currently active rule
/// covering a `(product_tax_class_id, customer_tax_class_id, country_code)` tuple so active
/// storefront checkouts are never broken abruptly (`m14`); admins should close `valid_to` via
/// `PATCH` instead.
///
/// Also refuses (`409 Conflict`, `tax_rule_continuity_gap`) to delete a contiguous scheduled
/// successor whose `valid_from` matches the `valid_to` of a predecessor in the exact same tax
/// zone `(product_tax_class_id, customer_tax_class_id, country_code, region_code, postcode_pattern)`,
/// because deleting it alone would leave the predecessor bounded and create a VAT coverage gap.
pub async fn delete_tax_rule(pool: &PgPool, id: Uuid) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(tax_db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    let target = sqlx::query!(
        r#"
        SELECT
            id,
            product_tax_class_id,
            customer_tax_class_id,
            country_code,
            region_code,
            postcode_pattern,
            lower(valid_period) AS "valid_from!",
            (valid_period @> now()) AS "is_currently_active!"
        FROM tax_rules
        WHERE id = $1
        FOR UPDATE
        "#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(tax_db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("tax_rule {id}"),
    })?;

    if target.is_currently_active {
        let other_active: i64 = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*)::bigint AS "count!"
            FROM tax_rules
            WHERE id <> $1
              AND product_tax_class_id = $2
              AND customer_tax_class_id = $3
              AND country_code = $4
              AND valid_period @> now()
            "#,
            id,
            target.product_tax_class_id,
            target.customer_tax_class_id,
            target.country_code,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(tax_db_err)?;

        if other_active == 0 {
            return Err(GelyanError::Conflict {
                code: "last_active_tax_rule".to_owned(),
                message: format!(
                    "cannot delete the last active tax rule for country '{}'; close its validity period via PATCH instead",
                    target.country_code.trim()
                ),
            });
        }
    }

    let contiguous_predecessor = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM tax_rules
        WHERE id <> $1
          AND product_tax_class_id = $2
          AND customer_tax_class_id = $3
          AND country_code = $4
          AND region_code = $5
          AND postcode_pattern = $6
          AND NOT upper_inf(valid_period)
          AND upper(valid_period) = $7
        FOR SHARE
        LIMIT 1
        "#,
        id,
        target.product_tax_class_id,
        target.customer_tax_class_id,
        target.country_code,
        target.region_code,
        target.postcode_pattern,
        target.valid_from,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(tax_db_err)?;

    if contiguous_predecessor.is_some() {
        return Err(GelyanError::Conflict {
            code: "tax_rule_continuity_gap".to_owned(),
            message: format!(
                "cannot delete scheduled successor tax rule for country '{}': deleting it would leave a continuity gap after its predecessor",
                target.country_code.trim()
            ),
        });
    }

    sqlx::query!("DELETE FROM tax_rules WHERE id = $1", id)
        .execute(&mut *tx)
        .await
        .map_err(tax_db_err)?;
    tx.commit().await.map_err(tax_db_err)?;
    Ok(())
}

/// Prospectively toggle a legal entity's Art. 293 B CGI VAT franchise (`is_vat_exempt` &
/// `vat_exemption_mention`). Existing historical orders retain their immutable snapshots.
pub async fn update_legal_entity_tax_regime(
    pool: &PgPool,
    legal_entity_id: Uuid,
    is_vat_exempt: bool,
    vat_exemption_mention: Option<&str>,
) -> Result<LegalEntityTaxRegimeView, GelyanError> {
    let cleaned_mention = vat_exemption_mention
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if is_vat_exempt && cleaned_mention.is_none() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message:
                "vat_exemption_mention is required when is_vat_exempt is true (Art. 293 B CGI)"
                    .to_owned(),
            fields: BTreeMap::from([(
                "vat_exemption_mention".to_owned(),
                vec!["must be non-empty when is_vat_exempt is true".to_owned()],
            )]),
        });
    }

    let row = sqlx::query!(
        r#"
        UPDATE legal_entities
        SET is_vat_exempt = $1,
            vat_exemption_mention = $2,
            updated_at = now()
        WHERE id = $3
        RETURNING id, code, legal_name, is_vat_exempt, vat_exemption_mention, updated_at
        "#,
        is_vat_exempt,
        cleaned_mention,
        legal_entity_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(tax_db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("legal_entity {legal_entity_id}"),
    })?;

    Ok(LegalEntityTaxRegimeView {
        id: row.id,
        code: row.code,
        legal_name: row.legal_name,
        is_vat_exempt: row.is_vat_exempt,
        vat_exemption_mention: row.vat_exemption_mention,
        updated_at: row.updated_at,
    })
}

fn tax_db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("tax database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use proptest::prelude::*;

    use super::*;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    fn fr_seller(policy: EuCrossBorderPricingPolicy) -> SellerTaxProfile {
        SellerTaxProfile {
            origin_country: "FR".to_owned(),
            origin_is_eu_vat_territory: true,
            is_vat_exempt: false,
            vat_exemption_mention: None,
            cross_border_policy: policy,
        }
    }

    fn standard_tax(rate: &str, name: &str) -> ResolvedTaxRate {
        ResolvedTaxRate {
            vat_category_code: VatCategoryCode::S,
            rate: dec(rate),
            name: name.to_owned(),
            exemption_reason_code: None,
            exemption_mention: None,
        }
    }

    #[test]
    fn territoriality_covers_monaco_ni_dom_and_excluded_postcodes() {
        assert_eq!(
            resolve_vat_territory("MC", "98000", true, true),
            VatTerritory::EuVatDomesticEquivalent {
                effective_country: "FR".to_owned()
            }
        );
        assert_eq!(
            resolve_vat_territory("GB", "BT1 1AA", true, false),
            VatTerritory::EuVatTerritory {
                effective_country: "XI".to_owned()
            }
        );
        assert_eq!(
            resolve_vat_territory("GB", "SW1A 1AA", true, false),
            VatTerritory::OutsideEuVat
        );
        assert_eq!(
            resolve_vat_territory("GP", "97100", true, false),
            VatTerritory::OutsideEuVat
        );
        assert_eq!(
            resolve_vat_territory("ES", "35001", true, true),
            VatTerritory::OutsideEuVat
        );
        assert_eq!(
            resolve_vat_territory("IT", "23041", true, true),
            VatTerritory::OutsideEuVat
        );
        assert_eq!(
            resolve_vat_territory("DE", "78266", true, true),
            VatTerritory::OutsideEuVat
        );
        assert_eq!(
            resolve_vat_territory("GR", "63086", true, true),
            VatTerritory::OutsideEuVat
        );
        assert_eq!(
            resolve_vat_territory("DE", "10115", true, true),
            VatTerritory::EuVatTerritory {
                effective_country: "DE".to_owned()
            }
        );
    }

    #[test]
    fn review_lot_c_dom_typed_as_france_campione_and_aland_are_outside_eu_vat() {
        // M4: a DOM/COM customer who picks "France" and types a 97xxx/98xxx postcode is exported.
        for postcode in [
            "97110", "97200", "97300", "97400", "97600", "97500", "97133", "97150", "98714",
            "98800", "986 00",
        ] {
            assert_eq!(
                resolve_vat_territory("FR", postcode, true, true),
                VatTerritory::OutsideEuVat,
                "FR {postcode}"
            );
        }
        // Monaco addressed through France and metropolitan / Corsican postcodes stay domestic.
        for postcode in ["98000", "75002", "20000", "69002"] {
            assert_eq!(
                resolve_vat_territory("FR", postcode, true, true),
                VatTerritory::EuVatTerritory {
                    effective_country: "FR".to_owned()
                },
                "FR {postcode}"
            );
        }
        // m13: Campione d'Italia is 22061; 22060 is another municipality of Como (inside EU VAT).
        assert_eq!(
            resolve_vat_territory("IT", "22061", true, true),
            VatTerritory::OutsideEuVat
        );
        assert_eq!(
            resolve_vat_territory("IT", "22060", true, true),
            VatTerritory::EuVatTerritory {
                effective_country: "IT".to_owned()
            }
        );
        // m13: Åland typed as Finland (22xxx, with or without the AX- prefix).
        for postcode in ["22100", "AX-22100", "ax 22410"] {
            assert_eq!(
                resolve_vat_territory("FI", postcode, true, true),
                VatTerritory::OutsideEuVat,
                "FI {postcode}"
            );
        }
        assert_eq!(
            resolve_vat_territory("FI", "00100", true, true),
            VatTerritory::EuVatTerritory {
                effective_country: "FI".to_owned()
            }
        );
        assert!(is_excluded_postal_zone("DE", "27498"));
        assert!(!is_excluded_postal_zone("DE", "10115"));
    }

    #[test]
    fn review_lot_c_exempt_lines_with_different_vatex_codes_get_separate_breakdowns() {
        let exempt = |reason: &str, mention: &str| ResolvedTaxRate {
            vat_category_code: VatCategoryCode::E,
            rate: Decimal::ZERO,
            name: format!("Exonéré {reason}"),
            exemption_reason_code: Some(reason.to_owned()),
            exemption_mention: Some(mention.to_owned()),
        };
        let line = |price: &str, tax: ResolvedTaxRate| CalculationLineInput {
            item_id: Uuid::now_v7(),
            qty: dec("1"),
            unit_price: dec(price),
            price_tax_included: true,
            origin_tax_rate: Decimal::ZERO,
            tax,
        };
        let out = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller: fr_seller(EuCrossBorderPricingPolicy::FixedGross),
            lines: vec![
                line(
                    "30.00",
                    exempt("VATEX-EU-132-1I", "Exonération art. 261-4-4° CGI"),
                ),
                line(
                    "20.00",
                    exempt("VATEX-EU-132-1F", "Exonération art. 261 C CGI"),
                ),
                line(
                    "10.00",
                    exempt("VATEX-EU-132-1I", "Exonération art. 261-4-4° CGI"),
                ),
            ],
            shipping: None,
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();

        let reasons: Vec<_> = out
            .tax_breakdown
            .iter()
            .map(|b| (b.exemption_reason_code.clone(), b.taxable_amount.clone()))
            .collect();
        assert_eq!(
            reasons,
            vec![
                (Some("VATEX-EU-132-1F".to_owned()), "20.00".to_owned()),
                (Some("VATEX-EU-132-1I".to_owned()), "40.00".to_owned()),
            ],
            "one EN 16931 BG-23 entry per exemption reason, sorted by reason"
        );
        assert_eq!(out.grand_total, dec("60.00"));
        assert_eq!(out.tax_amount, Decimal::ZERO);
    }

    #[test]
    fn vector_1_impossible_cent_9_99_ttc_20_percent() {
        let out = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller: fr_seller(EuCrossBorderPricingPolicy::FixedGross),
            lines: vec![CalculationLineInput {
                item_id: Uuid::now_v7(),
                qty: dec("1"),
                unit_price: dec("9.99"),
                price_tax_included: true,
                origin_tax_rate: dec("20"),
                tax: standard_tax("20", "FR TVA Standard 20%"),
            }],
            shipping: None,
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();

        assert_eq!(out.subtotal_excl_tax, dec("8.33"));
        assert_eq!(out.tax_amount, dec("1.66"));
        assert_eq!(out.grand_total, dec("9.99"));
        assert_eq!(out.lines[0].unit_price_excl_tax, dec("8.3250"));
    }

    #[test]
    fn vector_2_19_99_ttc_quantities_1_2_3() {
        let cases = [
            ("1", "16.66", "3.33", "19.99"),
            ("2", "33.32", "6.66", "39.98"),
            ("3", "49.98", "9.99", "59.97"),
        ];
        for (qty, exp_ht, exp_vat, exp_ttc) in cases {
            let out = calculate_cart_totals(&CartCalculationInput {
                currency: CurrencyCode::EUR,
                minor_units: 2,
                channel_tax_included: true,
                seller: fr_seller(EuCrossBorderPricingPolicy::FixedGross),
                lines: vec![CalculationLineInput {
                    item_id: Uuid::now_v7(),
                    qty: dec(qty),
                    unit_price: dec("19.99"),
                    price_tax_included: true,
                    origin_tax_rate: dec("20"),
                    tax: standard_tax("20", "FR TVA Standard 20%"),
                }],
                shipping: None,
                cart_discount_amount: Decimal::ZERO,
            })
            .unwrap();
            assert_eq!(out.subtotal_excl_tax, dec(exp_ht));
            assert_eq!(out.tax_amount, dec(exp_vat));
            assert_eq!(out.grand_total, dec(exp_ttc));
        }
    }

    #[test]
    fn vector_3_reduced_5_5_book() {
        let out = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller: fr_seller(EuCrossBorderPricingPolicy::FixedGross),
            lines: vec![CalculationLineInput {
                item_id: Uuid::now_v7(),
                qty: dec("2"),
                unit_price: dec("15.00"),
                price_tax_included: true,
                origin_tax_rate: dec("5.5"),
                tax: standard_tax("5.5", "FR TVA Réduite 5.5%"),
            }],
            shipping: None,
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();

        assert_eq!(out.subtotal_excl_tax, dec("28.44"));
        assert_eq!(out.tax_amount, dec("1.56"));
        assert_eq!(out.grand_total, dec("30.00"));
    }

    #[test]
    fn vector_4_mixed_basket_20_and_5_5_plus_shipping_plus_coupon() {
        let out = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller: fr_seller(EuCrossBorderPricingPolicy::FixedGross),
            lines: vec![
                CalculationLineInput {
                    item_id: Uuid::from_u128(1),
                    qty: dec("1"),
                    unit_price: dec("89.90"),
                    price_tax_included: true,
                    origin_tax_rate: dec("20"),
                    tax: standard_tax("20", "FR TVA Standard 20%"),
                },
                CalculationLineInput {
                    item_id: Uuid::from_u128(2),
                    qty: dec("1"),
                    unit_price: dec("29.90"),
                    price_tax_included: true,
                    origin_tax_rate: dec("20"),
                    tax: standard_tax("20", "FR TVA Standard 20%"),
                },
                CalculationLineInput {
                    item_id: Uuid::from_u128(3),
                    qty: dec("1"),
                    unit_price: dec("18.00"),
                    price_tax_included: true,
                    origin_tax_rate: dec("5.5"),
                    tax: standard_tax("5.5", "FR TVA Réduite 5.5%"),
                },
            ],
            shipping: Some(CalculationShippingInput {
                price: dec("6.90"),
                price_tax_included: true,
                discount: Decimal::ZERO,
                origin_tax_rate: dec("20"),
                tax: standard_tax("20", "FR TVA Standard 20%"),
            }),
            cart_discount_amount: dec("10.00"),
        })
        .unwrap();

        // Line discounts
        assert_eq!(out.lines[0].row_discount_amount, dec("6.52"));
        assert_eq!(out.lines[1].row_discount_amount, dec("2.17"));
        assert_eq!(out.lines[2].row_discount_amount, dec("1.31"));

        // Line totals
        assert_eq!(out.lines[0].row_total_excl_tax, dec("69.48"));
        assert_eq!(out.lines[0].row_tax_amount, dec("13.90"));
        assert_eq!(out.lines[0].row_total_incl_tax, dec("83.38"));

        assert_eq!(out.lines[1].row_total_excl_tax, dec("23.11"));
        assert_eq!(out.lines[1].row_tax_amount, dec("4.62"));
        assert_eq!(out.lines[1].row_total_incl_tax, dec("27.73"));

        assert_eq!(out.lines[2].row_total_excl_tax, dec("15.82"));
        assert_eq!(out.lines[2].row_tax_amount, dec("0.87"));
        assert_eq!(out.lines[2].row_total_incl_tax, dec("16.69"));

        // Document totals
        assert_eq!(out.subtotal_excl_tax, dec("108.41"));
        assert_eq!(out.subtotal_incl_tax, dec("127.80"));
        assert_eq!(out.discount_amount, dec("10.00"));
        assert_eq!(out.shipping_excl_tax, dec("5.75"));
        assert_eq!(out.shipping_tax_amount, dec("1.15"));
        assert_eq!(out.shipping_incl_tax, dec("6.90"));
        assert_eq!(out.tax_amount, dec("20.54"));
        assert_eq!(out.grand_total, dec("134.70"));

        // Breakdown sorted (S 20%, S 5.5%)
        assert_eq!(out.tax_breakdown.len(), 2);
        assert_eq!(out.tax_breakdown[0].rate, "20.0000");
        assert_eq!(out.tax_breakdown[0].taxable_amount, "98.34");
        assert_eq!(out.tax_breakdown[0].vat_amount, "19.67");
        assert_eq!(out.tax_breakdown[0].gross_total, "118.01");
        assert_eq!(out.tax_breakdown[1].rate, "5.5000");
        assert_eq!(out.tax_breakdown[1].taxable_amount, "15.82");
        assert_eq!(out.tax_breakdown[1].vat_amount, "0.87");
        assert_eq!(out.tax_breakdown[1].gross_total, "16.69");
    }

    #[test]
    fn vector_5_ht_mode_deterministic_tie_breaking() {
        let out = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: false,
            seller: fr_seller(EuCrossBorderPricingPolicy::FixedNet),
            lines: vec![
                CalculationLineInput {
                    item_id: Uuid::from_u128(10),
                    qty: dec("1"),
                    unit_price: dec("10.01"),
                    price_tax_included: false,
                    origin_tax_rate: dec("20"),
                    tax: standard_tax("20", "FR TVA Standard 20%"),
                },
                CalculationLineInput {
                    item_id: Uuid::from_u128(20),
                    qty: dec("1"),
                    unit_price: dec("10.01"),
                    price_tax_included: false,
                    origin_tax_rate: dec("20"),
                    tax: standard_tax("20", "FR TVA Standard 20%"),
                },
                CalculationLineInput {
                    item_id: Uuid::from_u128(30),
                    qty: dec("1"),
                    unit_price: dec("10.01"),
                    price_tax_included: false,
                    origin_tax_rate: dec("20"),
                    tax: standard_tax("20", "FR TVA Standard 20%"),
                },
            ],
            shipping: None,
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();

        assert_eq!(out.lines[0].row_tax_amount, dec("2.01"));
        assert_eq!(out.lines[1].row_tax_amount, dec("2.00"));
        assert_eq!(out.lines[2].row_tax_amount, dec("2.00"));
        assert_eq!(out.subtotal_excl_tax, dec("30.03"));
        assert_eq!(out.tax_amount, dec("6.01"));
        assert_eq!(out.grand_total, dec("36.04"));
    }

    #[test]
    fn vector_6_art_293_b_micro_enterprise_exemption() {
        let seller = SellerTaxProfile {
            origin_country: "FR".to_owned(),
            origin_is_eu_vat_territory: true,
            is_vat_exempt: true,
            vat_exemption_mention: Some("TVA non applicable, art. 293 B du CGI".to_owned()),
            cross_border_policy: EuCrossBorderPricingPolicy::FixedGross,
        };
        let exempt_tax = resolve_tax_rate_with_short_circuits(
            &seller,
            &VatTerritory::EuVatTerritory {
                effective_country: "FR".to_owned(),
            },
            false,
            None,
        )
        .unwrap();

        let out = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller,
            lines: vec![CalculationLineInput {
                item_id: Uuid::from_u128(1),
                qty: dec("1"),
                unit_price: dec("89.90"),
                price_tax_included: true,
                origin_tax_rate: dec("20"),
                tax: exempt_tax.clone(),
            }],
            shipping: Some(CalculationShippingInput {
                price: dec("6.90"),
                price_tax_included: true,
                discount: Decimal::ZERO,
                origin_tax_rate: dec("20"),
                tax: exempt_tax,
            }),
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();

        assert_eq!(out.subtotal_excl_tax, dec("89.90"));
        assert_eq!(out.subtotal_incl_tax, dec("89.90"));
        assert_eq!(out.shipping_excl_tax, dec("6.90"));
        assert_eq!(out.shipping_incl_tax, dec("6.90"));
        assert_eq!(out.tax_amount, dec("0.00"));
        assert_eq!(out.grand_total, dec("96.80"));
        assert_eq!(out.tax_breakdown.len(), 1);
        assert_eq!(out.tax_breakdown[0].vat_category_code, VatCategoryCode::E);
        assert_eq!(
            out.tax_breakdown[0].exemption_reason_code.as_deref(),
            Some(VATEX_FR_FRANCHISE)
        );
        assert_eq!(
            out.tax_breakdown[0].exemption_mention.as_deref(),
            Some("TVA non applicable, art. 293 B du CGI")
        );
    }

    #[test]
    fn vector_7_french_dom_export_strips_origin_vat() {
        let seller = fr_seller(EuCrossBorderPricingPolicy::FixedGross);
        let dest = resolve_vat_territory("GP", "97100", true, false);
        let export_tax = resolve_tax_rate_with_short_circuits(&seller, &dest, false, None).unwrap();
        assert_eq!(export_tax.vat_category_code, VatCategoryCode::G);

        let out = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller,
            lines: vec![
                CalculationLineInput {
                    item_id: Uuid::from_u128(1),
                    qty: dec("1"),
                    unit_price: dec("120.00"),
                    price_tax_included: true,
                    origin_tax_rate: dec("20"),
                    tax: export_tax.clone(),
                },
                CalculationLineInput {
                    item_id: Uuid::from_u128(2),
                    qty: dec("1"),
                    unit_price: dec("21.10"),
                    price_tax_included: true,
                    origin_tax_rate: dec("5.5"),
                    tax: export_tax.clone(),
                },
            ],
            shipping: Some(CalculationShippingInput {
                price: dec("12.00"),
                price_tax_included: true,
                discount: Decimal::ZERO,
                origin_tax_rate: dec("20"),
                tax: export_tax,
            }),
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();

        assert_eq!(out.subtotal_excl_tax, dec("120.00"));
        assert_eq!(out.shipping_excl_tax, dec("10.00"));
        assert_eq!(out.tax_amount, dec("0.00"));
        assert_eq!(out.grand_total, dec("130.00"));
        assert_eq!(out.tax_breakdown[0].vat_category_code, VatCategoryCode::G);
    }

    #[test]
    fn vector_8_eu_oss_fixed_gross_vs_fixed_net() {
        // FixedGross: DE 19% -> B=100.84, V=19.16, T=120.00
        let out_de_gross = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller: fr_seller(EuCrossBorderPricingPolicy::FixedGross),
            lines: vec![CalculationLineInput {
                item_id: Uuid::from_u128(1),
                qty: dec("1"),
                unit_price: dec("120.00"),
                price_tax_included: true,
                origin_tax_rate: dec("20"),
                tax: standard_tax("19", "DE MwSt 19%"),
            }],
            shipping: None,
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();
        assert_eq!(out_de_gross.subtotal_excl_tax, dec("100.84"));
        assert_eq!(out_de_gross.tax_amount, dec("19.16"));
        assert_eq!(out_de_gross.grand_total, dec("120.00"));

        // FixedGross: BE 21% -> B=99.17, V=20.83, T=120.00
        let out_be_gross = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller: fr_seller(EuCrossBorderPricingPolicy::FixedGross),
            lines: vec![CalculationLineInput {
                item_id: Uuid::from_u128(1),
                qty: dec("1"),
                unit_price: dec("120.00"),
                price_tax_included: true,
                origin_tax_rate: dec("20"),
                tax: standard_tax("21", "BE TVA 21%"),
            }],
            shipping: None,
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();
        assert_eq!(out_be_gross.subtotal_excl_tax, dec("99.17"));
        assert_eq!(out_be_gross.tax_amount, dec("20.83"));
        assert_eq!(out_be_gross.grand_total, dec("120.00"));

        // FixedNet: DE 19% -> B=100.00, V=19.00, T=119.00; BE 21% -> B=100.00, V=21.00, T=121.00
        let out_de_net = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller: fr_seller(EuCrossBorderPricingPolicy::FixedNet),
            lines: vec![CalculationLineInput {
                item_id: Uuid::from_u128(1),
                qty: dec("1"),
                unit_price: dec("120.00"),
                price_tax_included: true,
                origin_tax_rate: dec("20"),
                tax: standard_tax("19", "DE MwSt 19%"),
            }],
            shipping: None,
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();
        assert_eq!(out_de_net.subtotal_excl_tax, dec("100.00"));
        assert_eq!(out_de_net.tax_amount, dec("19.00"));
        assert_eq!(out_de_net.grand_total, dec("119.00"));

        let out_be_net = calculate_cart_totals(&CartCalculationInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            channel_tax_included: true,
            seller: fr_seller(EuCrossBorderPricingPolicy::FixedNet),
            lines: vec![CalculationLineInput {
                item_id: Uuid::from_u128(1),
                qty: dec("1"),
                unit_price: dec("120.00"),
                price_tax_included: true,
                origin_tax_rate: dec("20"),
                tax: standard_tax("21", "BE TVA 21%"),
            }],
            shipping: None,
            cart_discount_amount: Decimal::ZERO,
        })
        .unwrap();
        assert_eq!(out_be_net.subtotal_excl_tax, dec("100.00"));
        assert_eq!(out_be_net.tax_amount, dec("21.00"));
        assert_eq!(out_be_net.grand_total, dec("121.00"));
    }

    proptest! {
        #[test]
        fn prop_en16931_exact_and_bounded_invariants(
            channel_ttc in any::<bool>(),
            line_specs in prop::collection::vec((1_i64..=50_000_i64, 1_i64..=10_i64, prop::sample::select(vec![2000_i64, 1000, 550, 210])), 1..=8),
            shipping_cents in 0_i64..=2_500_i64,
            discount_cents in 0_i64..=10_000_i64,
        ) {
            let lines: Vec<CalculationLineInput> = line_specs.iter().enumerate().map(|(i, &(price_c, qty, rate_bp))| {
                let rate = Decimal::new(rate_bp, 2);
                CalculationLineInput {
                    item_id: Uuid::from_u128(i as u128 + 1),
                    qty: Decimal::from(qty),
                    unit_price: Decimal::new(price_c, 2),
                    price_tax_included: channel_ttc,
                    origin_tax_rate: rate,
                    tax: ResolvedTaxRate {
                        vat_category_code: VatCategoryCode::S,
                        rate,
                        name: format!("VAT {rate}%"),
                        exemption_reason_code: None,
                        exemption_mention: None,
                    },
                }
            }).collect();

            let shipping = if shipping_cents > 0 {
                Some(CalculationShippingInput {
                    price: Decimal::new(shipping_cents, 2),
                    price_tax_included: channel_ttc,
                    discount: Decimal::ZERO,
                    origin_tax_rate: dec("20"),
                    tax: standard_tax("20", "FR TVA Standard 20%"),
                })
            } else {
                None
            };

            let raw_merch: Decimal = lines.iter().map(|l| round_currency(l.unit_price * l.qty, 2)).sum();
            let requested_disc = Decimal::new(discount_cents, 2);

            let out = calculate_cart_totals(&CartCalculationInput {
                currency: CurrencyCode::EUR,
                minor_units: 2,
                channel_tax_included: channel_ttc,
                seller: fr_seller(EuCrossBorderPricingPolicy::FixedGross),
                lines,
                shipping,
                cart_discount_amount: requested_disc,
            }).unwrap();

            // Exact conservation invariants (§3.3)
            let sum_excl: Decimal = out.lines.iter().map(|l| l.row_total_excl_tax).sum();
            let sum_incl: Decimal = out.lines.iter().map(|l| l.row_total_incl_tax).sum();
            let sum_line_tax: Decimal = out.lines.iter().map(|l| l.row_tax_amount).sum();
            let sum_disc: Decimal = out.lines.iter().map(|l| l.row_discount_amount).sum();

            for line in &out.lines {
                prop_assert_eq!(line.row_total_excl_tax + line.row_tax_amount, line.row_total_incl_tax);
            }
            prop_assert_eq!(out.shipping_excl_tax + out.shipping_tax_amount, out.shipping_incl_tax);
            prop_assert_eq!(out.subtotal_excl_tax, sum_excl);
            prop_assert_eq!(out.subtotal_incl_tax, sum_incl);
            prop_assert_eq!(out.tax_amount, sum_line_tax + out.shipping_tax_amount);
            prop_assert_eq!(out.grand_total, out.subtotal_excl_tax + out.shipping_excl_tax + out.tax_amount);
            prop_assert_eq!(out.grand_total, out.subtotal_incl_tax + out.shipping_incl_tax);
            prop_assert_eq!(sum_disc, requested_disc.min(raw_merch));
            prop_assert_eq!(out.discount_amount, sum_disc);

            if channel_ttc {
                let ship_g = Decimal::new(shipping_cents, 2);
                prop_assert_eq!(out.grand_total, raw_merch - sum_disc + ship_g);
            }

            // Per-group exact sum & forward-check tolerance
            let mut sum_group_vat = Decimal::ZERO;
            for entry in &out.tax_breakdown {
                let b = Decimal::from_str(&entry.taxable_amount).unwrap();
                let v = Decimal::from_str(&entry.vat_amount).unwrap();
                let t = Decimal::from_str(&entry.gross_total).unwrap();
                let r = Decimal::from_str(&entry.rate).unwrap() / Decimal::from(100);
                prop_assert_eq!(b + v, t);
                sum_group_vat += v;

                let forward_vat = round_currency(b * r, 2);
                if channel_ttc {
                    prop_assert!((v - forward_vat).abs() <= dec("0.01"));
                } else {
                    prop_assert_eq!(v, forward_vat);
                }
            }
            prop_assert_eq!(sum_group_vat, out.tax_amount);
        }

        #[test]
        fn prop_art_293_b_exemption_invariants_across_random_baskets(
            channel_ttc in any::<bool>(),
            line_specs in prop::collection::vec((1_i64..=50_000_i64, 1_i64..=10_i64), 1..=8),
            shipping_cents in 0_i64..=2_500_i64,
            discount_cents in 0_i64..=10_000_i64,
        ) {
            let seller = SellerTaxProfile {
                origin_country: "FR".to_owned(),
                origin_is_eu_vat_territory: true,
                is_vat_exempt: true,
                vat_exemption_mention: Some("TVA non applicable, art. 293 B du CGI".to_owned()),
                cross_border_policy: EuCrossBorderPricingPolicy::FixedGross,
            };
            let exempt_tax = resolve_tax_rate_with_short_circuits(
                &seller,
                &VatTerritory::EuVatTerritory {
                    effective_country: "FR".to_owned(),
                },
                false,
                None,
            ).unwrap();

            let lines: Vec<CalculationLineInput> = line_specs.iter().enumerate().map(|(i, &(price_c, qty))| {
                CalculationLineInput {
                    item_id: Uuid::from_u128(i as u128 + 100),
                    qty: Decimal::from(qty),
                    unit_price: Decimal::new(price_c, 2),
                    price_tax_included: channel_ttc,
                    origin_tax_rate: Decimal::ZERO,
                    tax: exempt_tax.clone(),
                }
            }).collect();

            let shipping = if shipping_cents > 0 {
                Some(CalculationShippingInput {
                    price: Decimal::new(shipping_cents, 2),
                    price_tax_included: channel_ttc,
                    discount: Decimal::ZERO,
                    origin_tax_rate: Decimal::ZERO,
                    tax: exempt_tax,
                })
            } else {
                None
            };

            let raw_merch: Decimal = lines.iter().map(|l| round_currency(l.unit_price * l.qty, 2)).sum();
            let requested_disc = Decimal::new(discount_cents, 2);

            let out = calculate_cart_totals(&CartCalculationInput {
                currency: CurrencyCode::EUR,
                minor_units: 2,
                channel_tax_included: channel_ttc,
                seller,
                lines,
                shipping,
                cart_discount_amount: requested_disc,
            }).unwrap();

            prop_assert_eq!(out.tax_amount, dec("0.00"));
            prop_assert_eq!(out.subtotal_excl_tax, out.subtotal_incl_tax);
            prop_assert_eq!(out.shipping_excl_tax, out.shipping_incl_tax);
            prop_assert_eq!(out.shipping_tax_amount, dec("0.00"));
            prop_assert_eq!(out.grand_total, raw_merch - requested_disc.min(raw_merch) + Decimal::new(shipping_cents, 2));
            for line in &out.lines {
                prop_assert_eq!(line.row_tax_amount, dec("0.00"));
                prop_assert_eq!(line.row_total_excl_tax, line.row_total_incl_tax);
                prop_assert_eq!(line.vat_category_code, VatCategoryCode::E);
            }
            if out.grand_total > Decimal::ZERO {
                prop_assert_eq!(out.tax_breakdown.len(), 1);
                prop_assert_eq!(out.tax_breakdown[0].vat_category_code, VatCategoryCode::E);
                prop_assert_eq!(out.tax_breakdown[0].exemption_reason_code.as_deref(), Some(VATEX_FR_FRANCHISE));
                prop_assert_eq!(out.tax_breakdown[0].vat_amount.as_str(), "0.00");
            }
        }

        #[test]
        fn prop_eu_oss_fixed_gross_vs_fixed_net_invariants(
            fixed_net in any::<bool>(),
            origin_rate_bp in prop::sample::select(vec![2000_i64, 1000, 550]),
            dest_rate_bp in prop::sample::select(vec![1700_i64, 1900, 2000, 2100, 2200, 2500, 2700]),
            line_specs in prop::collection::vec((100_i64..=30_000_i64, 1_i64..=5_i64), 1..=5),
        ) {
            let policy = if fixed_net {
                EuCrossBorderPricingPolicy::FixedNet
            } else {
                EuCrossBorderPricingPolicy::FixedGross
            };
            let origin_rate = Decimal::new(origin_rate_bp, 2);
            let dest_rate = Decimal::new(dest_rate_bp, 2);

            let lines: Vec<CalculationLineInput> = line_specs.iter().enumerate().map(|(i, &(price_c, qty))| {
                CalculationLineInput {
                    item_id: Uuid::from_u128(i as u128 + 200),
                    qty: Decimal::from(qty),
                    unit_price: Decimal::new(price_c, 2),
                    price_tax_included: true,
                    origin_tax_rate: origin_rate,
                    tax: ResolvedTaxRate {
                        vat_category_code: VatCategoryCode::S,
                        rate: dest_rate,
                        name: format!("EU OSS {dest_rate}%"),
                        exemption_reason_code: None,
                        exemption_mention: None,
                    },
                }
            }).collect();

            let raw_advertised: Decimal = lines.iter().map(|l| round_currency(l.unit_price * l.qty, 2)).sum();

            let out = calculate_cart_totals(&CartCalculationInput {
                currency: CurrencyCode::EUR,
                minor_units: 2,
                channel_tax_included: true,
                seller: fr_seller(policy),
                lines,
                shipping: None,
                cart_discount_amount: Decimal::ZERO,
            }).unwrap();

            prop_assert_eq!(out.subtotal_excl_tax + out.tax_amount, out.grand_total);
            prop_assert_eq!(out.tax_breakdown.len(), 1);
            let entry = &out.tax_breakdown[0];
            let b = Decimal::from_str(&entry.taxable_amount).unwrap();
            let v = Decimal::from_str(&entry.vat_amount).unwrap();
            let t = Decimal::from_str(&entry.gross_total).unwrap();
            prop_assert_eq!(b + v, t);
            prop_assert!((v - round_currency(b * (dest_rate / Decimal::from(100)), 2)).abs() <= dec("0.01"));

            if !fixed_net {
                prop_assert_eq!(out.grand_total, raw_advertised);
            }
        }
    }

    #[test]
    fn postcode_pattern_matching_ranks_exact_above_prefix_above_wildcard() {
        assert_eq!(postcode_matches_pattern("75001", ""), Some(0));
        assert!(postcode_matches_pattern("75001", "75*").unwrap() > 0);
        assert!(
            postcode_matches_pattern("75001", "750*").unwrap()
                > postcode_matches_pattern("75001", "75*").unwrap()
        );
        assert!(
            postcode_matches_pattern("75001", "75001").unwrap()
                > postcode_matches_pattern("75001", "750*").unwrap()
        );
        assert_eq!(postcode_matches_pattern("69001", "75*"), None);
        assert_eq!(postcode_matches_pattern("", "75*"), None);
        assert!(postcode_matches_pattern("BT1 1AA", "BT*").is_some());
    }

    /// P14I-066: the database decides whether one unit reaches a threshold with the price the cart
    /// charges, to the last cent: same prices on both tax bases, kept, exported or converted.
    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn sql_unit_amount_matches_the_cart(pool: sqlx::PgPool) {
        let rates = ["0", "5.5", "10", "20", "21", "25.5", "26"].map(dec);
        let mut rows = Vec::new();
        for cents in (1_i64..=2_000).chain([9_999, 10_000, 10_005, 123_457]) {
            let origin = rates[usize::try_from(cents % 7).unwrap()];
            let applied = rates[usize::try_from(cents / 7 % 7).unwrap()];
            for included in [true, false] {
                let price = Decimal::new(cents, 2);
                let seller = fr_seller(EuCrossBorderPricingPolicy::FixedNet);
                let tax = ResolvedTaxRate {
                    vat_category_code: if applied.is_zero() {
                        VatCategoryCode::G
                    } else {
                        VatCategoryCode::S
                    },
                    rate: applied,
                    name: String::new(),
                    exemption_reason_code: None,
                    exemption_mention: None,
                };
                let paid = round_currency(
                    effective_unit_price(price, included, true, origin, &tax, &seller, 2),
                    2,
                );
                rows.push((price, included, origin, applied, paid));
            }
        }
        let differing: Vec<(Decimal, bool, Decimal, Decimal, Decimal, Decimal)> = sqlx::query_as(
            "SELECT price, included, origin, applied, paid,
                    cart_offer_unit_amount(price, included, TRUE, origin, applied, 2::smallint)
             FROM unnest($1::numeric[], $2::boolean[], $3::numeric[], $4::numeric[], $5::numeric[])
                  AS r(price, included, origin, applied, paid)
             WHERE cart_offer_unit_amount(price, included, TRUE, origin, applied, 2::smallint)
                   IS DISTINCT FROM paid",
        )
        .bind(rows.iter().map(|r| r.0).collect::<Vec<_>>())
        .bind(rows.iter().map(|r| r.1).collect::<Vec<_>>())
        .bind(rows.iter().map(|r| r.2).collect::<Vec<_>>())
        .bind(rows.iter().map(|r| r.3).collect::<Vec<_>>())
        .bind(rows.iter().map(|r| r.4).collect::<Vec<_>>())
        .fetch_all(&pool)
        .await
        .unwrap();
        assert!(differing.is_empty(), "{differing:?}");
    }

    /// Small deterministic generator: a failure names its seed.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(self.0 >> 33).unwrap() % sides
        }

        fn pick<'v, T>(&mut self, values: &'v [T]) -> &'v T {
            &values[self.roll(values.len())]
        }
    }

    /// P14I-076, P14I-078, P14I-079: on random rates, the resolution the database shares with the
    /// class of an offer and the price history is the one of the cart. Every rate it returns is the
    /// one the cart finds at its example address and instant, and every address of a sample finds
    /// its rate among those returned, in the same VAT territory.
    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn sql_effective_rates_match_the_cart(pool: sqlx::PgPool) {
        type Effective = (String, Option<bool>, String, bool, Decimal, Vec<(i64, i64)>);
        type Row = (
            String,
            Option<bool>,
            String,
            bool,
            Decimal,
            Vec<i64>,
            Vec<i64>,
        );
        crate::seed::seed_baseline(&pool).await.expect("seed");
        let countries: [(&str, &[&str], &[&str]); 4] = [
            (
                "FR",
                &[
                    "", "7*", "75*", "750*", "75011", "751*", "9*", "97*", "98*", "980*", "98000",
                    "980 0*", "20*", "2-0*", "ABC*",
                ],
                &[
                    "75011", "75012", "75100", "97100", "98000", "98001", "98800", "20000", "69001",
                ],
            ),
            (
                "FI",
                &["", "2*", "22*", "221*", "22100", "AX*", "00100"],
                &["22100", "22150", "AX22100", "21000", "00100"],
            ),
            (
                "DE",
                &["", "2*", "27498", "2749*", "78266"],
                &["27498", "27499", "78266", "10115", "20000"],
            ),
            (
                "XI",
                &["", "BT*", "BT1*", "BT11AA"],
                &["BT11AA", "BT12AA", "BT99ZZ", "BT2"],
            ),
        ];
        let regions = ["", "", "", "NORD", "SUD"];
        let day = |n: usize| {
            OffsetDateTime::from_unix_timestamp(1_800_000_000 + i64::try_from(n).unwrap() * 86_400)
                .unwrap()
        };
        let class: Uuid =
            sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
                .fetch_one(&pool)
                .await
                .unwrap();
        for seed in 1..=60 {
            let mut dice = Dice(seed);
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("SELECT cart_offer_take_guard(NULL)")
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query("DELETE FROM tax_rules")
                .execute(&mut *tx)
                .await
                .unwrap();
            for index in 0..=dice.roll(9) {
                let (country, patterns, _) = dice.pick(&countries);
                let from = dice.roll(6);
                sqlx::query(
                    "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id,
                         country_code, region_code, postcode_pattern, rate, name, priority,
                         valid_period)
                     SELECT $1, id, $2, $3, $4, $5, 'test', $6, tstzrange($7, $8, '[)')
                     FROM tax_classes WHERE code = 'customer_retail'
                     ON CONFLICT DO NOTHING",
                )
                .bind(class)
                .bind(country)
                .bind(dice.pick(&regions))
                .bind(dice.pick(patterns))
                // Every rate is another one, and some have no usable category.
                .bind(if dice.roll(8) == 0 {
                    Decimal::ZERO
                } else {
                    Decimal::from(5 + index)
                })
                .bind(i32::try_from(dice.roll(3)).unwrap())
                .bind(day(from))
                .bind((dice.roll(3) > 0).then(|| day(from + 1 + dice.roll(4))))
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            let rows: Vec<Row> = sqlx::query_as(
                "SELECT country, local, area, apart, rate,
                        ARRAY(SELECT extract(epoch FROM lower(d))::bigint FROM unnest(during) d
                              ORDER BY lower(d)),
                        ARRAY(SELECT COALESCE(extract(epoch FROM upper(d))::bigint, 9999999999)
                              FROM unnest(during) d ORDER BY lower(d))
                 FROM tax_effective_rates(NULL)",
            )
            .fetch_all(&mut *tx)
            .await
            .unwrap();
            let rates: Vec<Effective> = rows
                .into_iter()
                .map(|(country, local, area, apart, rate, from, to)| {
                    (
                        country,
                        local,
                        area,
                        apart,
                        rate,
                        from.into_iter().zip(to).collect(),
                    )
                })
                .collect();
            let holds = |during: &[(i64, i64)], at: OffsetDateTime| {
                during
                    .iter()
                    .any(|(from, to)| (*from..*to).contains(&at.unix_timestamp()))
            };
            let cart = async |tx: &mut Transaction<'_, Postgres>,
                              country: &str,
                              region: &str,
                              postcode: &str,
                              at: OffsetDateTime| {
                lookup_tax_rule_at_tx(
                    tx,
                    class,
                    "customer_retail",
                    country,
                    region,
                    postcode,
                    Some(at),
                )
                .await
                .unwrap()
                .map(|found| found.rate)
                .filter(|rate| !rate.is_zero())
            };
            for step in 0..=11 {
                let at = day(step);
                for (country, local, area, apart, rate, during) in &rates {
                    let (region, postcode) = area.split_once('/').unwrap();
                    if holds(during, at) {
                        assert_eq!(
                            cart(&mut tx, country, region, postcode, at).await,
                            Some(*rate),
                            "seed {seed}, {country} {area}, day {step}"
                        );
                    }
                    if *local == Some(true) {
                        assert_eq!(is_excluded_postal_zone(country, postcode), *apart, "{area}");
                    }
                }
                for (country, _, postcodes) in &countries {
                    for postcode in *postcodes {
                        for (region, own) in
                            [("", true), ("NORD", true), ("AUTRE", true), ("", false)]
                        {
                            let postcode = if own { *postcode } else { "" };
                            let apart = own && is_excluded_postal_zone(country, postcode);
                            let expected = cart(&mut tx, country, region, postcode, at).await;
                            let regional = rates
                                .iter()
                                .any(|(c, local, ..)| c == country && local.is_some());
                            let found: Vec<Decimal> = rates
                                .iter()
                                .filter(|(c, local, _, zone, _, during)| {
                                    c == country
                                        && *local != Some(!own)
                                        && (!regional || *zone == apart)
                                        && holds(during, at)
                                })
                                .map(|(.., rate, _)| *rate)
                                .collect();
                            if let Some(expected) = expected {
                                assert!(
                                    found.contains(&expected),
                                    "seed {seed}, {country} {region}/{postcode}, day {step}: \
                                     {expected} not in {found:?}"
                                );
                            }
                        }
                    }
                }
            }
            tx.rollback().await.unwrap();
        }
    }
}
