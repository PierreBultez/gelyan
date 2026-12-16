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
    CouponNotApplicableReason, RuleAction, RuleActionType, RuleConditions, RuleLineShare,
};

/// Determine whether a rule qualifies as an **announced price reduction** under
/// Directive 98/6/EC art. 6a / French Code de la consommation art. L112-1-1 (`§4`).
#[must_use]
pub fn is_announced_reduction(
    announcement: Announcement,
    action_type: RuleActionType,
    conditions: &RuleConditions,
) -> bool {
    announcement == Announcement::Public
        && matches!(
            action_type,
            RuleActionType::Percent | RuleActionType::FixedPerItem
        )
        && !has_restrictive_threshold(conditions)
}

/// Whether the rule's minimums actually restrict who gets the reduction. A minimum quantity of one
/// (or less) and a minimum subtotal of zero are met by every cart that holds the product, so they
/// do not make an offer conditional (review P14E-004).
fn has_restrictive_threshold(conditions: &RuleConditions) -> bool {
    conditions
        .min_subtotal
        .is_some_and(|minimum| minimum > Decimal::ZERO)
        || conditions.min_qty.is_some_and(|minimum| minimum > 1)
}

/// Human-readable French explanation of whether and why a rule counts as an announced reduction (`§4`, `§9`).
#[must_use]
pub fn explain_announced_qualification(
    announcement: Announcement,
    action_type: RuleActionType,
    conditions: &RuleConditions,
) -> AnnouncedQualification {
    if is_announced_reduction(announcement, action_type, conditions) {
        return AnnouncedQualification {
            is_announced: true,
            reason_code: "announced_public_reduction".to_owned(),
            explanation_fr: "Réduction de prix annoncée (art. L112-1-1 / directive Omnibus) : la remise est calculée à partir du plus bas entre le prix courant et le prix antérieur le plus bas des 30 derniers jours.".to_owned(),
        };
    }
    if announcement == Announcement::Personal {
        return AnnouncedQualification {
            is_announced: false,
            reason_code: "personal_offer".to_owned(),
            explanation_fr: "Offre personnelle : exclue du prix antérieur sur 30 jours (la remise est calculée sur le prix courant).".to_owned(),
        };
    }
    if !matches!(
        action_type,
        RuleActionType::Percent | RuleActionType::FixedPerItem
    ) {
        return AnnouncedQualification {
            is_announced: false,
            reason_code: "cart_or_shipping_action".to_owned(),
            explanation_fr: "Remise globale sur le panier ou livraison offerte : non soumise au calcul sur le prix antérieur par article (calcul direct).".to_owned(),
        };
    }
    AnnouncedQualification {
        is_announced: false,
        reason_code: "conditional_offer".to_owned(),
        explanation_fr: "Offre conditionnelle (seuil de montant ou de quantité minimum) : exclue du calcul sur le prix antérieur de 30 jours (remise calculée sur le prix courant).".to_owned(),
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
    /// Optional 30-day lowest effective unit price in the same tax basis (`§4`, `vat-and-rounding.md §6`),
    /// used by any announced rule without its own entry in `reference_by_rule`.
    pub lowest_30d_unit_price: Option<Decimal>,
    /// 30-day reference unit price per announced rule, taken before that rule's campaign started
    /// (review P14E-005), in the same tax basis as `eff_unit_price`.
    pub reference_by_rule: BTreeMap<Uuid, Decimal>,
    /// Whether the line currently uses an active `product_promotions` price (`§2`).
    pub is_on_sale: bool,
    /// Category IDs assigned to this product (or its configurable parent), including all ancestor IDs.
    pub category_ids: BTreeSet<Uuid>,
    /// Product/variant attribute option codes keyed by `attribute_code` (lowercased/trimmed).
    pub attribute_options: BTreeMap<String, Vec<String>>,
}

impl PromotionLineInput {
    /// Unit price an announced `rule_id` discounts from: the lower of the current price and the
    /// rule's 30-day reference (`§4`).
    #[must_use]
    pub fn announced_basis(&self, rule_id: Uuid) -> Decimal {
        self.reference_by_rule
            .get(&rule_id)
            .copied()
            .or(self.lowest_30d_unit_price)
            .map_or(self.eff_unit_price, |low| self.eff_unit_price.min(low))
    }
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
    /// Per line (aligned with `input.lines`): the 30-day reference unit price of the announced
    /// reduction that discounted it, shown to the shopper next to the line (review P14E-007).
    pub line_reference_prices: Vec<Option<Decimal>>,
    /// Usage targets for `PlaceOrder` Phase 1 locking & counter enforcement.
    pub usage_targets: Vec<AppliedRuleUsageTarget>,
    /// Coupon status (`applied` or `not_applicable` with typed reason) when the cart carries a valid coupon.
    pub coupon_status: Option<CartCouponStatus>,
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

/// Evaluate all candidate cart price rules in deterministic priority order (`§3`, `§4`).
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
    let mut line_reference_prices: Vec<Option<Decimal>> = vec![None; n];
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
    let mut coupon_applied = false;
    let mut coupon_fail_reason: Option<CouponNotApplicableReason> = None;

    let fmt = |amt: Decimal| -> (Money, String) {
        let m = Money::rounded(amt, input.currency, d);
        let disp = m.display_for_locale_with_minor_units(&input.locale, d);
        (m, disp)
    };

    for rule in &sorted_rules {
        let is_cart_coupon_rule = input.cart_coupon_rule_id == Some(rule.rule_id);
        let eligible = match check_rule_conditions(input, rule) {
            Ok(el) => el,
            Err(reason) => {
                if is_cart_coupon_rule {
                    coupon_fail_reason = Some(reason);
                }
                continue;
            }
        };

        let announced = is_announced_reduction(
            rule.announcement,
            rule.action.action_type(),
            &rule.conditions,
        );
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
                let sum_m: Decimal = eligible.iter().map(|&idx| remaining_lines[idx]).sum();
                if sum_m > Decimal::ZERO {
                    let (target, exact_items) = if announced {
                        let mut exact_sum = Decimal::ZERO;
                        let mut items = Vec::with_capacity(eligible.len());
                        for &idx in &eligible {
                            let line = &input.lines[idx];
                            let m_i = remaining_lines[idx];
                            let b_unit = line.announced_basis(rule.rule_id);
                            let b_i = b_unit * line.qty;
                            let target_after = b_i * (Decimal::ONE - rate);
                            let share = (m_i - target_after).max(Decimal::ZERO).min(m_i);
                            exact_sum += share;
                            items.push((idx, line.item_id, share, m_i));
                        }
                        (round_currency(exact_sum, d).min(sum_m), items)
                    } else {
                        let target = round_currency(sum_m * rate, d).min(sum_m);
                        let items: Vec<(usize, Uuid, Decimal, Decimal)> = eligible
                            .iter()
                            .map(|&idx| {
                                let m_i = remaining_lines[idx];
                                (idx, input.lines[idx].item_id, m_i * rate, m_i)
                            })
                            .collect();
                        (target, items)
                    };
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
                        let share = if announced {
                            let b_unit = line.announced_basis(rule.rule_id);
                            let b_disc = b_unit * q_disc;
                            let after = (b_disc - *value * q_disc).max(Decimal::ZERO);
                            (m_disc - after).max(Decimal::ZERO).min(m_disc)
                        } else {
                            (*value * q_disc).min(m_disc)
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
            })
            .collect();
        for (idx, share) in rule_line_shares {
            remaining_lines[idx] -= share;
            total_line_discounts[idx] += share;
            if announced && share > Decimal::ZERO {
                let basis = round_currency(input.lines[idx].announced_basis(rule.rule_id), d);
                let slot = &mut line_reference_prices[idx];
                *slot = Some(slot.map_or(basis, |current| current.min(basis)));
            }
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
        line_reference_prices,
        shipping_discount: total_shipping_discount,
        applied_rules,
        usage_targets,
        coupon_status,
    })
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

    fn mk_line(price: Decimal, qty: Decimal, lowest_30d: Option<Decimal>) -> PromotionLineInput {
        PromotionLineInput {
            item_id: Uuid::now_v7(),
            product_id: Uuid::now_v7(),
            sku: "SKU-1".to_owned(),
            qty,
            eff_unit_price: price,
            raw_line_total: round_currency(price * qty, 2),
            lowest_30d_unit_price: lowest_30d,
            reference_by_rule: BTreeMap::new(),
            is_on_sale: false,
            category_ids: BTreeSet::new(),
            attribute_options: BTreeMap::new(),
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
            action,
            conditions: RuleConditions::default(),
            coupon_id: None,
            coupon_code: None,
            uses_per_customer: None,
            uses_per_guest_email: None,
        }
    }

    /// P14E-004: thresholds every cart meets do not make an offer conditional.
    #[test]
    fn only_restrictive_thresholds_make_an_offer_conditional() {
        let with = |min_qty: Option<i64>, min_subtotal: Option<Decimal>| RuleConditions {
            min_qty,
            min_subtotal,
            ..RuleConditions::default()
        };
        let announced = |c: &RuleConditions| {
            is_announced_reduction(Announcement::Public, RuleActionType::Percent, c)
        };
        assert!(announced(&with(None, None)));
        assert!(announced(&with(Some(1), None)));
        assert!(announced(&with(None, Some(Decimal::ZERO))));
        assert!(!announced(&with(Some(3), None)));
        assert!(!announced(&with(None, Some(dec!(80)))));
    }

    #[test]
    fn p2_announced_percent_uses_30d_prior_price_while_conditional_uses_current() {
        let base_ts = datetime!(2026-06-01 10:00:00 UTC);
        // 1. Announced -20% on 100 € product with 80 € 30-day lowest -> discount 36 € -> pays 64 €.
        let announced_rule = PromotionRuleInput {
            rule_id: Uuid::now_v7(),
            label: "-20 % NOEL".to_owned(),
            priority: 10,
            created_at: base_ts,
            updated_at: base_ts,
            stop_further_rules: false,
            announcement: Announcement::Public,
            action: RuleAction::Percent {
                value: dec!(20),
                applies_to_shipping: false,
            },
            conditions: RuleConditions::default(),
            coupon_id: Some(Uuid::now_v7()),
            coupon_code: Some("NOEL".to_owned()),
            uses_per_customer: None,
            uses_per_guest_email: None,
        };

        let out_100 = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: false,
            has_explicit_destination: true,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(100.00), dec!(1), Some(dec!(80.00)))],
            rules: vec![announced_rule.clone()],
            cart_coupon_rule_id: Some(announced_rule.rule_id),
            cart_coupon_code: Some("NOEL".to_owned()),
        })
        .unwrap();
        assert_eq!(out_100.line_discounts, vec![dec!(36.00)]);
        assert_eq!(dec!(100.00) - out_100.line_discounts[0], dec!(64.00));

        // 2. Same announced -20% on 80 € product with 80 € 30-day lowest -> discount 16 € -> pays 64 €.
        let out_80 = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: false,
            has_explicit_destination: true,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(80.00), dec!(1), Some(dec!(80.00)))],
            rules: vec![announced_rule],
            cart_coupon_rule_id: None,
            cart_coupon_code: None,
        })
        .unwrap();
        assert_eq!(out_80.line_discounts, vec![dec!(16.00)]);
        assert_eq!(dec!(80.00) - out_80.line_discounts[0], dec!(64.00));

        // 3. Conditional -20% from 3 items on 100 € product with 80 € lowest -> NOT announced -> pays 80 € each (240 € total, 60 € discount).
        let cond_rule = PromotionRuleInput {
            rule_id: Uuid::now_v7(),
            label: "-20 % dès 3 articles".to_owned(),
            priority: 10,
            created_at: base_ts,
            updated_at: base_ts,
            stop_further_rules: false,
            announcement: Announcement::Public,
            action: RuleAction::Percent {
                value: dec!(20),
                applies_to_shipping: false,
            },
            conditions: RuleConditions {
                min_qty: Some(3),
                ..RuleConditions::default()
            },
            coupon_id: None,
            coupon_code: None,
            uses_per_customer: None,
            uses_per_guest_email: None,
        };
        assert!(!is_announced_reduction(
            cond_rule.announcement,
            cond_rule.action.action_type(),
            &cond_rule.conditions
        ));
        let out_cond = evaluate_cart_promotions(&PromotionCalcInput {
            currency: CurrencyCode::EUR,
            minor_units: 2,
            locale: "fr-FR".to_owned(),
            requires_shipping: false,
            has_explicit_destination: true,
            destination_country: "FR".to_owned(),
            selected_shipping: None,
            raw_shipping_amount: Decimal::ZERO,
            lines: vec![mk_line(dec!(100.00), dec!(3), Some(dec!(80.00)))],
            rules: vec![cond_rule],
            cart_coupon_rule_id: None,
            cart_coupon_code: None,
        })
        .unwrap();
        assert_eq!(out_cond.line_discounts, vec![dec!(60.00)]);
        assert_eq!(dec!(300.00) - out_cond.line_discounts[0], dec!(240.00));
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
            lines: vec![
                mk_line(dec!(50.00), dec!(1), None),
                mk_line(dec!(50.00), dec!(1), None),
            ],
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
            lines: vec![
                mk_line(dec!(20.00), dec!(1), None),
                mk_line(dec!(20.00), dec!(3), None),
            ],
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
            lines: vec![
                mk_line(dec!(19.99), dec!(1), None),
                mk_line(dec!(9.50), dec!(2), None),
            ],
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
            lines: vec![mk_line(dec!(50.00), dec!(1), None)],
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
            lines: vec![mk_line(dec!(50.00), dec!(1), None)],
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
            lines: vec![mk_line(dec!(20.00), dec!(2.5), None)],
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
            lines: vec![mk_line(dec!(30.00), dec!(1), None)],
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
            lines: vec![mk_line(dec!(60.00), dec!(1), None)],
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
            lines: vec![
                mk_line(dec!(19.92), dec!(1), None),
                mk_line(dec!(0.04), dec!(1), None),
            ],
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
            vec![mk_line(dec!(50.00), dec!(1), None)],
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
        let mut input = calc_input(
            vec![mk_line(dec!(50.00), dec!(1), None)],
            vec![coupon.clone()],
        );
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
            vec![mk_line(dec!(50.00), dec!(1), None)],
            vec![automatic.clone(), coupon.clone()],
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
            vec![mk_line(dec!(50.00), dec!(1), None)],
            vec![automatic.clone(), coupon.clone()],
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
            vec![mk_line(dec!(50.00), dec!(1), None)],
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
        // 10 € each), not 30 € — and the personal and announced branches must agree.
        for announcement in [Announcement::Personal, Announcement::Public] {
            let mut rule = mk_rule(
                10,
                RuleAction::FixedPerItem {
                    value: dec!(15),
                    max_discounted_units: Some(2),
                },
            );
            rule.announcement = announcement;
            let out = evaluate_cart_promotions(&calc_input(
                vec![mk_line(dec!(10.00), dec!(5), None)],
                vec![rule],
            ))
            .unwrap();
            assert_eq!(out.line_discounts, vec![dec!(20.00)], "{announcement:?}");
        }
    }

    proptest! {
        /// Review CR-12: each single-rule action meets its own closed-form target (spec §3), so the
        /// allocation cannot silently drift from the formula.
        #[test]
        fn prop_single_rule_totals_match_spec_formula(
            prices in prop::collection::vec(1_i64..=50_000_i64, 1..=6),
            qtys in prop::collection::vec(1_i64..=5_i64, 1..=6),
            lows in prop::collection::vec(50_i64..=110_i64, 1..=6),
            pct in 1_i64..=100_i64,
            value_cents in 1_i64..=30_000_i64,
            cap in prop::option::of(1_i32..=8_i32),
            announced in any::<bool>(),
        ) {
            let len = prices.len().min(qtys.len()).min(lows.len());
            let lines: Vec<PromotionLineInput> = (0..len)
                .map(|i| {
                    let unit = Decimal::new(prices[i], 2);
                    // 30-day lowest price between 50 % and 110 % of the current price.
                    let low = round_currency(unit * Decimal::new(lows[i], 2), 2);
                    mk_line(unit, Decimal::from(qtys[i]), Some(low))
                })
                .collect();
            let sum_raw: Decimal = lines.iter().map(|l| l.raw_line_total).sum();
            let value = Decimal::new(value_cents, 2);
            let p = Decimal::from(pct) / Decimal::from(100);
            let announcement = if announced { Announcement::Public } else { Announcement::Personal };

            // Percent: round(Σ M_i·p) (personal) or round(Σ max(0, M_i − B_i·(1−p))) (announced).
            let mut rule = mk_rule(10, RuleAction::Percent { value: Decimal::from(pct), applies_to_shipping: false });
            rule.announcement = announcement;
            let out = evaluate_cart_promotions(&calc_input(lines.clone(), vec![rule])).unwrap();
            let exact: Decimal = lines.iter().map(|l| {
                if announced {
                    let b = l.lowest_30d_unit_price.map_or(l.eff_unit_price, |low| l.eff_unit_price.min(low));
                    (l.raw_line_total - b * l.qty * (Decimal::ONE - p)).max(Decimal::ZERO).min(l.raw_line_total)
                } else {
                    l.raw_line_total * p
                }
            }).sum();
            let total: Decimal = out.line_discounts.iter().copied().sum();
            prop_assert_eq!(total, round_currency(exact, 2).min(sum_raw));
            for (l, d) in lines.iter().zip(&out.line_discounts) {
                prop_assert!(*d >= Decimal::ZERO && *d <= l.raw_line_total);
            }

            // Fixed cart: round(min(value, Σ M_i)).
            let out = evaluate_cart_promotions(&calc_input(lines.clone(), vec![mk_rule(10, RuleAction::FixedCart { value })])).unwrap();
            let total: Decimal = out.line_discounts.iter().copied().sum();
            prop_assert_eq!(total, round_currency(value.min(sum_raw), 2));

            // Fixed per item (personal) with a unit cap: never more than the value of the capped units.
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
                    lowest_30d_unit_price: Some(round_currency(unit * dec!(0.9), 2)),
                    reference_by_rule: BTreeMap::new(),
                    is_on_sale: false,
                    category_ids: BTreeSet::new(),
                    attribute_options: BTreeMap::new(),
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
                PromotionRuleInput { announcement, ..mk_rule(10, RuleAction::Percent { value: Decimal::from(pct), applies_to_shipping }) },
                PromotionRuleInput { announcement, ..mk_rule(20, RuleAction::FixedPerItem { value: Decimal::new(fixed_item_cents, 2), max_discounted_units: Some(3) }) },
                mk_rule(30, RuleAction::FixedCart { value: Decimal::new(fixed_cart_cents, 2) }),
            ];
            if free_shipping {
                rules.push(mk_rule(40, RuleAction::FreeShipping { methods: vec![] }));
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
