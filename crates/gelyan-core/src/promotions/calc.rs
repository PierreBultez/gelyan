//! Single authoritative cart price rule & coupon calculation engine
//! (`docs/specs/cart-price-rules-and-coupons.md §3 & §4`, layered on `vat-and-rounding.md §7.1`).
//!
//! Used identically by cart recalculation, `PlaceOrder` Phase 1, and Admin simulation.
//! There MUST NEVER exist a second discount calculation path anywhere in Gelyan.

use std::collections::{BTreeMap, BTreeSet};

use gelyan_types::{CurrencyCode, GelyanError, Money, round_currency};
use rust_decimal::Decimal;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::tax::{AllocationEntry, allocate_largest_remainder};

use super::types::{
    AnnouncedQualification, Announcement, AppliedRuleSnapshot, CartCouponStatus,
    CouponNotApplicableReason, OfferClass, RuleAction, RuleConditions, RuleLineReference,
    RuleLineShare,
};

/// French explanation of the class of a rule, shown to the merchant (`cart-announced-reductions.md`
/// §1).
#[must_use]
pub fn explain_announced_qualification(class: OfferClass) -> AnnouncedQualification {
    let (reason_code, explanation_fr) = match class {
        OfferClass::Announced => (
            "announced_public_reduction",
            "Réduction de prix annoncée (art. L112-1-1) : la remise est calculée sur le prix le plus bas pratiqué pendant les 30 jours qui précèdent le lancement, et jamais sur un prix plus élevé que le prix courant. Ce prix de référence est figé pour toute la campagne.",
        ),
        OfferClass::Personal => (
            "personal_offer",
            "Offre personnelle : chaque code à usage unique est remis à un client choisi. La remise est calculée sur le prix courant.",
        ),
        OfferClass::Basket | OfferClass::Shipping => (
            "cart_or_shipping_action",
            "Remise sur le panier entier ou livraison offerte : elle ne concerne pas le prix d’un article et se calcule directement.",
        ),
        OfferClass::Conditional => (
            "conditional_offer",
            "Offre conditionnelle : un seul article ne suffit jamais pour en profiter. La remise est calculée sur le prix courant.",
        ),
    };
    AnnouncedQualification {
        is_announced: class == OfferClass::Announced,
        reason_code: reason_code.to_owned(),
        explanation_fr: explanation_fr.to_owned(),
    }
}

/// Resolved catalog line passed into [`evaluate_cart_promotions`].
#[derive(Debug, Clone)]
pub struct PromotionLineInput {
    pub item_id: Uuid,
    pub product_id: Uuid,
    pub sku: String,
    pub qty: Decimal,
    /// Effective unit price in channel mode (same basis as `tax::effective_unit_price`).
    pub eff_unit_price: Decimal,
    /// Raw pre-cart-discount line total (`round_currency(eff_unit_price * qty, minor_units)`).
    pub raw_line_total: Decimal,
    /// Whether the line currently uses an active `product_promotions` price (`§2`).
    pub is_on_sale: bool,
    /// Category IDs assigned to this product (or its configurable parent), including all ancestor IDs.
    pub category_ids: BTreeSet<Uuid>,
    /// Product/variant attribute option codes keyed by `attribute_code` (lowercased/trimmed).
    pub attribute_options: BTreeMap<String, Vec<String>>,
    /// Prior prices of this line by announced rule (P1.4i). A rule without an entry is blocked for
    /// this product: it neither discounts the line nor blocks another rule.
    pub references: BTreeMap<Uuid, LineReference>,
}

/// Prior price of one line under one announced rule (`cart-announced-reductions.md §3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineReference {
    /// Frozen when the offer first became accessible.
    Frozen {
        launch_id: Uuid,
        unit_amount: Decimal,
    },
    /// The price history is behind: retry shortly.
    Pending,
    /// The prior price depends on a delivery country that is not known yet.
    PendingDestination,
    /// The offer cannot be announced on this product for now.
    Blocked,
}

/// Candidate rule ready for pure calculation.
#[derive(Debug, Clone)]
pub struct PromotionRuleInput {
    pub rule_id: Uuid,
    pub label: String,
    pub priority: i32,
    pub created_at: OffsetDateTime,
    /// Rule version (`sales_rules.updated_at`) the evaluation read; PlaceOrder rechecks it under lock.
    pub updated_at: OffsetDateTime,
    pub stop_further_rules: bool,
    pub announcement: Announcement,
    /// Announced price reduction: calculated from each line's frozen prior price (P1.4i).
    pub is_announced: bool,
    /// Campaign generation (`sales_rules.offer_generation`).
    pub generation: i64,
    pub action: RuleAction,
    pub conditions: RuleConditions,
    /// Present iff this rule was brought into evaluation by the cart's coupon code.
    pub coupon_id: Option<Uuid>,
    pub coupon_code: Option<String>,
    pub uses_per_customer: Option<i32>,
    pub uses_per_guest_email: Option<i32>,
}

/// Complete input to the pure cart price rule calculator.
#[derive(Debug, Clone)]
pub struct PromotionCalcInput {
    pub currency: CurrencyCode,
    pub minor_units: u32,
    pub locale: String,
    pub requires_shipping: bool,
    pub has_explicit_destination: bool,
    pub destination_country: String,
    pub selected_shipping: Option<(String, String)>,
    /// Effective pre-discount shipping price in channel mode (`round_currency(effective_unit_price, minor_units)`).
    pub raw_shipping_amount: Decimal,
    pub lines: Vec<PromotionLineInput>,
    pub rules: Vec<PromotionRuleInput>,
    /// Normalized/raw coupon code currently attached to the cart (if valid, active & non-exhausted).
    pub cart_coupon_rule_id: Option<Uuid>,
    pub cart_coupon_code: Option<String>,
}

/// Rule application metadata used by `PlaceOrder` Phase 1 for usage tracking (`§6`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedRuleUsageTarget {
    pub rule_id: Uuid,
    pub coupon_id: Option<Uuid>,
    /// Stored code the evaluation matched; PlaceOrder refuses the order if the locked coupon row no
    /// longer carries it (a rename keeps the row id, review P14E-009).
    pub coupon_code: Option<String>,
    /// Rule version the evaluation read; rechecked under the coupon lock (review P14E-009).
    pub rule_updated_at: OffsetDateTime,
    pub uses_per_customer: Option<i32>,
    pub uses_per_guest_email: Option<i32>,
}

/// Output of [`evaluate_cart_promotions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromotionCalcOutput {
    /// Per-line total merchandise discounts (aligned 1:1 with `input.lines`, exact to `minor_units`).
    pub line_discounts: Vec<Decimal>,
    /// Total shipping discount (in channel mode, exact to `minor_units`).
    pub shipping_discount: Decimal,
    /// Ordered list of applied rules for `applied_rules_snapshot` & UI rendering.
    pub applied_rules: Vec<AppliedRuleSnapshot>,
    /// Usage targets for `PlaceOrder` Phase 1 locking & counter enforcement.
    pub usage_targets: Vec<AppliedRuleUsageTarget>,
    /// Coupon status (`applied` or `not_applicable` with typed reason) when the cart carries a valid coupon.
    pub coupon_status: Option<CartCouponStatus>,
    /// Announced rules left out because a prior price is not available yet. PlaceOrder refuses the
    /// cart instead of charging a total the next refresh would change.
    pub pending_rules: Vec<Uuid>,
}

/// Allocate `target` across entries using `allocate_largest_remainder`, strictly enforcing
/// `0 <= out[i] <= cap[i]` and `Σ out[i] == target` (assuming `0 <= target <= Σ cap[i]`).
fn allocate_largest_remainder_capped(
    target: Decimal,
    items: &[(usize, Uuid, Decimal, Decimal)], // (line_index, item_id, exact_share, cap)
    minor_units: u32,
) -> Result<Vec<(usize, Decimal)>, GelyanError> {
    let zero = Decimal::new(0, minor_units);
    let mut target_rem = round_currency(target.max(Decimal::ZERO), minor_units);
    let mut result_map: BTreeMap<usize, Decimal> =
        items.iter().map(|(idx, _, _, _)| (*idx, zero)).collect();

    if items.is_empty() || target_rem.is_zero() {
        return Ok(items.iter().map(|(idx, _, _, _)| (*idx, zero)).collect());
    }

    let mut active: Vec<(usize, Uuid, Decimal, Decimal)> = items
        .iter()
        .copied()
        .filter(|(_, _, share, cap)| *share > Decimal::ZERO && *cap > Decimal::ZERO)
        .collect();

    let mut any_overflowed = false;
    loop {
        if active.is_empty() || target_rem <= Decimal::ZERO {
            break;
        }
        let sum_caps: Decimal = active.iter().map(|(_, _, _, c)| *c).sum();
        if target_rem >= sum_caps {
            for (idx, _, _, cap) in &active {
                result_map.insert(*idx, *cap);
            }
            break;
        }

        let sum_shares: Decimal = active.iter().map(|(_, _, s, _)| *s).sum();
        // Preserve unscaled exact shares (e.g. `M_i * p / 100` in §3) whenever no prior line has
        // overflowed its cap and `round_currency(sum_shares, minor_units) == target_rem`; only
        // rescale proportionally when redistributing overflow across remaining uncapped lines.
        let use_unscaled = !any_overflowed && round_currency(sum_shares, minor_units) == target_rem;
        let entries: Vec<AllocationEntry> = active
            .iter()
            .map(|(line_idx, item_id, share, _)| {
                let exact_share = if use_unscaled {
                    *share
                } else if sum_shares > Decimal::ZERO {
                    target_rem * *share / sum_shares
                } else {
                    Decimal::ZERO
                };
                AllocationEntry {
                    entry_kind_rank: 0,
                    line_index: *line_idx,
                    item_id: *item_id,
                    exact_share,
                }
            })
            .collect();

        let allocated = allocate_largest_remainder(target_rem, &entries, minor_units)?;
        let mut overflowed = false;
        let mut next_active = Vec::with_capacity(active.len());

        for (item, &alloc) in active.iter().zip(&allocated) {
            let (line_idx, _, _, cap) = *item;
            if alloc > cap {
                overflowed = true;
                any_overflowed = true;
                result_map.insert(line_idx, cap);
                target_rem -= cap;
            } else {
                next_active.push(*item);
            }
        }

        if !overflowed {
            for ((line_idx, _, _, _), alloc) in active.iter().zip(allocated) {
                result_map.insert(*line_idx, alloc);
            }
            break;
        }
        active = next_active;
    }

    Ok(items
        .iter()
        .map(|(idx, _, _, _)| (*idx, result_map.get(idx).copied().unwrap_or(zero)))
        .collect())
}

pub(crate) fn line_matches_conditions(line: &PromotionLineInput, cond: &RuleConditions) -> bool {
    if cond.exclude_on_sale && line.is_on_sale {
        return false;
    }

    if !cond.include_category_ids.is_empty()
        && !cond
            .include_category_ids
            .iter()
            .any(|cid| line.category_ids.contains(cid))
    {
        return false;
    }
    if !cond.exclude_category_ids.is_empty()
        && cond
            .exclude_category_ids
            .iter()
            .any(|cid| line.category_ids.contains(cid))
    {
        return false;
    }

    if !cond.include_skus.is_empty()
        && !cond
            .include_skus
            .iter()
            .any(|sku| sku.eq_ignore_ascii_case(&line.sku))
    {
        return false;
    }
    if !cond.exclude_skus.is_empty()
        && cond
            .exclude_skus
            .iter()
            .any(|sku| sku.eq_ignore_ascii_case(&line.sku))
    {
        return false;
    }

    for filter in &cond.include_attribute_options {
        let key = filter.attribute_code.trim().to_ascii_lowercase();
        let matched = line.attribute_options.get(&key).is_some_and(|vals| {
            filter
                .option_codes
                .iter()
                .any(|opt| vals.iter().any(|v| v.eq_ignore_ascii_case(opt)))
        });
        if !matched {
            return false;
        }
    }
    for filter in &cond.exclude_attribute_options {
        let key = filter.attribute_code.trim().to_ascii_lowercase();
        let matched = line.attribute_options.get(&key).is_some_and(|vals| {
            filter
                .option_codes
                .iter()
                .any(|opt| vals.iter().any(|v| v.eq_ignore_ascii_case(opt)))
        });
        if matched {
            return false;
        }
    }

    true
}

fn check_rule_conditions(
    input: &PromotionCalcInput,
    rule: &PromotionRuleInput,
) -> Result<Vec<usize>, CouponNotApplicableReason> {
    let cond = &rule.conditions;

    // 1. Explicit destination mismatch fails immediately once a country is known.
    if !cond.destination_countries.is_empty()
        && input.has_explicit_destination
        && !cond
            .destination_countries
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&input.destination_country))
    {
        return Err(CouponNotApplicableReason::Destination);
    }

    // 2. Eligible lines filter (categories incl. subcategories, SKU, attribute options, exclude_on_sale).
    let eligible: Vec<usize> = input
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line_matches_conditions(line, cond))
        .map(|(idx, _)| idx)
        .collect();

    if eligible.is_empty() {
        return Err(CouponNotApplicableReason::NoEligibleItems);
    }

    // 3. Minimum quantity of eligible items (compare exact decimal so e.g. 2.5 never rounds up to 3).
    if let Some(min_qty) = cond.min_qty {
        let current_qty_dec: Decimal = eligible.iter().map(|&idx| input.lines[idx].qty).sum();
        if current_qty_dec < Decimal::from(min_qty) {
            let current_qty = i64::try_from(current_qty_dec.trunc()).unwrap_or(i64::MAX);
            return Err(CouponNotApplicableReason::MinimumQuantity {
                min_qty,
                current_qty,
            });
        }
    }

    // 4. Minimum subtotal of eligible items (channel tax mode, after product promos, before cart discounts).
    if let Some(min_sub) = cond.min_subtotal {
        let eligible_subtotal: Decimal = eligible
            .iter()
            .map(|&idx| input.lines[idx].raw_line_total)
            .sum();
        let min_sub_rounded = round_currency(min_sub, input.minor_units);
        if eligible_subtotal < min_sub_rounded {
            let missing_val =
                round_currency(min_sub_rounded - eligible_subtotal, input.minor_units);
            let missing_money = Money::new(missing_val, input.currency);
            let missing_display =
                missing_money.display_for_locale_with_minor_units(&input.locale, input.minor_units);
            return Err(CouponNotApplicableReason::MinimumSubtotal {
                missing_amount: missing_money,
                missing_amount_display: missing_display,
            });
        }
    }

    // 5. All cart-side conditions hold; wait for destination country if restricted (`§2`).
    if !cond.destination_countries.is_empty() && !input.has_explicit_destination {
        return Err(CouponNotApplicableReason::PendingDestination);
    }

    Ok(eligible)
}

/// Amount the prior price still allows on `qty` units: never more than what is left to pay.
fn reference_base(remaining: Decimal, unit_amount: Decimal, qty: Decimal) -> Decimal {
    remaining.min(unit_amount * qty)
}

/// Evaluate all candidate cart price rules in deterministic priority order (`§3`, `§4`).
///
/// Announced reductions follow `cart-announced-reductions.md` decision 22: the reduced price is
/// computed from the lower of the amount due and the frozen prior price, the discount is the
/// difference, and only the discount is rounded.
pub fn evaluate_cart_promotions(
    input: &PromotionCalcInput,
) -> Result<PromotionCalcOutput, GelyanError> {
    let d = input.minor_units;
    let zero = Decimal::new(0, d);
    let n = input.lines.len();

    let mut remaining_lines: Vec<Decimal> = input
        .lines
        .iter()
        .map(|l| round_currency(l.raw_line_total.max(Decimal::ZERO), d))
        .collect();
    let mut total_line_discounts = vec![zero; n];
    let mut remaining_shipping = round_currency(input.raw_shipping_amount.max(Decimal::ZERO), d);
    let mut total_shipping_discount = zero;

    let mut sorted_rules = input.rules.clone();
    sorted_rules.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.rule_id.cmp(&b.rule_id))
    });

    let mut applied_rules: Vec<AppliedRuleSnapshot> = Vec::new();
    let mut usage_targets: Vec<AppliedRuleUsageTarget> = Vec::new();
    let mut pending_rules: Vec<Uuid> = Vec::new();
    let mut coupon_applied = false;
    let mut coupon_fail_reason: Option<CouponNotApplicableReason> = None;

    let fmt = |amt: Decimal| -> (Money, String) {
        let m = Money::rounded(amt, input.currency, d);
        let disp = m.display_for_locale_with_minor_units(&input.locale, d);
        (m, disp)
    };

    for rule in &sorted_rules {
        let is_cart_coupon_rule = input.cart_coupon_rule_id == Some(rule.rule_id);
        let eligible = match check_rule_conditions(input, rule)
            .and_then(|eligible| keep_referenced_lines(input, rule, eligible))
        {
            Ok(el) => el,
            Err(reason) => {
                let waiting = input.lines.iter().any(|line| {
                    matches!(
                        line.references.get(&rule.rule_id),
                        Some(LineReference::Pending | LineReference::PendingDestination)
                    )
                });
                if rule.is_announced
                    && waiting
                    && matches!(
                        reason,
                        CouponNotApplicableReason::ReferencePending
                            | CouponNotApplicableReason::PendingDestination
                    )
                {
                    pending_rules.push(rule.rule_id);
                }
                if is_cart_coupon_rule {
                    coupon_fail_reason = Some(reason);
                }
                continue;
            }
        };
        let reference_of = |idx: usize| match input.lines[idx].references.get(&rule.rule_id) {
            Some(LineReference::Frozen {
                launch_id,
                unit_amount,
            }) if rule.is_announced => Some((*launch_id, *unit_amount)),
            _ => None,
        };
        let mut discounted_qty: BTreeMap<usize, Decimal> = BTreeMap::new();
        // Undiscounted part and prior price of each referenced line: the benefit is judged on the
        // allocated share, once the total discount is rounded (review P14I-006).
        let mut bases: BTreeMap<usize, (Decimal, Decimal)> = BTreeMap::new();

        let mut rule_line_shares: Vec<(usize, Decimal)> = Vec::new();
        let mut rule_ship_disc = zero;
        let mut free_shipping_pending_selection = false;
        let mut zero_benefit_coupon = false;

        match &rule.action {
            RuleAction::Percent {
                value,
                applies_to_shipping,
            } => {
                let rate = *value / Decimal::ONE_HUNDRED;
                let shares: Vec<(usize, Decimal)> = eligible
                    .iter()
                    .filter_map(|&idx| {
                        let m_i = remaining_lines[idx];
                        let Some((_, unit_amount)) = reference_of(idx) else {
                            return Some((idx, m_i * rate));
                        };
                        let qty = input.lines[idx].qty;
                        let base = reference_base(m_i, unit_amount, qty);
                        let share = m_i - base * (Decimal::ONE - rate);
                        discounted_qty.insert(idx, qty);
                        bases.insert(idx, (Decimal::ZERO, base));
                        (share > Decimal::ZERO).then_some((idx, share))
                    })
                    .collect();
                let sum_m: Decimal = shares.iter().map(|&(idx, _)| remaining_lines[idx]).sum();
                if sum_m > Decimal::ZERO {
                    let exact_sum: Decimal = shares.iter().map(|(_, share)| *share).sum();
                    let target = round_currency(exact_sum, d).min(sum_m);
                    let exact_items: Vec<(usize, Uuid, Decimal, Decimal)> = shares
                        .iter()
                        .map(|&(idx, share)| {
                            (idx, input.lines[idx].item_id, share, remaining_lines[idx])
                        })
                        .collect();
                    rule_line_shares = allocate_largest_remainder_capped(target, &exact_items, d)?;
                }

                if *applies_to_shipping && remaining_shipping > Decimal::ZERO {
                    rule_ship_disc =
                        round_currency(remaining_shipping * rate, d).min(remaining_shipping);
                }
            }

            RuleAction::FixedPerItem {
                value,
                max_discounted_units,
            } => {
                let mut remaining_unit_cap = max_discounted_units.map(Decimal::from);
                let mut discounted_units: Vec<(usize, Decimal)> =
                    Vec::with_capacity(eligible.len());
                for &idx in &eligible {
                    let line_qty = input.lines[idx].qty;
                    let q_disc = match remaining_unit_cap {
                        Some(cap) if cap <= Decimal::ZERO => Decimal::ZERO,
                        Some(cap) => {
                            let take = line_qty.min(cap);
                            remaining_unit_cap = Some(cap - take);
                            take
                        }
                        None => line_qty,
                    };
                    if q_disc > Decimal::ZERO {
                        discounted_units.push((idx, q_disc));
                    }
                }

                let sum_m: Decimal = discounted_units
                    .iter()
                    .map(|&(idx, _)| remaining_lines[idx])
                    .sum();
                if sum_m > Decimal::ZERO {
                    let mut exact_sum = Decimal::ZERO;
                    let mut exact_items = Vec::with_capacity(discounted_units.len());
                    for &(idx, q_disc) in &discounted_units {
                        let line = &input.lines[idx];
                        let m_i = remaining_lines[idx];
                        // Value still due on the discounted units only: a unit cap must never let a
                        // per-unit amount eat into units the rule does not discount (review CR-04).
                        let m_disc = if q_disc == line.qty {
                            m_i
                        } else {
                            m_i * q_disc / line.qty
                        };
                        let share = match reference_of(idx) {
                            None => (*value * q_disc).min(m_disc),
                            Some((_, unit_amount)) => {
                                let base = reference_base(m_disc, unit_amount, q_disc);
                                let share = m_disc - (base - *value * q_disc).max(Decimal::ZERO);
                                discounted_qty.insert(idx, q_disc);
                                bases.insert(idx, (m_i - m_disc, base));
                                if share <= Decimal::ZERO {
                                    continue;
                                }
                                share
                            }
                        };
                        exact_sum += share;
                        exact_items.push((idx, line.item_id, share, m_i));
                    }
                    let target = round_currency(exact_sum, d).min(sum_m);
                    rule_line_shares = allocate_largest_remainder_capped(target, &exact_items, d)?;
                }
            }

            RuleAction::FixedCart { value } => {
                let sum_m: Decimal = eligible.iter().map(|&idx| remaining_lines[idx]).sum();
                if sum_m > Decimal::ZERO {
                    let target = round_currency((*value).min(sum_m), d);
                    let exact_items: Vec<(usize, Uuid, Decimal, Decimal)> = eligible
                        .iter()
                        .map(|&idx| {
                            let m_i = remaining_lines[idx];
                            let share = target * m_i / sum_m;
                            (idx, input.lines[idx].item_id, share, m_i)
                        })
                        .collect();
                    rule_line_shares = allocate_largest_remainder_capped(target, &exact_items, d)?;
                }
            }

            RuleAction::FreeShipping { methods } => {
                if !input.requires_shipping {
                    if is_cart_coupon_rule {
                        coupon_fail_reason = Some(CouponNotApplicableReason::NoEligibleItems);
                    }
                    continue;
                }
                match &input.selected_shipping {
                    Some((carrier, method)) => {
                        let method_allowed = methods.is_empty()
                            || methods
                                .iter()
                                .any(|m| m.carrier_code == *carrier && m.method_code == *method);
                        if !method_allowed {
                            if is_cart_coupon_rule {
                                coupon_fail_reason =
                                    Some(CouponNotApplicableReason::NoEligibleItems);
                            }
                            continue;
                        }
                        rule_ship_disc = remaining_shipping;
                        // An eligible method that already costs nothing still grants the shopper's
                        // own code (0 € discount) instead of reporting "no eligible items" (review
                        // CR-10). It brings nothing, so it neither uses the code nor stops later
                        // rules; automatic rules keep the plain "not applied" path (counter-review
                        // CC-01).
                        if remaining_shipping.is_zero() && is_cart_coupon_rule {
                            free_shipping_pending_selection = true;
                            zero_benefit_coupon = true;
                        }
                    }
                    None if is_cart_coupon_rule => {
                        // No shipping method chosen yet (pre-checkout cart view): the shopper's
                        // own code stays accepted so they see it, but it brings nothing yet, so it
                        // neither counts as a use nor stops later rules (review P14E-010).
                        free_shipping_pending_selection = true;
                        zero_benefit_coupon = true;
                    }
                    None => {
                        // An automatic free-shipping rule waits for the method: applied now, it
                        // could stop a later code that the chosen method would leave applicable
                        // (review P14E-010).
                        continue;
                    }
                }
            }
        }

        // A referenced line keeps its share only if, once allocated, it really lowers the line
        // below its prior price; a dropped share is simply not granted.
        rule_line_shares.retain(|&(idx, share)| {
            bases.get(&idx).is_none_or(|(kept, base)| {
                lowers_price(remaining_lines[idx] - *kept, share, *base, d)
            })
        });
        let rule_line_total: Decimal = rule_line_shares.iter().map(|(_, s)| *s).sum();
        let zero_benefit_coupon = zero_benefit_coupon && rule_line_total.is_zero();
        let applied = rule_line_total > Decimal::ZERO
            || rule_ship_disc > Decimal::ZERO
            || free_shipping_pending_selection;

        if !applied {
            if is_cart_coupon_rule {
                coupon_fail_reason = Some(CouponNotApplicableReason::NoEligibleItems);
            }
            continue;
        }

        let line_shares: Vec<RuleLineShare> = rule_line_shares
            .iter()
            .filter(|(_, share)| *share > Decimal::ZERO)
            .map(|&(idx, share)| RuleLineShare {
                item_id: input.lines[idx].item_id,
                amount: Money::new(share, input.currency),
                reference: reference_of(idx).map(|(launch_id, unit_amount)| RuleLineReference {
                    launch_id,
                    unit_amount: Money::rounded(unit_amount, input.currency, d),
                    discounted_quantity: discounted_qty.get(&idx).copied().unwrap_or_default(),
                    resulting_line_amount: Money::rounded(
                        remaining_lines[idx] - share,
                        input.currency,
                        d,
                    ),
                }),
            })
            .collect();
        for (idx, share) in rule_line_shares {
            remaining_lines[idx] -= share;
            total_line_discounts[idx] += share;
        }
        remaining_shipping -= rule_ship_disc;
        total_shipping_discount += rule_ship_disc;

        let (disc_money, disc_display) = fmt(rule_line_total);
        let (ship_money, ship_display) = fmt(rule_ship_disc);
        let (tot_money, tot_display) = fmt(rule_line_total + rule_ship_disc);

        applied_rules.push(AppliedRuleSnapshot {
            rule_id: rule.rule_id,
            label: rule.label.clone(),
            coupon_code: rule.coupon_code.clone(),
            discount_amount: disc_money,
            discount_amount_display: disc_display,
            shipping_discount_amount: ship_money,
            shipping_discount_amount_display: ship_display,
            total_discount_amount: tot_money,
            total_discount_amount_display: tot_display,
            line_shares,
            amounts_tax_included: None,
        });

        if !zero_benefit_coupon {
            usage_targets.push(AppliedRuleUsageTarget {
                rule_id: rule.rule_id,
                coupon_id: rule.coupon_id,
                coupon_code: rule.coupon_code.clone(),
                rule_updated_at: rule.updated_at,
                uses_per_customer: rule.uses_per_customer,
                uses_per_guest_email: rule.uses_per_guest_email,
            });
        }

        if is_cart_coupon_rule {
            coupon_applied = true;
        }

        if rule.stop_further_rules && !zero_benefit_coupon {
            // A later cart coupon is blocked by this rule, not by its own conditions (CR-10).
            let coupon_blocked = input.cart_coupon_rule_id.is_some_and(|coupon_rule_id| {
                !coupon_applied
                    && sorted_rules
                        .iter()
                        .skip_while(|r| r.rule_id != rule.rule_id)
                        .skip(1)
                        .any(|r| r.rule_id == coupon_rule_id)
            });
            if coupon_blocked {
                coupon_fail_reason = Some(CouponNotApplicableReason::NotCombinable);
            }
            break;
        }
    }

    let coupon_status = input.cart_coupon_code.as_ref().map(|code| {
        if coupon_applied {
            CartCouponStatus {
                status: "applied".to_owned(),
                code: code.clone(),
                reason: None,
            }
        } else {
            CartCouponStatus {
                status: "not_applicable".to_owned(),
                code: code.clone(),
                reason: Some(
                    coupon_fail_reason.unwrap_or(CouponNotApplicableReason::NoEligibleItems),
                ),
            }
        }
    });

    Ok(PromotionCalcOutput {
        line_discounts: total_line_discounts,
        shipping_discount: total_shipping_discount,
        applied_rules,
        usage_targets,
        coupon_status,
        pending_rules,
    })
}

/// Whether the announced result is really below the prior price once rounded (decision 22).
fn lowers_price(due: Decimal, share: Decimal, base: Decimal, minor_units: u32) -> bool {
    round_currency(due - share, minor_units) < round_currency(base, minor_units)
}

/// An announced reduction only applies to lines whose prior price is proven. One line waiting for
/// its proof makes the whole rule wait, so a partial total is never quoted as final.
fn keep_referenced_lines(
    input: &PromotionCalcInput,
    rule: &PromotionRuleInput,
    eligible: Vec<usize>,
) -> Result<Vec<usize>, CouponNotApplicableReason> {
    if !rule.is_announced {
        return Ok(eligible);
    }
    let mut kept = Vec::with_capacity(eligible.len());
    let mut blocked = false;
    for idx in eligible {
        match input.lines[idx].references.get(&rule.rule_id) {
            Some(LineReference::Frozen { .. }) => kept.push(idx),
            Some(LineReference::Pending) => {
                return Err(CouponNotApplicableReason::ReferencePending);
            }
            Some(LineReference::PendingDestination) => {
                return Err(CouponNotApplicableReason::PendingDestination);
            }
            Some(LineReference::Blocked) => blocked = true,
            None => {}
        }
    }
    if !kept.is_empty() {
        Ok(kept)
    } else if blocked {
        Err(CouponNotApplicableReason::ReferencePending)
    } else {
        Err(CouponNotApplicableReason::NoEligibleItems)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use time::macros::datetime;

    macro_rules! dec {
        ($($t:tt)+) => {
            stringify!($($t)+)
                .replace(' ', "")
                .parse::<Decimal>()
                .unwrap()
        };
    }

    use crate::tax::{
        CalculationLineInput, CalculationShippingInput, CartCalculationInput,
        EuCrossBorderPricingPolicy, ResolvedTaxRate, SellerTaxProfile,
        calculate_cart_totals_with_line_discounts,
    };
    use gelyan_types::VatCategoryCode;

    use super::*;

    fn mk_line(price: Decimal, qty: Decimal) -> PromotionLineInput {
        PromotionLineInput {
            item_id: Uuid::now_v7(),
            product_id: Uuid::now_v7(),
            sku: "SKU-1".to_owned(),
            qty,
            eff_unit_price: price,
            raw_line_total: round_currency(price * qty, 2),
            is_on_sale: false,
            category_ids: BTreeSet::new(),
            attribute_options: BTreeMap::new(),
            references: BTreeMap::new(),
        }
    }

    fn mk_rule(priority: i32, action: RuleAction) -> PromotionRuleInput {
        PromotionRuleInput {
            rule_id: Uuid::now_v7(),
            label: format!("Règle {priority}"),
            priority,
            created_at: datetime!(2026-01-01 00:00:00 UTC),
            updated_at: datetime!(2026-01-01 00:00:00 UTC),
            stop_further_rules: false,
            announcement: Announcement::Personal,
            is_announced: false,
            generation: 1,
            action,
            conditions: RuleConditions::default(),
            coupon_id: None,
            coupon_code: None,
            uses_per_customer: None,
            uses_per_guest_email: None,
        }
    }

    fn frozen(unit_amount: Decimal) -> LineReference {
        LineReference::Frozen {
            launch_id: Uuid::nil(),
            unit_amount,
        }
    }

    fn announced(priority: i32, action: RuleAction) -> PromotionRuleInput {
        PromotionRuleInput {
            announcement: Announcement::Public,
            is_announced: true,
            ..mk_rule(priority, action)
        }
    }

    fn percent(value: Decimal) -> RuleAction {
        RuleAction::Percent {
            value,
            applies_to_shipping: false,
        }
    }

    fn per_item(value: Decimal, max_discounted_units: Option<i32>) -> RuleAction {
        RuleAction::FixedPerItem {
            value,
            max_discounted_units,
        }
    }

    /// Unit price left after one announced rule on one unit.
    fn announced_price(due: Decimal, reference: Decimal, action: RuleAction) -> Decimal {
        let rule = announced(10, action);
        let mut line = mk_line(due, Decimal::ONE);
        line.references.insert(rule.rule_id, frozen(reference));
        let out = evaluate_cart_promotions(&calc_input(vec![line], vec![rule])).unwrap();
        due - out.line_discounts[0]
    }

    /// A1 to A4, A11: the reduction is computed from the lower of the amount due and the frozen
    /// prior price, and only the discount is rounded.
    #[test]
    fn announced_reductions_start_from_the_frozen_prior_price() {
        assert_eq!(
            announced_price(dec!(100), dec!(80), percent(dec!(20))),
            dec!(64)
        );
        assert_eq!(
            announced_price(dec!(100), dec!(64), percent(dec!(10))),
            dec!(57.60)
        );
        assert_eq!(
            announced_price(dec!(100.05), dec!(100.05), percent(dec!(10))),
            dec!(90.04)
        );
        assert_eq!(
            announced_price(dec!(100.05), dec!(90.04), percent(dec!(20))),
            dec!(72.03)
        );
        assert_eq!(
            announced_price(dec!(100), dec!(80), per_item(dec!(10), None)),
            dec!(70)
        );
        assert_eq!(
            announced_price(dec!(70), dec!(80), percent(dec!(20))),
            dec!(56)
        );
        assert_eq!(
            announced_price(dec!(100), dec!(8), per_item(dec!(10), None)),
            dec!(0)
        );
    }

    /// Decision 22: a result that does not go below the prior price is not a reduction.
    #[test]
    fn a_rounded_result_equal_to_the_prior_price_is_not_announced() {
        assert_eq!(
            announced_price(dec!(0.02), dec!(0.01), percent(dec!(10))),
            dec!(0.02)
        );
    }

    /// Review P14I-006: a half-cent reduction is judged once the total discount is rounded and
    /// allocated, never on the line's own rounded net.
    #[test]
    fn a_half_cent_reduction_is_judged_after_allocation() {
        assert_eq!(
            announced_price(dec!(0.05), dec!(0.05), percent(dec!(10))),
            dec!(0.04)
        );
        // Two lines of 0.05 € share one rounded cent: one line gets it, the other keeps its price
        // and shows no reduction.
        let rule = announced(10, percent(dec!(10)));
        let lines: Vec<PromotionLineInput> = (0..2)
            .map(|_| {
                let mut line = mk_line(dec!(0.05), Decimal::ONE);
                line.references.insert(rule.rule_id, frozen(dec!(0.05)));
                line
            })
            .collect();
        let out = evaluate_cart_promotions(&calc_input(lines, vec![rule])).unwrap();
        let mut discounts = out.line_discounts.clone();
        discounts.sort();
        assert_eq!(discounts, [dec!(0), dec!(0.01)]);
        assert_eq!(out.applied_rules[0].line_shares.len(), 1);
        assert_eq!(
            out.applied_rules[0].line_shares[0]
                .reference
                .as_ref()
                .unwrap()
                .resulting_line_amount
                .amount,
            dec!(0.04)
        );
    }

    /// The unit cap discounts whole units of the line and leaves the others untouched.
    #[test]
    fn announced_unit_cap_only_moves_the_selected_units() {
        let rule = announced(10, per_item(dec!(10), Some(2)));
        let mut line = mk_line(dec!(100), dec!(3));
        line.references.insert(rule.rule_id, frozen(dec!(80)));
        let out = evaluate_cart_promotions(&calc_input(vec![line], vec![rule])).unwrap();
        // Two units at 70, one at 100.
        assert_eq!(out.line_discounts, vec![dec!(60.00)]);
        let reference = out.applied_rules[0].line_shares[0]
            .reference
            .clone()
            .unwrap();
        assert_eq!(reference.discounted_quantity, dec!(2));
        assert_eq!(reference.unit_amount.amount, dec!(80));
        assert_eq!(reference.resulting_line_amount.amount, dec!(240));
    }

    /// A22: B = min(M, R × q). Fixed €10 per unit on two €100 units with R €80 leaves €140, or
    /// €170 when capped at one unit; with only €70 left on one unit the result is €60.
    #[test]
    fn a22_announced_branch_uses_the_lower_of_remaining_and_reference() {
        let rule = announced(10, per_item(dec!(10), None));
        let mut line = mk_line(dec!(100), dec!(2));
        line.references.insert(rule.rule_id, frozen(dec!(80)));
        let out = evaluate_cart_promotions(&calc_input(vec![line], vec![rule])).unwrap();
        assert_eq!(dec!(200) - out.line_discounts[0], dec!(140));

        let capped = announced(10, per_item(dec!(10), Some(1)));
        let mut line = mk_line(dec!(100), dec!(2));
        line.references.insert(capped.rule_id, frozen(dec!(80)));
        let out = evaluate_cart_promotions(&calc_input(vec![line], vec![capped])).unwrap();
        assert_eq!(dec!(200) - out.line_discounts[0], dec!(170));

        let earlier = mk_rule(
            5,
            RuleAction::FixedPerItem {
                value: dec!(30),
                max_discounted_units: None,
            },
        );
        let later = announced(10, per_item(dec!(10), None));
        let mut line = mk_line(dec!(100), Decimal::ONE);
        line.references.insert(later.rule_id, frozen(dec!(80)));
        let out = evaluate_cart_promotions(&calc_input(vec![line], vec![earlier, later])).unwrap();
        assert_eq!(dec!(100) - out.line_discounts[0], dec!(60));
    }

    /// Stacked announcements keep one anchor each, in priority order.
    #[test]
    fn stacked_announcements_keep_their_own_prior_price() {
        let first = announced(10, percent(dec!(10)));
        let second = announced(20, percent(dec!(10)));
        let mut line = mk_line(dec!(100), Decimal::ONE);
        line.references.insert(first.rule_id, frozen(dec!(80)));
        line.references.insert(second.rule_id, frozen(dec!(60)));
        let out = evaluate_cart_promotions(&calc_input(vec![line], vec![second, first])).unwrap();
        let results: Vec<(Decimal, Decimal)> = out
            .applied_rules
            .iter()
            .map(|rule| {
                let reference = rule.line_shares[0].reference.clone().unwrap();
                (
                    reference.unit_amount.amount,
                    reference.resulting_line_amount.amount,
                )
            })
            .collect();
        assert_eq!(results, vec![(dec!(80), dec!(72)), (dec!(60), dec!(54))]);
    }

    /// A line without proof gets no reduction and does not stop the next rule. A line waiting for
    /// its proof holds the whole rule back.
    #[test]
    fn unproven_prior_prices_never_discount() {
        let blocked = PromotionRuleInput {
            stop_further_rules: true,
            ..announced(10, percent(dec!(50)))
        };
        let other = mk_rule(20, RuleAction::FixedCart { value: dec!(5) });
        let input = calc_input(
            vec![mk_line(dec!(100), Decimal::ONE)],
            vec![blocked.clone(), other],
        );
        let out = evaluate_cart_promotions(&input).unwrap();
        assert_eq!(out.line_discounts, vec![dec!(5.00)]);

        let mut proven = mk_line(dec!(100), Decimal::ONE);
        proven.references.insert(blocked.rule_id, frozen(dec!(100)));
        for (state, reason) in [
            (
                LineReference::Pending,
                CouponNotApplicableReason::ReferencePending,
            ),
            (
                LineReference::PendingDestination,
                CouponNotApplicableReason::PendingDestination,
            ),
        ] {
            let mut waiting = mk_line(dec!(100), Decimal::ONE);
            waiting.references.insert(blocked.rule_id, state);
            let mut input = calc_input(vec![proven.clone(), waiting], vec![blocked.clone()]);
            input.cart_coupon_rule_id = Some(blocked.rule_id);
            input.cart_coupon_code = Some("NOEL50".to_owned());
            let out = evaluate_cart_promotions(&input).unwrap();
            assert_eq!(out.line_discounts, vec![dec!(0.00), dec!(0.00)]);
            assert_eq!(out.pending_rules, vec![blocked.rule_id]);
            assert!(out.usage_targets.is_empty());
            assert_eq!(out.coupon_status.unwrap().reason, Some(reason));
        }
    }

    #[test]
    fn p1_stacked_rules_stop_further_rules_and_caps() {
        let mut r1 = mk_rule(
            10,
            RuleAction::Percent {
                value: dec!(10),
                applies_to_shipping: false,
            },
        );
        let r2_val = dec!(15.00);
        let mut r2 = mk_rule(20, RuleAction::FixedCart { value: r2_val });
        r2.stop_further_rules = true;
        let r3 = mk_rule(
            30,
            RuleAction::Percent {
                value: dec!(50),
                applies_to_shipping: false,
            },
        );
        r1.label = "R1 -10%".to_owned();
        r2.label = "R2 -15€".to_owned();

        let out = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: false,
            has_explicit_destination: true,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(50.00), dec!(1)), mk_line(dec!(50.00), dec!(1))],
            rules: vec![r3, r1, r2],
            cart_coupon_rule_id: None,
            cart_coupon_code: None,
        })
        .unwrap();

        // R1: 10% of 100 = 10 -> 5 each (remaining 45 each).
        // R2: 15 off remaining 90 -> 7.50 each (total 12.50 each), stops further rules -> R3 skipped.
        assert_eq!(out.applied_rules.len(), 2);
        assert_eq!(out.line_discounts, vec![dec!(12.50), dec!(12.50)]);
    }

    #[test]
    fn p1_fixed_per_item_with_max_discounted_units_and_fixed_cart_overflow() {
        let r_cap = mk_rule(
            10,
            RuleAction::FixedPerItem {
                value: dec!(5.00),
                max_discounted_units: Some(2),
            },
        );
        let out = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: false,
            has_explicit_destination: true,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(20.00), dec!(1)), mk_line(dec!(20.00), dec!(3))],
            rules: vec![r_cap],
            cart_coupon_rule_id: None,
            cart_coupon_code: None,
        })
        .unwrap();
        // 2 discounted units max: 1 on line 0 (5€), 1 on line 1 (5€).
        assert_eq!(out.line_discounts, vec![dec!(5.00), dec!(5.00)]);

        // fixed_cart larger than eligible total -> capped exactly to eligible total (zero negative lines).
        let r_big = mk_rule(
            10,
            RuleAction::FixedCart {
                value: dec!(500.00),
            },
        );
        let out_big = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: false,
            has_explicit_destination: true,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(19.99), dec!(1)), mk_line(dec!(9.50), dec!(2))],
            rules: vec![r_big],
            cart_coupon_rule_id: None,
            cart_coupon_code: None,
        })
        .unwrap();
        assert_eq!(out_big.line_discounts, vec![dec!(19.99), dec!(19.00)]);
    }

    #[test]
    fn destination_pending_and_mismatch_reasons() {
        let mut r = mk_rule(
            10,
            RuleAction::Percent {
                value: dec!(10),
                applies_to_shipping: false,
            },
        );
        r.conditions.destination_countries = vec!["FR".to_owned()];
        r.coupon_code = Some("FRANCE10".to_owned());

        let out_pending = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: true,
            has_explicit_destination: false,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(50.00), dec!(1))],
            rules: vec![r.clone()],
            cart_coupon_rule_id: Some(r.rule_id),
            cart_coupon_code: Some("FRANCE10".to_owned()),
        })
        .unwrap();
        assert_eq!(
            out_pending
                .coupon_status
                .as_ref()
                .and_then(|s| s.reason.clone()),
            Some(CouponNotApplicableReason::PendingDestination)
        );

        let out_de = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: true,
            has_explicit_destination: true,
            destination_country: "DE".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(50.00), dec!(1))],
            rules: vec![r.clone()],
            cart_coupon_rule_id: Some(r.rule_id),
            cart_coupon_code: Some("FRANCE10".to_owned()),
        })
        .unwrap();
        assert_eq!(
            out_de.coupon_status.as_ref().and_then(|s| s.reason.clone()),
            Some(CouponNotApplicableReason::Destination)
        );
    }

    #[test]
    fn fractional_qty_does_not_round_up_to_meet_min_qty() {
        let mut r = mk_rule(
            10,
            RuleAction::Percent {
                value: dec!(10),
                applies_to_shipping: false,
            },
        );
        r.conditions.min_qty = Some(3);
        r.coupon_code = Some("MIN3".to_owned());

        let out = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: false,
            has_explicit_destination: true,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(20.00), dec!(2.5))],
            rules: vec![r.clone()],
            cart_coupon_rule_id: Some(r.rule_id),
            cart_coupon_code: Some("MIN3".to_owned()),
        })
        .unwrap();
        assert_eq!(
            out.coupon_status.as_ref().and_then(|s| s.reason.clone()),
            Some(CouponNotApplicableReason::MinimumQuantity {
                min_qty: 3,
                current_qty: 2,
            })
        );
        assert!(out.applied_rules.is_empty());
    }

    #[test]
    fn threshold_reason_precedes_pending_destination_until_cart_qualifies() {
        let mut r = mk_rule(
            10,
            RuleAction::FreeShipping {
                methods: Vec::new(),
            },
        );
        r.conditions.destination_countries = vec!["FR".to_owned()];
        r.conditions.min_subtotal = Some(dec!(60.00));
        r.coupon_code = Some("FRANCO60".to_owned());

        // Cart at 30 € with unknown destination -> shopper must see missing 30,00 € first.
        let below = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: true,
            has_explicit_destination: false,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(30.00), dec!(1))],
            rules: vec![r.clone()],
            cart_coupon_rule_id: Some(r.rule_id),
            cart_coupon_code: Some("FRANCO60".to_owned()),
        })
        .unwrap();
        assert!(matches!(
            below.coupon_status.as_ref().and_then(|s| s.reason.as_ref()),
            Some(CouponNotApplicableReason::MinimumSubtotal { missing_amount, .. })
                if missing_amount.amount == dec!(30.00)
        ));

        // Once cart reaches 60 € with unknown destination -> pending_destination.
        let reached = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: true,
            has_explicit_destination: false,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(60.00), dec!(1))],
            rules: vec![r.clone()],
            cart_coupon_rule_id: Some(r.rule_id),
            cart_coupon_code: Some("FRANCO60".to_owned()),
        })
        .unwrap();
        assert_eq!(
            reached
                .coupon_status
                .as_ref()
                .and_then(|s| s.reason.clone()),
            Some(CouponNotApplicableReason::PendingDestination)
        );
    }

    #[test]
    fn percent_allocation_uses_unscaled_exact_shares_before_cap_overflow() {
        // Line 0: 19.92 * 10% = 1.992 (floor 1.99, rem 0.002)
        // Line 1:  0.04 * 10% = 0.004 (floor 0.00, rem 0.004)
        // Target = round_currency(1.996, 2) = 2.00; R = 1 cent -> MUST go to Line 1 (largest rem 0.004 > 0.002).
        let rule = mk_rule(
            10,
            RuleAction::Percent {
                value: dec!(10),
                applies_to_shipping: false,
            },
        );
        let out = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: false,
            has_explicit_destination: true,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(19.92), dec!(1)), mk_line(dec!(0.04), dec!(1))],
            rules: vec![rule],
            cart_coupon_rule_id: None,
            cart_coupon_code: None,
        })
        .unwrap();
        assert_eq!(out.line_discounts, vec![dec!(1.99), dec!(0.01)]);
    }

    fn calc_input(
        lines: Vec<PromotionLineInput>,
        rules: Vec<PromotionRuleInput>,
    ) -> PromotionCalcInput {
        PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: false,
            has_explicit_destination: true,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines,
            rules,
            cart_coupon_rule_id: None,
            cart_coupon_code: None,
        }
    }

    #[test]
    fn coupon_after_a_stop_rule_reports_not_combinable() {
        // Review CR-10: a coupon blocked by an earlier "stop further rules" rule must say so
        // instead of claiming that no cart item is eligible.
        let mut stopper = mk_rule(10, RuleAction::FixedCart { value: dec!(5) });
        stopper.stop_further_rules = true;
        let coupon = mk_rule(20, RuleAction::FixedCart { value: dec!(5) });
        let mut input = calc_input(
            vec![mk_line(dec!(50.00), dec!(1))],
            vec![stopper, coupon.clone()],
        );
        input.cart_coupon_rule_id = Some(coupon.rule_id);
        input.cart_coupon_code = Some("CODE5".to_owned());
        let out = evaluate_cart_promotions(&input).unwrap();
        let status = out.coupon_status.unwrap();
        assert_eq!(status.status, "not_applicable");
        assert_eq!(
            status.reason,
            Some(CouponNotApplicableReason::NotCombinable)
        );
    }

    #[test]
    fn free_shipping_coupon_on_a_free_method_is_applied() {
        // Review CR-10: an eligible method that already costs 0 € grants the coupon (0 € off).
        let coupon = mk_rule(10, RuleAction::FreeShipping { methods: vec![] });
        let mut input = calc_input(vec![mk_line(dec!(50.00), dec!(1))], vec![coupon.clone()]);
        input.requires_shipping = true;
        input.selected_shipping = Some(("standard".to_owned(), "free".to_owned()));
        input.cart_coupon_rule_id = Some(coupon.rule_id);
        input.cart_coupon_code = Some("LIVRAISON".to_owned());
        let out = evaluate_cart_promotions(&input).unwrap();
        assert_eq!(out.coupon_status.unwrap().status, "applied");
        assert_eq!(out.shipping_discount, dec!(0));
        // Counter-review CC-01: a 0 € benefit never uses the code.
        assert!(out.usage_targets.is_empty());
    }

    #[test]
    fn automatic_free_shipping_on_a_free_method_never_blocks_a_later_coupon() {
        // Counter-review CC-01: an automatic "free shipping, stop further rules" rule that brings
        // nothing on a 0 € method must neither be recorded nor block the shopper's -10 % code.
        let mut automatic = mk_rule(5, RuleAction::FreeShipping { methods: vec![] });
        automatic.stop_further_rules = true;
        let coupon = mk_rule(
            10,
            RuleAction::Percent {
                value: dec!(10),
                applies_to_shipping: false,
            },
        );
        let mut input = calc_input(
            vec![mk_line(dec!(50.00), dec!(1))],
            vec![automatic, coupon.clone()],
        );
        input.requires_shipping = true;
        input.selected_shipping = Some(("pickup".to_owned(), "relay".to_owned()));
        input.cart_coupon_rule_id = Some(coupon.rule_id);
        input.cart_coupon_code = Some("DIX".to_owned());
        let out = evaluate_cart_promotions(&input).unwrap();
        assert_eq!(out.coupon_status.unwrap().status, "applied");
        assert_eq!(out.line_discounts, vec![dec!(5.00)]);
        assert_eq!(out.applied_rules.len(), 1);
        assert_eq!(out.usage_targets.len(), 1);
        assert_eq!(out.usage_targets[0].rule_id, coupon.rule_id);
    }

    #[test]
    fn free_shipping_waits_for_the_method_before_stopping_later_rules() {
        // Review P14E-010: with no method chosen yet, an automatic "free shipping, stop" rule must
        // not block the shopper's -10 % code, and a free-shipping code is shown as accepted but is
        // neither a use nor a stop.
        let mut automatic = mk_rule(5, RuleAction::FreeShipping { methods: vec![] });
        automatic.stop_further_rules = true;
        let coupon = mk_rule(
            10,
            RuleAction::Percent {
                value: dec!(10),
                applies_to_shipping: false,
            },
        );
        let mut input = calc_input(
            vec![mk_line(dec!(50.00), dec!(1))],
            vec![automatic, coupon.clone()],
        );
        input.requires_shipping = true;
        input.selected_shipping = None;
        input.cart_coupon_rule_id = Some(coupon.rule_id);
        input.cart_coupon_code = Some("DIX".to_owned());
        let out = evaluate_cart_promotions(&input).unwrap();
        assert_eq!(out.coupon_status.unwrap().status, "applied");
        assert_eq!(out.line_discounts, vec![dec!(5.00)]);
        assert_eq!(out.usage_targets.len(), 1);
        assert_eq!(out.usage_targets[0].rule_id, coupon.rule_id);

        let mut free_code = mk_rule(5, RuleAction::FreeShipping { methods: vec![] });
        free_code.stop_further_rules = true;
        let automatic_pct = mk_rule(
            10,
            RuleAction::Percent {
                value: dec!(10),
                applies_to_shipping: false,
            },
        );
        let mut input = calc_input(
            vec![mk_line(dec!(50.00), dec!(1))],
            vec![free_code.clone(), automatic_pct],
        );
        input.requires_shipping = true;
        input.selected_shipping = None;
        input.cart_coupon_rule_id = Some(free_code.rule_id);
        input.cart_coupon_code = Some("PORT".to_owned());
        let out = evaluate_cart_promotions(&input).unwrap();
        assert_eq!(out.coupon_status.unwrap().status, "applied");
        assert_eq!(out.line_discounts, vec![dec!(5.00)]);
        assert!(
            out.usage_targets
                .iter()
                .all(|t| t.rule_id != free_code.rule_id)
        );
    }

    #[test]
    fn fixed_per_item_unit_cap_never_discounts_more_than_the_capped_units() {
        // Review CR-04: "-15 € per item, max 2 units" on 5 × 10 € must give 20 € (two units worth
        // 10 € each), not 30 €.
        let rule = mk_rule(
            10,
            RuleAction::FixedPerItem {
                value: dec!(15),
                max_discounted_units: Some(2),
            },
        );
        let out =
            evaluate_cart_promotions(&calc_input(vec![mk_line(dec!(10.00), dec!(5))], vec![rule]))
                .unwrap();
        assert_eq!(out.line_discounts, vec![dec!(20.00)]);
    }

    proptest! {
        /// Review CR-12: each single-rule action meets its own closed-form target (spec §3), so the
        /// allocation cannot silently drift from the formula.
        #[test]
        fn prop_single_rule_totals_match_spec_formula(
            prices in prop::collection::vec(1_i64..=50_000_i64, 1..=6),
            qtys in prop::collection::vec(1_i64..=5_i64, 1..=6),
            pct in 1_i64..=100_i64,
            value_cents in 1_i64..=30_000_i64,
            cap in prop::option::of(1_i32..=8_i32),
            reference_pct in 50_i64..=130_i64,
        ) {
            let len = prices.len().min(qtys.len());
            let lines: Vec<PromotionLineInput> = (0..len)
                .map(|i| {
                    let unit = Decimal::new(prices[i], 2);
                    mk_line(unit, Decimal::from(qtys[i]))
                })
                .collect();
            let sum_raw: Decimal = lines.iter().map(|l| l.raw_line_total).sum();
            let value = Decimal::new(value_cents, 2);
            let p = Decimal::from(pct) / Decimal::from(100);

            // Percent: round(Σ M_i·p).
            let rule = mk_rule(10, RuleAction::Percent { value: Decimal::from(pct), applies_to_shipping: false });
            let out = evaluate_cart_promotions(&calc_input(lines.clone(), vec![rule])).unwrap();
            let exact: Decimal = lines.iter().map(|l| l.raw_line_total * p).sum();
            let total: Decimal = out.line_discounts.iter().copied().sum();
            prop_assert_eq!(total, round_currency(exact, 2).min(sum_raw));
            for (l, d) in lines.iter().zip(&out.line_discounts) {
                prop_assert!(*d >= Decimal::ZERO && *d <= l.raw_line_total);
            }

            // Announced percent: round(Σ (M_i − min(M_i, R_i·q_i)·(1 − p))), never above the line
            // and never less generous than the same rule without a prior price.
            let rule = announced(10, percent(Decimal::from(pct)));
            let mut anchored = lines.clone();
            let mut exact = Decimal::ZERO;
            for line in &mut anchored {
                let unit_amount = round_currency(line.eff_unit_price * Decimal::new(reference_pct, 2), 2);
                line.references.insert(rule.rule_id, frozen(unit_amount));
                let base = line.raw_line_total.min(unit_amount * line.qty);
                let share = line.raw_line_total - base * (Decimal::ONE - p);
                if round_currency(line.raw_line_total - share, 2) < round_currency(base, 2) {
                    exact += share;
                }
            }
            let out = evaluate_cart_promotions(&calc_input(anchored.clone(), vec![rule])).unwrap();
            let total: Decimal = out.line_discounts.iter().copied().sum();
            prop_assert_eq!(total, round_currency(exact, 2).min(sum_raw));
            for (l, d) in anchored.iter().zip(&out.line_discounts) {
                prop_assert!(*d >= Decimal::ZERO && *d <= l.raw_line_total);
            }

            // Fixed cart: round(min(value, Σ M_i)).
            let out = evaluate_cart_promotions(&calc_input(lines.clone(), vec![mk_rule(10, RuleAction::FixedCart { value })])).unwrap();
            let total: Decimal = out.line_discounts.iter().copied().sum();
            prop_assert_eq!(total, round_currency(value.min(sum_raw), 2));

            // Fixed per item with a unit cap: never more than the value of the capped units.
            let out = evaluate_cart_promotions(&calc_input(
                lines.clone(),
                vec![mk_rule(10, RuleAction::FixedPerItem { value, max_discounted_units: cap })],
            )).unwrap();
            let mut left = cap.map(Decimal::from);
            let mut exact = Decimal::ZERO;
            for l in &lines {
                let q = match left {
                    Some(c) => { let t = l.qty.min(c); left = Some(c - t); t }
                    None => l.qty,
                };
                let m_disc = if q == l.qty { l.raw_line_total } else { l.raw_line_total * q / l.qty };
                exact += (value * q).min(m_disc);
            }
            let total: Decimal = out.line_discounts.iter().copied().sum();
            prop_assert_eq!(total, round_currency(exact, 2).min(sum_raw));
        }
    }

    proptest! {
        /// Spec §3 & vat-and-rounding.md §3.3 proptest properties:
        /// - Σ row_discount_amount == Σ rule line discounts (exact to minor units)
        /// - No line, shipping, or grand total is ever negative
        /// - VAT totals reconcile identically in both TTC (Mode B) and HT (Mode A)
        #[test]
        fn prop_cart_price_rules_reconcile_in_ht_and_ttc(
            channel_tax_included in any::<bool>(),
            prices in prop::collection::vec(100_i64..=50_000_i64, 1..=6),
            qtys in prop::collection::vec(1_i64..=5_i64, 1..=6),
            rates_idx in prop::collection::vec(0_usize..=2_usize, 1..=6),
            ship_cents in 0_i64..=2_500_i64,
            pct in 1_i64..=100_i64,
            fixed_cart_cents in 100_i64..=30_000_i64,
            fixed_item_cents in 50_i64..=5_000_i64,
            applies_to_shipping in any::<bool>(),
            free_shipping in any::<bool>(),
            announced in any::<bool>(),
            reference_pcts in prop::collection::vec(50_i64..=130_i64, 6),
        ) {
            let len = prices.len().min(qtys.len()).min(rates_idx.len());
            let rate_choices = [dec!(20), dec!(5.5), dec!(0)];
            let seller = SellerTaxProfile {
                origin_country: "FR".to_owned(),
                origin_is_eu_vat_territory: true,
                is_vat_exempt: false,
                vat_exemption_mention: None,
                cross_border_policy: EuCrossBorderPricingPolicy::FixedGross,
            };

            let mut promo_lines = Vec::with_capacity(len);
            let mut calc_lines = Vec::with_capacity(len);
            for i in 0..len {
                let unit = Decimal::new(prices[i], 2);
                let qty = Decimal::from(qtys[i]);
                let rate = rate_choices[rates_idx[i]];
                let item_id = Uuid::now_v7();
                let cat = if rate.is_zero() { VatCategoryCode::Z } else { VatCategoryCode::S };
                promo_lines.push(PromotionLineInput {
                    item_id,
                    product_id: Uuid::now_v7(),
                    sku: format!("SKU-{i}"),
                    qty,
                    eff_unit_price: unit,
                    raw_line_total: round_currency(unit * qty, 2),
                    is_on_sale: false,
                    category_ids: BTreeSet::new(),
                    attribute_options: BTreeMap::new(),
                    references: BTreeMap::new(),
                });
                calc_lines.push(CalculationLineInput {
                    item_id,
                    qty,
                    unit_price: unit,
                    price_tax_included: channel_tax_included,
                    origin_tax_rate: rate,
                    tax: ResolvedTaxRate {
                        vat_category_code: cat,
                        rate,
                        name: format!("TVA {rate}%"),
                        exemption_reason_code: None,
                        exemption_mention: None,
                    },
                });
            }

            let raw_ship = Decimal::new(ship_cents, 2);
            let announcement = if announced { Announcement::Public } else { Announcement::Personal };
            let mut rules = vec![
                PromotionRuleInput { announcement, is_announced: announced, ..mk_rule(10, RuleAction::Percent { value: Decimal::from(pct), applies_to_shipping }) },
                PromotionRuleInput { announcement, is_announced: announced, ..mk_rule(20, RuleAction::FixedPerItem { value: Decimal::new(fixed_item_cents, 2), max_discounted_units: Some(3) }) },
                mk_rule(30, RuleAction::FixedCart { value: Decimal::new(fixed_cart_cents, 2) }),
            ];
            if free_shipping {
                rules.push(mk_rule(40, RuleAction::FreeShipping { methods: vec![] }));
            }
            for (line, pct_of_price) in promo_lines.iter_mut().zip(&reference_pcts) {
                let unit_amount = round_currency(line.eff_unit_price * Decimal::new(*pct_of_price, 2), 2);
                for rule in rules.iter().filter(|r| r.is_announced) {
                    line.references.insert(rule.rule_id, frozen(unit_amount));
                }
            }

            let promo_out = evaluate_cart_promotions(&PromotionCalcInput {
                currency: CurrencyCode::EUR,
                minor_units: 2,
                locale: "fr-FR".to_owned(),
                requires_shipping: ship_cents > 0,
                has_explicit_destination: true,
                destination_country: "FR".to_owned(),
                selected_shipping: (ship_cents > 0).then(|| ("standard".to_owned(), "flat_rate".to_owned())),
                raw_shipping_amount: raw_ship,
                lines: promo_lines.clone(),
                rules,
                cart_coupon_rule_id: None,
                cart_coupon_code: None,
            }).unwrap();

            // Invariant 1: Σ line_discounts == Σ rule line discount totals.
            let sum_line_disc: Decimal = promo_out.line_discounts.iter().copied().sum();
            let sum_rule_line_disc: Decimal = promo_out.applied_rules.iter().map(|r| r.discount_amount.amount).sum();
            prop_assert_eq!(sum_line_disc, sum_rule_line_disc);

            // Invariant 2: Σ rule shipping discounts == total shipping_discount <= raw_ship.
            let sum_rule_ship_disc: Decimal = promo_out.applied_rules.iter().map(|r| r.shipping_discount_amount.amount).sum();
            prop_assert_eq!(promo_out.shipping_discount, sum_rule_ship_disc);
            prop_assert!(promo_out.shipping_discount >= Decimal::ZERO);
            prop_assert!(promo_out.shipping_discount <= raw_ship);

            // Invariant 3: no line discount exceeds its raw line total or goes negative.
            for (line, disc) in promo_lines.iter().zip(promo_out.line_discounts.iter()) {
                prop_assert!(*disc >= Decimal::ZERO);
                prop_assert!(*disc <= line.raw_line_total);
            }

            // Invariant 4: VAT calculation on top reconciles exactly in HT and TTC.
            let shipping_input = (ship_cents > 0).then(|| CalculationShippingInput {
                price: raw_ship,
                price_tax_included: channel_tax_included,
                discount: promo_out.shipping_discount,
                origin_tax_rate: dec!(20),
                tax: ResolvedTaxRate {
                    vat_category_code: VatCategoryCode::S,
                    rate: dec!(20),
                    name: "TVA 20%".to_owned(),
                    exemption_reason_code: None,
                    exemption_mention: None,
                },
            });

            let calc_out = calculate_cart_totals_with_line_discounts(
                &CartCalculationInput {
                    currency: CurrencyCode::EUR,
                    minor_units: 2,
                    channel_tax_included,
                    seller,
                    lines: calc_lines,
                    shipping: shipping_input,
                    cart_discount_amount: Decimal::ZERO,
                },
                Some(&promo_out.line_discounts),
            ).unwrap();

            prop_assert_eq!(calc_out.discount_amount, sum_line_disc);
            prop_assert!(calc_out.grand_total >= Decimal::ZERO);
            prop_assert_eq!(
                calc_out.grand_total,
                calc_out.subtotal_excl_tax + calc_out.shipping_excl_tax + calc_out.tax_amount
            );
            for line in &calc_out.lines {
                prop_assert!(line.row_total_excl_tax >= Decimal::ZERO);
                prop_assert!(line.row_total_incl_tax >= Decimal::ZERO);
                prop_assert!(line.row_tax_amount >= Decimal::ZERO);
                prop_assert_eq!(line.row_total_incl_tax, line.row_total_excl_tax + line.row_tax_amount);
            }
        }
    }
}
