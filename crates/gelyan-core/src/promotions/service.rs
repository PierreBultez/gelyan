//! PostgreSQL persistence, Admin CRUD, simulation, storefront coupon validation & throttling,
//! and PlaceOrder / settlement / cancellation usage lifecycle (`docs/specs/cart-price-rules-and-coupons.md`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Arc;

use gelyan_ext::ShippingCarrier;
use gelyan_types::{
    CurrencyCode, DEFAULT_DISPLAY_LOCALE, GelyanError, Money, fits_minor_units,
    format_local_datetime_in_timezone, format_rate, format_rate_display_for_locale,
    parse_local_datetime_utc, round_currency,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::accounts::{ThrottleKey, throttle};
use crate::catalog::parse_currency;
use crate::offers::{
    DraftAudience, DraftScope, PublicationStatus, cart_references, draft_scope,
    provisional_references,
};
use crate::tax::{
    CalculationLineInput, CalculationShippingInput, CartCalculationInput, ResolvedTaxRate,
    SellerTaxProfile, calculate_cart_totals_with_line_discounts, effective_unit_price,
    load_channel_tax_settings_tx, lookup_tax_rule_at_tx, resolve_tax_rate_with_short_circuits,
    resolve_vat_territory,
};

use super::calc::{
    AppliedRuleUsageTarget, LineReference, PromotionCalcInput, PromotionCalcOutput,
    PromotionLineInput, PromotionRuleInput, evaluate_cart_promotions,
    explain_announced_qualification,
};
use super::coupons::{
    JOB_TYPE_PROMOTIONS_GENERATE_COUPONS, format_coupon_batch_csv, normalize_coupon_code,
    validate_generate_coupons_input,
};
use super::types::{
    Announcement, CartCouponStatus, CouponBatchStatus, CouponBatchView, CouponFormat, CouponMode,
    CouponNotApplicableReason, CustomerGroupView, FreeShippingMethodRef, GenerateCouponsInput,
    OfferClass, PaginatedCouponBatches, PaginatedCoupons, PaginatedSalesRules, PersonalReason,
    ProgressiveStepView, RuleAction, RuleActionType, RuleConditions, RuleReviewReason,
    SalesRuleCouponView, SalesRuleDetailView, SalesRuleListFilter, SalesRuleSort, SalesRuleStatus,
    SalesRuleSummaryView, SimulatedOffer, SimulationInput, SimulationLineResult, SimulationResult,
    UpsertSalesRuleInput, line_reductions,
};
use super::{CouponSubjectKey, customer_subject_key};

/// Storefront brute-force protection limits (`docs/specs/cart-price-rules-and-coupons.md §5`).
pub const COUPON_ATTEMPTS_PER_CART_HOUR: i32 = 10;
pub const COUPON_ATTEMPTS_PER_IP_HOUR: i32 = 30;
const COUPON_THROTTLE_WINDOW: Duration = Duration::hours(1);

/// Maximum monetary threshold/discount accepted on a cart price rule (fits `NUMERIC(19, 4)` safely).
const MAX_RULE_AMOUNT_WHOLE: i64 = 999_999_999_999;

/// Normalize a client IP address for brute-force throttling so IPv4-mapped IPv6 addresses
/// (`::ffff:1.2.3.4`) share the IPv4 bucket and IPv6 addresses are grouped by `/64` prefix
/// (preventing trivial `/64` rotation bypasses).
#[must_use]
pub(crate) fn normalize_throttle_ip(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let masked = u128::from(v6) & (u128::MAX << 64);
            format!("{}/64", Ipv6Addr::from(masked))
        }
    }
}

/// Format a rule's action value for display in the Admin (`fr-FR` via `Money::display_for_locale_with_minor_units`
/// and `format_rate_display_for_locale`, never raw decimal + ISO currency concatenation in the browser).
#[must_use]
pub fn format_action_value_display(
    action_type: RuleActionType,
    action_value: Decimal,
    currency: CurrencyCode,
    minor_units: u32,
    locale: &str,
) -> String {
    match action_type {
        RuleActionType::Percent => format_rate_display_for_locale(action_value, locale),
        RuleActionType::FixedPerItem | RuleActionType::FixedCart => {
            Money::rounded(action_value, currency, minor_units)
                .display_for_locale_with_minor_units(locale, minor_units)
        }
        RuleActionType::FreeShipping => "Livraison offerte".to_owned(),
    }
}

/// Resolve a customer-facing rule label for a store locale (`fr-FR` → `fr` → fallback).
#[must_use]
pub fn resolve_rule_label(
    label_i18n: &BTreeMap<String, String>,
    locale: &str,
    fallback_name: &str,
) -> String {
    let trimmed_locale = locale.trim();
    if let Some(v) = label_i18n
        .get(trimmed_locale)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return v.to_owned();
    }
    if let Some(lang) = trimmed_locale.split(['-', '_']).next()
        && let Some(v) = label_i18n
            .get(lang)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    {
        return v.to_owned();
    }
    for key in ["fr-FR", "fr", "en-US", "en"] {
        if let Some(v) = label_i18n
            .get(key)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            return v.to_owned();
        }
    }
    if let Some(v) = label_i18n
        .values()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
    {
        return v.to_owned();
    }
    fallback_name.to_owned()
}

fn parse_label_i18n(val: &Value) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(obj) = val.as_object() {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    map.insert(k.clone(), trimmed.to_owned());
                }
            }
        }
    }
    map
}

pub(crate) fn parse_rule_action(
    action_type: RuleActionType,
    action_value: Decimal,
    max_discounted_units: Option<i32>,
    applies_to_shipping: bool,
    free_shipping_methods_json: &Value,
) -> Result<RuleAction, GelyanError> {
    match action_type {
        RuleActionType::Percent => Ok(RuleAction::Percent {
            value: action_value,
            applies_to_shipping,
        }),
        RuleActionType::FixedPerItem => Ok(RuleAction::FixedPerItem {
            value: action_value,
            max_discounted_units,
        }),
        RuleActionType::FixedCart => Ok(RuleAction::FixedCart {
            value: action_value,
        }),
        RuleActionType::FreeShipping => {
            let methods: Vec<FreeShippingMethodRef> =
                serde_json::from_value(free_shipping_methods_json.clone()).map_err(|err| {
                    GelyanError::Internal {
                        message: format!("invalid sales_rules.free_shipping_methods: {err}"),
                    }
                })?;
            Ok(RuleAction::FreeShipping { methods })
        }
    }
}

fn parse_conditions(val: &Value) -> Result<RuleConditions, GelyanError> {
    serde_json::from_value(val.clone()).map_err(|err| GelyanError::Internal {
        message: format!("invalid sales_rules.conditions JSONB: {err}"),
    })
}

fn extract_attribute_options(attrs: &Value) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let Some(obj) = attrs.as_object() else {
        return out;
    };
    for (k, v) in obj {
        let key = k.trim().to_ascii_lowercase();
        let mut vals = Vec::new();
        match v {
            Value::String(s) if !s.trim().is_empty() => vals.push(s.trim().to_owned()),
            Value::Array(arr) => {
                for el in arr {
                    if let Some(s) = el.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        vals.push(s.to_owned());
                    }
                }
            }
            Value::Bool(b) => vals.push(b.to_string()),
            Value::Number(n) => vals.push(n.to_string()),
            _ => {}
        }
        if !vals.is_empty() {
            out.insert(key, vals);
        }
    }
    out
}

// ============================================================================
// Cart Evaluation Bridge (Shared by Cart Recalculation, PlaceOrder & Simulation)
// ============================================================================

/// Per-line metadata supplied by `cart.rs` into [`evaluate_cart_promotions_in_tx`].
#[derive(Debug, Clone)]
pub struct PromotionsLineMeta {
    pub item_id: Uuid,
    pub product_id: Uuid,
    pub parent_product_id: Option<Uuid>,
    pub sku: String,
    pub qty: Decimal,
    pub raw_unit_price: Decimal,
    pub price_tax_included: bool,
    pub origin_tax_rate: Decimal,
    pub dest_tax: ResolvedTaxRate,
    pub is_on_sale: bool,
}

/// Output of [`evaluate_cart_promotions_in_tx`].
#[derive(Debug, Clone)]
pub struct EvaluatedCartPromotions {
    pub calc: PromotionCalcOutput,
    pub persisted_coupon_code: Option<String>,
    pub coupon_auto_removed: bool,
    /// `true` when the cart's coupon was stripped specifically because its usage limit
    /// (`usage_limit` or `uses_per_customer`) was reached, so `PlaceOrder` returns
    /// `409 coupon_usage_exhausted` rather than `409 price_changed`.
    pub coupon_exhausted: bool,
    /// First scheduled price change of the products under an announced reduction.
    pub references_valid_until: Option<OffsetDateTime>,
}

impl EvaluatedCartPromotions {
    /// An automatic offer, or the one of the cart's code, waits for its reference price. The
    /// quoted total is not final: `PlaceOrder` refuses it.
    #[must_use]
    pub fn has_unresolved_announcement(&self) -> bool {
        let reason = self
            .calc
            .coupon_status
            .as_ref()
            .and_then(|s| s.reason.as_ref());
        !self.calc.pending_rules.is_empty()
            || matches!(
                reason,
                Some(
                    CouponNotApplicableReason::ReferencePending
                        | CouponNotApplicableReason::PendingDestination
                )
            )
    }
}

struct DbRuleRow {
    id: Uuid,
    name: String,
    label_i18n: Value,
    announcement: String,
    priority: i32,
    stop_further_rules: bool,
    action_type: String,
    action_value: Decimal,
    max_discounted_units: Option<i32>,
    applies_to_shipping: bool,
    free_shipping_methods: Value,
    conditions: Value,
    uses_per_customer: Option<i32>,
    uses_per_guest_email: Option<i32>,
    created_at: OffsetDateTime,
    updated_at: OffsetDateTime,
    offer_class: String,
    offer_generation: i64,
}

async fn resolve_effective_customer_group_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    customer_id: Option<Uuid>,
) -> Result<(Uuid, Option<Uuid>), GelyanError> {
    if let Some(cid) = customer_id {
        let group_id: Option<Uuid> =
            sqlx::query_scalar("SELECT group_id FROM customers WHERE id = $1 AND channel_id = $2")
                .bind(cid)
                .bind(channel_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_err)?;
        if let Some(gid) = group_id {
            return Ok((gid, Some(cid)));
        }
    }
    let guest_group: Uuid =
        sqlx::query_scalar("SELECT id FROM customer_groups WHERE code = 'guest'")
            .fetch_one(&mut **tx)
            .await
            .map_err(db_err)?;
    Ok((guest_group, None))
}

async fn load_product_categories_and_attributes_tx(
    tx: &mut Transaction<'_, Postgres>,
    lines: &[PromotionsLineMeta],
) -> Result<
    (
        HashMap<Uuid, BTreeSet<Uuid>>,
        HashMap<Uuid, BTreeMap<String, Vec<String>>>,
    ),
    GelyanError,
> {
    let mut product_ids: Vec<Uuid> = Vec::with_capacity(lines.len() * 2);
    for l in lines {
        if !product_ids.contains(&l.product_id) {
            product_ids.push(l.product_id);
        }
        if let Some(pid) = l.parent_product_id
            && !product_ids.contains(&pid)
        {
            product_ids.push(pid);
        }
    }
    if product_ids.is_empty() {
        return Ok((HashMap::new(), HashMap::new()));
    }

    // Categories including ALL ancestor categories via GiST-indexed `ltree` containment.
    let cat_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"
        SELECT DISTINCT pc.product_id, anc.id
        FROM product_categories pc
        JOIN categories leaf ON leaf.id = pc.category_id
        JOIN categories anc ON anc.path @> leaf.path
        WHERE pc.product_id = ANY($1)
        "#,
    )
    .bind(&product_ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut cats_by_product: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
    for (prod_id, cat_id) in cat_rows {
        cats_by_product.entry(prod_id).or_default().insert(cat_id);
    }

    let attr_rows: Vec<(Uuid, Value)> =
        sqlx::query_as("SELECT id, attributes FROM products WHERE id = ANY($1)")
            .bind(&product_ids)
            .fetch_all(&mut **tx)
            .await
            .map_err(db_err)?;

    let mut attrs_by_product: HashMap<Uuid, BTreeMap<String, Vec<String>>> = HashMap::new();
    for (prod_id, attrs_json) in attr_rows {
        attrs_by_product.insert(prod_id, extract_attribute_options(&attrs_json));
    }

    Ok((cats_by_product, attrs_by_product))
}

fn build_promotion_rule_input(
    row: &DbRuleRow,
    locale: &str,
    coupon_id: Option<Uuid>,
    coupon_code: Option<String>,
) -> Result<PromotionRuleInput, GelyanError> {
    let label_map = parse_label_i18n(&row.label_i18n);
    let label = resolve_rule_label(&label_map, locale, &row.name);
    let announcement = Announcement::parse(&row.announcement)?;
    let action_type = RuleActionType::parse(&row.action_type)?;
    let action = parse_rule_action(
        action_type,
        row.action_value,
        row.max_discounted_units,
        row.applies_to_shipping,
        &row.free_shipping_methods,
    )?;
    let conditions = parse_conditions(&row.conditions)?;
    Ok(PromotionRuleInput {
        rule_id: row.id,
        label,
        priority: row.priority,
        created_at: row.created_at,
        updated_at: row.updated_at,
        stop_further_rules: row.stop_further_rules,
        announcement,
        is_announced: row.offer_class == "announced",
        generation: row.offer_generation,
        action,
        conditions,
        coupon_id,
        coupon_code,
        uses_per_customer: row.uses_per_customer,
        uses_per_guest_email: row.uses_per_guest_email,
    })
}

struct InMemoryDraftRule {
    replaces_rule_id: Option<Uuid>,
    rule: PromotionRuleInput,
    coupon_mode: CouponMode,
    customer_group_ids: Vec<Uuid>,
    coupon_code_normalized: Option<String>,
    coupon_code_display: Option<String>,
    /// Frozen or provisional reference by product, for an announced draft.
    references: BTreeMap<Uuid, LineReference>,
}

/// Evaluate all active automatic rules and the cart's optional coupon code inside an active SQL
/// transaction, using the exact same price basis as `tax::calculate_cart_totals`.
#[allow(clippy::too_many_arguments)]
pub async fn evaluate_cart_promotions_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    store_locale: &str,
    currency: CurrencyCode,
    minor_units: u32,
    channel_tax_included: bool,
    seller: &SellerTaxProfile,
    customer_id: Option<Uuid>,
    customer_group_override: Option<Uuid>,
    eval_now: OffsetDateTime,
    cart_coupon_code_raw: Option<&str>,
    requires_shipping: bool,
    has_explicit_destination: bool,
    destination_country: &str,
    destination_postcode: &str,
    selected_shipping: Option<(&str, &str)>,
    raw_shipping_amount: Decimal,
    lines: &[PromotionsLineMeta],
) -> Result<EvaluatedCartPromotions, GelyanError> {
    evaluate_cart_promotions_with_draft_in_tx(
        tx,
        channel_id,
        store_locale,
        currency,
        minor_units,
        channel_tax_included,
        seller,
        customer_id,
        customer_group_override,
        eval_now,
        cart_coupon_code_raw,
        requires_shipping,
        has_explicit_destination,
        destination_country,
        destination_postcode,
        selected_shipping,
        raw_shipping_amount,
        lines,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn evaluate_cart_promotions_with_draft_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    channel_id: Uuid,
    store_locale: &str,
    currency: CurrencyCode,
    minor_units: u32,
    channel_tax_included: bool,
    seller: &SellerTaxProfile,
    customer_id: Option<Uuid>,
    customer_group_override: Option<Uuid>,
    eval_now: OffsetDateTime,
    cart_coupon_code_raw: Option<&str>,
    requires_shipping: bool,
    has_explicit_destination: bool,
    destination_country: &str,
    destination_postcode: &str,
    selected_shipping: Option<(&str, &str)>,
    raw_shipping_amount: Decimal,
    lines: &[PromotionsLineMeta],
    in_memory_draft: Option<&InMemoryDraftRule>,
) -> Result<EvaluatedCartPromotions, GelyanError> {
    let (customer_group_id, verified_customer_id) = match customer_group_override {
        Some(gid) => (gid, None),
        None => resolve_effective_customer_group_tx(tx, channel_id, customer_id).await?,
    };
    let cust_subject_key = verified_customer_id.map(customer_subject_key);
    let replaced_rule_id = in_memory_draft.and_then(|d| d.replaces_rule_id);

    // 1. Load active automatic rules for this channel, customer group, and instant.
    let auto_rows = sqlx::query(
        r#"
        SELECT
            r.id, r.name, r.label_i18n, r.announcement, r.priority, r.stop_further_rules,
            r.action_type, r.max_discounted_units, r.applies_to_shipping,
            r.free_shipping_methods, r.conditions, r.uses_per_customer, r.uses_per_guest_email,
            r.created_at, r.updated_at, r.offer_class, r.offer_generation,
            COALESCE((SELECT st.action_value FROM cart_offer_steps st
                      WHERE st.campaign_id = r.id AND st.generation = r.offer_generation
                        AND st.starts_at <= $2 AND st.ends_at > $2), r.action_value) AS action_value,
            COALESCE(uc.uses, 0) AS subject_uses
        FROM sales_rules r
        JOIN sales_rule_customer_groups g ON g.rule_id = r.id
        -- The shopper's own counters come with the rules, in one query (review P14E-015).
        LEFT JOIN sales_rule_usage_counters uc
          ON uc.rule_id = r.id AND uc.subject_key = $4
        WHERE r.channel_id = $1
          AND r.is_active = TRUE
          AND r.coupon_mode = 'automatic'
          AND r.valid_period @> $2
          AND g.customer_group_id = $3
        ORDER BY r.priority ASC, r.created_at ASC, r.id ASC
        "#,
    )
    .bind(channel_id)
    .bind(eval_now)
    .bind(customer_group_id)
    .bind(cust_subject_key.as_ref().map(|k| k.as_slice()))
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut candidate_rules: Vec<PromotionRuleInput> = Vec::with_capacity(auto_rows.len() + 2);
    for r in auto_rows {
        let row = db_rule_from_row(&r)?;
        if replaced_rule_id == Some(row.id) {
            continue;
        }
        if let (Some(max_per_cust), Some(_)) = (row.uses_per_customer, cust_subject_key.as_ref()) {
            let used: i32 = r.try_get("subject_uses").map_err(db_err)?;
            if used >= max_per_cust {
                continue;
            }
        }
        candidate_rules.push(build_promotion_rule_input(&row, store_locale, None, None)?);
    }

    if let Some(draft) = in_memory_draft
        && draft.coupon_mode == CouponMode::Automatic
        && draft.customer_group_ids.contains(&customer_group_id)
    {
        candidate_rules.push(draft.rule.clone());
    }

    // 2. Validate cart coupon code (if present). Automatically clear ONLY if invalid, expired, or exhausted (`§5`).
    let mut persisted_coupon_code: Option<String> = None;
    let mut coupon_auto_removed = false;
    let mut coupon_exhausted = false;
    let mut cart_coupon_rule_id: Option<Uuid> = None;

    if let Some(raw_code) = cart_coupon_code_raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok((_, normalized)) = normalize_coupon_code(raw_code) {
            let matched_draft = in_memory_draft.filter(|draft| {
                draft.coupon_mode != CouponMode::Automatic
                    && draft.coupon_code_normalized.as_deref() == Some(normalized.as_str())
            });

            if let Some(draft) = matched_draft {
                if draft.customer_group_ids.contains(&customer_group_id) {
                    let stored_code = draft
                        .coupon_code_display
                        .clone()
                        .unwrap_or_else(|| normalized.clone());
                    persisted_coupon_code = Some(stored_code.clone());
                    cart_coupon_rule_id = Some(draft.rule.rule_id);
                    let mut rule = draft.rule.clone();
                    rule.coupon_code = Some(stored_code);
                    candidate_rules.push(rule);
                } else {
                    coupon_auto_removed = true;
                }
            } else {
                let coupon_row = sqlx::query(
                    r#"
                    SELECT
                        c.id AS coupon_id,
                        c.code AS coupon_code,
                        c.usage_limit,
                        c.times_used,
                        r.id, r.name, r.label_i18n, r.announcement, r.priority, r.stop_further_rules,
                        r.action_type, r.max_discounted_units, r.applies_to_shipping,
                        r.free_shipping_methods, r.conditions, r.uses_per_customer, r.uses_per_guest_email,
                        r.created_at, r.updated_at, r.offer_class, r.offer_generation,
                        COALESCE((SELECT st.action_value FROM cart_offer_steps st
                                  WHERE st.campaign_id = r.id AND st.generation = r.offer_generation
                                    AND st.starts_at <= $3 AND st.ends_at > $3), r.action_value) AS action_value
                    FROM sales_rule_coupons c
                    JOIN sales_rules r ON r.id = c.rule_id
                    JOIN sales_rule_customer_groups g ON g.rule_id = r.id
                    WHERE c.channel_id = $1
                      AND c.code_normalized = $2
                      AND r.coupon_mode <> 'automatic'
                      AND r.is_active = TRUE
                      AND r.valid_period @> $3
                      AND g.customer_group_id = $4
                    "#,
                )
                .bind(channel_id)
                .bind(&normalized)
                .bind(eval_now)
                .bind(customer_group_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_err)?;

                if let Some(r) = coupon_row {
                    let rule_row = db_rule_from_row(&r)?;
                    if replaced_rule_id == Some(rule_row.id) {
                        coupon_auto_removed = true;
                    } else {
                        let coupon_id: Uuid = r.try_get("coupon_id").map_err(db_err)?;
                        let stored_code: String = r.try_get("coupon_code").map_err(db_err)?;
                        let usage_limit: Option<i32> = r.try_get("usage_limit").map_err(db_err)?;
                        let times_used: i32 = r.try_get("times_used").map_err(db_err)?;

                        let global_exhausted = usage_limit.is_some_and(|lim| times_used >= lim);
                        let customer_exhausted = if let (Some(max_per_cust), Some(sub_key)) =
                            (rule_row.uses_per_customer, cust_subject_key)
                        {
                            let used: i32 = sqlx::query_scalar(
                                "SELECT COALESCE((SELECT uses FROM sales_rule_usage_counters WHERE rule_id = $1 AND subject_key = $2), 0)",
                            )
                            .bind(rule_row.id)
                            .bind(sub_key.as_slice())
                            .fetch_one(&mut **tx)
                            .await
                            .map_err(db_err)?;
                            used >= max_per_cust
                        } else {
                            false
                        };

                        if global_exhausted || customer_exhausted {
                            coupon_auto_removed = true;
                            coupon_exhausted = true;
                        } else {
                            persisted_coupon_code = Some(stored_code.clone());
                            cart_coupon_rule_id = Some(rule_row.id);
                            candidate_rules.push(build_promotion_rule_input(
                                &rule_row,
                                store_locale,
                                Some(coupon_id),
                                Some(stored_code),
                            )?);
                        }
                    }
                } else {
                    coupon_auto_removed = true;
                }
            }
        } else {
            coupon_auto_removed = true;
        }
    }

    // Fast path: zero candidate rules -> zero line-metadata or Omnibus queries.
    if candidate_rules.is_empty() {
        let zero = Decimal::new(0, minor_units);
        return Ok(EvaluatedCartPromotions {
            calc: PromotionCalcOutput {
                line_discounts: vec![zero; lines.len()],
                shipping_discount: zero,
                applied_rules: Vec::new(),
                usage_targets: Vec::new(),
                coupon_status: None,
                pending_rules: Vec::new(),
            },
            persisted_coupon_code,
            coupon_auto_removed,
            coupon_exhausted,
            references_valid_until: None,
        });
    }

    let (cats_by_product, attrs_by_product) =
        load_product_categories_and_attributes_tx(tx, lines).await?;

    let drafted = in_memory_draft.map(|draft| draft.rule.rule_id);
    let announced: Vec<(Uuid, i64)> = candidate_rules
        .iter()
        .filter(|rule| rule.is_announced && Some(rule.rule_id) != drafted)
        .map(|rule| (rule.rule_id, rule.generation))
        .collect();
    let mut products: Vec<Uuid> = lines.iter().map(|line| line.product_id).collect();
    products.sort_unstable();
    products.dedup();
    let references = cart_references(
        tx,
        channel_id,
        customer_group_id,
        has_explicit_destination.then_some((destination_country, destination_postcode)),
        &products,
        &announced,
    )
    .await?;

    let mut promo_lines = Vec::with_capacity(lines.len());
    for l in lines {
        let mut line_references = references.of_product(l.product_id);
        if let Some(draft) = in_memory_draft
            && let Some(reference) = draft.references.get(&l.product_id)
        {
            line_references.insert(draft.rule.rule_id, *reference);
        }
        let eff_unit = effective_unit_price(
            l.raw_unit_price,
            l.price_tax_included,
            channel_tax_included,
            l.origin_tax_rate,
            &l.dest_tax,
            seller,
            minor_units,
        );
        let raw_line_total = round_currency(eff_unit * l.qty, minor_units);

        // Categories: union of product's own categories (with ancestors) and configurable parent's categories (with ancestors).
        let mut category_ids = cats_by_product
            .get(&l.product_id)
            .cloned()
            .unwrap_or_default();
        if let Some(pid) = l.parent_product_id
            && let Some(parent_cats) = cats_by_product.get(&pid)
        {
            category_ids.extend(parent_cats.iter().copied());
        }

        // Attributes: parent attributes merged with variant's own attributes (variant overrides parent).
        let mut attribute_options = l
            .parent_product_id
            .and_then(|pid| attrs_by_product.get(&pid))
            .cloned()
            .unwrap_or_default();
        if let Some(own_attrs) = attrs_by_product.get(&l.product_id) {
            for (k, v) in own_attrs {
                attribute_options.insert(k.clone(), v.clone());
            }
        }

        promo_lines.push(PromotionLineInput {
            item_id: l.item_id,
            product_id: l.product_id,
            sku: l.sku.clone(),
            qty: l.qty,
            eff_unit_price: eff_unit,
            raw_line_total,
            is_on_sale: l.is_on_sale,
            category_ids,
            attribute_options,
            references: line_references,
        });
    }

    let mut calc = evaluate_cart_promotions(&PromotionCalcInput {
        currency,
        minor_units,
        locale: store_locale.to_owned(),
        requires_shipping,
        has_explicit_destination,
        destination_country: destination_country.to_owned(),
        selected_shipping: selected_shipping.map(|(c, m)| (c.to_owned(), m.to_owned())),
        raw_shipping_amount,
        lines: promo_lines,
        rules: candidate_rules,
        cart_coupon_rule_id,
        cart_coupon_code: persisted_coupon_code.clone(),
    })?;
    for rule in &mut calc.applied_rules {
        rule.amounts_tax_included = Some(channel_tax_included);
    }

    Ok(EvaluatedCartPromotions {
        calc,
        persisted_coupon_code,
        coupon_auto_removed,
        coupon_exhausted,
        references_valid_until: references.valid_until,
    })
}

fn db_rule_from_row(r: &sqlx::postgres::PgRow) -> Result<DbRuleRow, GelyanError> {
    Ok(DbRuleRow {
        id: r.try_get("id").map_err(db_err)?,
        name: r.try_get("name").map_err(db_err)?,
        label_i18n: r.try_get("label_i18n").map_err(db_err)?,
        announcement: r.try_get("announcement").map_err(db_err)?,
        priority: r.try_get("priority").map_err(db_err)?,
        stop_further_rules: r.try_get("stop_further_rules").map_err(db_err)?,
        action_type: r.try_get("action_type").map_err(db_err)?,
        action_value: r.try_get("action_value").map_err(db_err)?,
        max_discounted_units: r.try_get("max_discounted_units").map_err(db_err)?,
        applies_to_shipping: r.try_get("applies_to_shipping").map_err(db_err)?,
        free_shipping_methods: r.try_get("free_shipping_methods").map_err(db_err)?,
        conditions: r.try_get("conditions").map_err(db_err)?,
        uses_per_customer: r.try_get("uses_per_customer").map_err(db_err)?,
        uses_per_guest_email: r.try_get("uses_per_guest_email").map_err(db_err)?,
        created_at: r.try_get("created_at").map_err(db_err)?,
        updated_at: r.try_get("updated_at").map_err(db_err)?,
        offer_class: r.try_get("offer_class").map_err(db_err)?,
        offer_generation: r.try_get("offer_generation").map_err(db_err)?,
    })
}

// ============================================================================
// Storefront Coupon Validation & Hourly Brute-Force Protection (§5, §10)
// ============================================================================

pub(crate) fn coupon_invalid_err() -> GelyanError {
    GelyanError::Validation {
        code: "coupon_invalid".to_owned(),
        message: "Ce code promo n’est pas valide.".to_owned(),
        fields: BTreeMap::from([("code".to_owned(), vec!["Code promo invalide.".to_owned()])]),
    }
}

fn coupon_expired_err() -> GelyanError {
    GelyanError::Validation {
        code: "coupon_expired".to_owned(),
        message: "Ce code promo est expiré.".to_owned(),
        fields: BTreeMap::from([("code".to_owned(), vec!["Code promo expiré.".to_owned()])]),
    }
}

pub(crate) fn coupon_exhausted_apply_err() -> GelyanError {
    GelyanError::Validation {
        code: "coupon_usage_exhausted".to_owned(),
        message: "Ce code promo a atteint sa limite d’utilisation.".to_owned(),
        fields: BTreeMap::from([(
            "code".to_owned(),
            vec!["Ce code promo n’est plus disponible.".to_owned()],
        )]),
    }
}

fn too_many_attempts_err(retry_after_secs: u64) -> GelyanError {
    GelyanError::TooManyRequests {
        code: "too_many_attempts".to_owned(),
        message: "Trop de tentatives de code promo. Veuillez patienter avant de réessayer."
            .to_owned(),
        retry_after_secs: Some(retry_after_secs),
    }
}

/// Validate a storefront coupon submission under hourly brute-force limits (`10/cart/h`, `30/IP/h`),
/// returning the stored coupon code ready to persist on `carts.coupon_code`.
///
/// Guarantees:
/// - Never logs the submitted code or client IP.
/// - Atomic reserve-before-check, release-on-success prevents concurrent brute-force races.
/// - Returns identical `422 coupon_invalid` for unknown, other-channel, inactive, not-yet-started,
///   and wrong-customer-group codes (zero enumeration).
#[allow(clippy::too_many_arguments)]
pub async fn validate_and_resolve_storefront_coupon(
    pool: &PgPool,
    throttle_key: &ThrottleKey,
    cart_id: Uuid,
    channel_id: Uuid,
    customer_id: Option<Uuid>,
    client_ip: IpAddr,
    raw_code: &str,
    now_override: Option<OffsetDateTime>,
) -> Result<String, GelyanError> {
    let now = now_override.unwrap_or_else(OffsetDateTime::now_utc);
    let cart_subject = throttle_key.subject("coupon_cart", channel_id, &cart_id.to_string());
    let ip_prefix = normalize_throttle_ip(client_ip);
    let ip_subject = throttle_key.subject("coupon_ip", channel_id, &ip_prefix);

    let reservation = match throttle::reserve_fixed_window_pair(
        pool,
        (&cart_subject, COUPON_ATTEMPTS_PER_CART_HOUR),
        (&ip_subject, COUPON_ATTEMPTS_PER_IP_HOUR),
        COUPON_THROTTLE_WINDOW,
        now,
    )
    .await
    .map_err(crate::accounts::AccountError::into_gelyan)?
    {
        Ok(reservation) => reservation,
        Err(wait) => return Err(too_many_attempts_err(wait)),
    };

    let (_, normalized) = match normalize_coupon_code(raw_code) {
        Ok(pair) => pair,
        Err(_) => return Err(coupon_invalid_err()),
    };

    let mut tx = pool.begin().await.map_err(db_err)?;
    let eval_now = match now_override {
        Some(ts) => ts,
        None => sqlx::query_scalar::<_, OffsetDateTime>("SELECT cart_offer_clock()")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?,
    };
    let (customer_group_id, verified_customer_id) =
        resolve_effective_customer_group_tx(&mut tx, channel_id, customer_id).await?;

    let row = sqlx::query(
        r#"
        SELECT
            c.code,
            c.usage_limit,
            c.times_used,
            r.id AS rule_id,
            r.is_active,
            lower(r.valid_period) AS valid_from,
            CASE WHEN upper_inf(r.valid_period) THEN NULL ELSE upper(r.valid_period) END AS valid_to,
            r.uses_per_customer,
            EXISTS (
                SELECT 1 FROM sales_rule_customer_groups g
                WHERE g.rule_id = r.id AND g.customer_group_id = $3
            ) AS group_matches
        FROM sales_rule_coupons c
        JOIN sales_rules r ON r.id = c.rule_id
        WHERE c.channel_id = $1
          AND c.code_normalized = $2
          AND r.coupon_mode <> 'automatic'
        "#,
    )
    .bind(channel_id)
    .bind(&normalized)
    .bind(customer_group_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let Some(row) = row else {
        tx.rollback().await.map_err(db_err)?;
        return Err(coupon_invalid_err());
    };

    let is_active: bool = row.try_get("is_active").map_err(db_err)?;
    let group_matches: bool = row.try_get("group_matches").map_err(db_err)?;
    let valid_from: OffsetDateTime = row.try_get("valid_from").map_err(db_err)?;
    let valid_to: Option<OffsetDateTime> = row.try_get("valid_to").map_err(db_err)?;

    // Non-enumeration: inactive, wrong group, or not-yet-started MUST look identical to unknown.
    if !is_active || !group_matches || eval_now < valid_from {
        tx.rollback().await.map_err(db_err)?;
        return Err(coupon_invalid_err());
    }

    if valid_to.is_some_and(|end| eval_now >= end) {
        tx.rollback().await.map_err(db_err)?;
        return Err(coupon_expired_err());
    }

    let usage_limit: Option<i32> = row.try_get("usage_limit").map_err(db_err)?;
    let times_used: i32 = row.try_get("times_used").map_err(db_err)?;
    if usage_limit.is_some_and(|lim| times_used >= lim) {
        tx.rollback().await.map_err(db_err)?;
        return Err(coupon_exhausted_apply_err());
    }

    let rule_id: Uuid = row.try_get("rule_id").map_err(db_err)?;
    let uses_per_customer: Option<i32> = row.try_get("uses_per_customer").map_err(db_err)?;
    if let (Some(max_per_cust), Some(cid)) = (uses_per_customer, verified_customer_id) {
        let sub_key = customer_subject_key(cid);
        let used: i32 = sqlx::query_scalar(
            "SELECT COALESCE((SELECT uses FROM sales_rule_usage_counters WHERE rule_id = $1 AND subject_key = $2), 0)",
        )
        .bind(rule_id)
        .bind(sub_key.as_slice())
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        if used >= max_per_cust {
            tx.rollback().await.map_err(db_err)?;
            return Err(coupon_exhausted_apply_err());
        }
    }

    let stored_code: String = row.try_get("code").map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;

    // Valid code: release the reserved failure slot so valid codes do not count toward brute-force cap.
    let _ = throttle::release_fixed_window_pair(pool, &reservation, now).await;

    Ok(stored_code)
}

// ============================================================================
// PlaceOrder Usage Reservation, Payment Consumption & Cancel/Expiry Release (§6)
// ============================================================================

/// Reserved usage record returned by [`lock_and_increment_usage_counters_tx`] and persisted into
/// `sales_rule_usages` once the `orders` row has been inserted.
#[derive(Debug, Clone)]
pub struct ReservedUsageRecord {
    pub rule_id: Uuid,
    pub coupon_id: Option<Uuid>,
    pub subject_key: Option<[u8; 32]>,
    pub is_guest_subject: bool,
}

/// Phase 1 of `PlaceOrder`: lock and increment coupon & per-subject counters **STRICTLY BEFORE**
/// locking `inventory_items` (`docs/specs/cart-price-rules-and-coupons.md §6`).
///
/// Global lock order enforced everywhere:
///   1. `sales_rule_coupons` rows sorted by `id ASC` (`FOR UPDATE`)
///   2. applied `sales_rules` rows sorted by `id ASC` (`FOR SHARE`, version re-check)
///   3. `sales_rule_usage_counters` rows sorted by `(rule_id ASC, subject_key ASC)` (`FOR UPDATE`)
///   4. (Caller proceeds to `inventory_items` sorted by `(product_id ASC, source_code ASC)`)
pub async fn lock_and_increment_usage_counters_tx(
    tx: &mut Transaction<'_, Postgres>,
    targets: &[AppliedRuleUsageTarget],
    customer_id: Option<Uuid>,
    guest_email: &str,
    guest_subject_key: Option<&CouponSubjectKey>,
    eval_now: OffsetDateTime,
) -> Result<Vec<ReservedUsageRecord>, GelyanError> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }

    // 1. Lock all coupon rows in ascending `coupon_id` order and read their current code and usage.
    let mut coupon_targets: Vec<&AppliedRuleUsageTarget> =
        targets.iter().filter(|t| t.coupon_id.is_some()).collect();
    coupon_targets.sort_by_key(|t| t.coupon_id);
    coupon_targets.dedup_by_key(|t| t.coupon_id);

    let changed = || GelyanError::Conflict {
        code: "cart_changed".to_owned(),
        message: "the coupon or its rule changed while the order was placed; reload the cart"
            .to_owned(),
    };
    let mut coupon_usage: Vec<(Uuid, Option<i32>, i32)> = Vec::with_capacity(coupon_targets.len());
    for target in &coupon_targets {
        let Some(coupon_id) = target.coupon_id.as_ref() else {
            continue;
        };
        // Only the coupon row is read here. After waiting for a lock, PostgreSQL re-reads the
        // locked row but keeps the joined rows of the statement's first snapshot, so the rule is
        // read by a separate statement below (review P14E-041).
        let row = sqlx::query(
            "SELECT code, usage_limit, times_used FROM sales_rule_coupons WHERE id = $1 FOR UPDATE",
        )
        .bind(*coupon_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?;

        let Some(row) = row else {
            return Err(GelyanError::Conflict {
                code: "coupon_usage_exhausted".to_owned(),
                message: "the applied coupon is no longer available".to_owned(),
            });
        };
        // A rename that committed after the cart was priced keeps the row id: refuse instead of
        // debiting a code the shopper never entered (review P14E-009). `cart_changed` makes the
        // storefront reload the cart and show the new total before a new attempt.
        let locked_code: String = row.try_get("code").map_err(db_err)?;
        if target.coupon_code.as_deref() != Some(locked_code.as_str()) {
            return Err(changed());
        }
        let usage_limit: Option<i32> = row.try_get("usage_limit").map_err(db_err)?;
        let times_used: i32 = row.try_get("times_used").map_err(db_err)?;
        coupon_usage.push((*coupon_id, usage_limit, times_used));
    }

    // 1b. Read every applied rule in a fresh statement (READ COMMITTED: a new snapshot, taken after
    // the coupon locks above) and hold it `FOR SHARE` until commit. `FOR SHARE` conflicts with the
    // `FOR NO KEY UPDATE` / `UPDATE` of every Admin write, so no edit or deactivation can commit
    // between this check and the order. Admin writes lock coupons before the rule, which keeps the
    // order coupons → rules everywhere (review P14E-041).
    let mut rule_ids: Vec<Uuid> = targets.iter().map(|t| t.rule_id).collect();
    rule_ids.sort();
    rule_ids.dedup();
    let rule_rows: Vec<(Uuid, OffsetDateTime, bool, bool)> = sqlx::query_as(
        r#"
        SELECT id, updated_at, is_active, (valid_period @> $2) AS in_window
        FROM sales_rules
        WHERE id = ANY($1)
        ORDER BY id
        FOR SHARE
        "#,
    )
    .bind(&rule_ids)
    .bind(eval_now)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    let rules_now: HashMap<Uuid, (OffsetDateTime, bool, bool)> = rule_rows
        .into_iter()
        .map(|(id, updated_at, active, in_window)| (id, (updated_at, active, in_window)))
        .collect();
    for t in targets {
        match rules_now.get(&t.rule_id) {
            Some((version, _, _)) if *version == t.rule_updated_at => {}
            _ => return Err(changed()),
        }
    }

    for target in &coupon_targets {
        let Some(coupon_id) = target.coupon_id else {
            continue;
        };
        let Some((_, usage_limit, times_used)) =
            coupon_usage.iter().find(|(id, _, _)| *id == coupon_id)
        else {
            continue;
        };
        let (is_active, in_window) = rules_now
            .get(&target.rule_id)
            .map_or((false, false), |(_, a, w)| (*a, *w));
        if !is_active || !in_window || usage_limit.is_some_and(|lim| *times_used >= lim) {
            return Err(GelyanError::Conflict {
                code: "coupon_usage_exhausted".to_owned(),
                message: "the coupon usage limit has been reached".to_owned(),
            });
        }

        sqlx::query("UPDATE sales_rule_coupons SET times_used = times_used + 1 WHERE id = $1")
            .bind(coupon_id)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
    }

    // 2. Build & lock per-subject counter rows in ascending `(rule_id, subject_key)` order.
    struct SubjectCounterWork {
        rule_id: Uuid,
        subject_key: [u8; 32],
        limit: i32,
        is_guest: bool,
        /// `true` for the rule reached through the cart's code, `false` for an automatic rule.
        has_code: bool,
    }
    let mut counter_work: Vec<SubjectCounterWork> = Vec::new();
    let mut subject_by_rule: HashMap<Uuid, ([u8; 32], bool)> = HashMap::new();

    for t in targets {
        match customer_id {
            Some(cid) => {
                if let Some(limit) = t.uses_per_customer {
                    let key = customer_subject_key(cid);
                    subject_by_rule.insert(t.rule_id, (key, false));
                    counter_work.push(SubjectCounterWork {
                        rule_id: t.rule_id,
                        subject_key: key,
                        limit,
                        is_guest: false,
                        has_code: t.coupon_id.is_some(),
                    });
                }
            }
            None => {
                if let Some(limit) = t.uses_per_guest_email {
                    let key_deriver = guest_subject_key.ok_or_else(|| GelyanError::Internal {
                        message: "missing CouponSubjectKey for per-guest-email usage limit"
                            .to_owned(),
                    })?;
                    let key = key_deriver.for_guest_email(guest_email);
                    subject_by_rule.insert(t.rule_id, (key, true));
                    counter_work.push(SubjectCounterWork {
                        rule_id: t.rule_id,
                        subject_key: key,
                        limit,
                        is_guest: true,
                        has_code: t.coupon_id.is_some(),
                    });
                }
            }
        }
    }

    counter_work.sort_by(|a, b| {
        a.rule_id
            .cmp(&b.rule_id)
            .then_with(|| a.subject_key.cmp(&b.subject_key))
    });

    for work in &counter_work {
        sqlx::query(
            r#"
            INSERT INTO sales_rule_usage_counters (rule_id, subject_key, uses, updated_at)
            VALUES ($1, $2, 0, now())
            ON CONFLICT (rule_id, subject_key) DO NOTHING
            "#,
        )
        .bind(work.rule_id)
        .bind(work.subject_key.as_slice())
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

        let current_uses: i32 = sqlx::query_scalar(
            "SELECT uses FROM sales_rule_usage_counters WHERE rule_id = $1 AND subject_key = $2 FOR UPDATE",
        )
        .bind(work.rule_id)
        .bind(work.subject_key.as_slice())
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;

        if current_uses >= work.limit {
            // Only the code's own rule says `coupon_usage_exhausted`: the storefront then drops the
            // code from the cart. An automatic rule has no code to drop (counter-review CC-04).
            let code = if work.has_code {
                "coupon_usage_exhausted"
            } else {
                "promotion_usage_exhausted"
            };
            return Err(GelyanError::Conflict {
                code: code.to_owned(),
                message: "the per-customer usage limit for this promotion has been reached"
                    .to_owned(),
            });
        }

        sqlx::query(
            "UPDATE sales_rule_usage_counters SET uses = uses + 1, updated_at = now() WHERE rule_id = $1 AND subject_key = $2",
        )
        .bind(work.rule_id)
        .bind(work.subject_key.as_slice())
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
        let _ = work.is_guest;
    }

    // Build ledger records for every applied rule (so used rules cannot be deleted even without limits).
    let mut records = Vec::with_capacity(targets.len());
    for t in targets {
        let (sub_key, is_guest) = subject_by_rule
            .get(&t.rule_id)
            .map_or((None, false), |(k, g)| (Some(*k), *g));
        records.push(ReservedUsageRecord {
            rule_id: t.rule_id,
            coupon_id: t.coupon_id,
            subject_key: sub_key,
            is_guest_subject: is_guest,
        });
    }

    Ok(records)
}

/// Insert `sales_rule_usages` rows (`status = 'reserved'`) after `INSERT INTO orders` in Phase 1.
pub async fn record_reserved_usages_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    records: &[ReservedUsageRecord],
) -> Result<(), GelyanError> {
    for rec in records {
        sqlx::query(
            r#"
            INSERT INTO sales_rule_usages (
                rule_id, coupon_id, order_id, subject_key, is_guest_subject, status
            )
            VALUES ($1, $2, $3, $4, $5, 'reserved')
            "#,
        )
        .bind(rec.rule_id)
        .bind(rec.coupon_id)
        .bind(order_id)
        .bind(rec.subject_key.as_ref().map(|k| k.as_slice()))
        .bind(rec.is_guest_subject)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }
    Ok(())
}

/// Mark all `reserved` usages of `order_id` as `consumed` inside the payment settlement transaction
/// (bank transfer confirmation or Stripe webhook). Refunds never revert `consumed` usages (`§6`).
pub async fn consume_order_usages_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query(
        r#"
        UPDATE sales_rule_usages
        SET status = 'consumed', updated_at = now()
        WHERE order_id = $1
          AND status = 'reserved'
        "#,
    )
    .bind(order_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Release all `reserved` usages of a canceled/expired unpaid order in the SAME transaction as
/// stock release, strictly **BEFORE** locking `inventory_items`, following the exact global lock
/// order (1. `sales_rule_coupons` ASC `id`, 2. `sales_rule_usage_counters` ASC `(rule_id, subject_key)`).
///
/// Called strictly behind the winning conditional `UPDATE orders ... RETURNING id` gate so a race
/// between cancellation and expiration releases each usage **exactly once** (`§6`, P3).
type ReservedUsageRow = (Uuid, Uuid, Option<Uuid>, Option<Vec<u8>>);

pub async fn release_order_usages_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
) -> Result<(), GelyanError> {
    let usages: Vec<ReservedUsageRow> = sqlx::query_as(
        r#"
        SELECT id, rule_id, coupon_id, subject_key
        FROM sales_rule_usages
        WHERE order_id = $1
          AND status = 'reserved'
        ORDER BY id ASC
        FOR UPDATE
        "#,
    )
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    if usages.is_empty() {
        return Ok(());
    }

    // 1. Lock & decrement coupons in ascending `coupon_id` order.
    let mut coupon_ids: Vec<Uuid> = usages.iter().filter_map(|(_, _, cid, _)| *cid).collect();
    coupon_ids.sort();
    coupon_ids.dedup();
    for coupon_id in coupon_ids {
        sqlx::query(
            "UPDATE sales_rule_coupons SET times_used = times_used - 1 WHERE id = $1 AND times_used > 0",
        )
        .bind(coupon_id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    // 2. Lock & decrement per-subject counters in ascending `(rule_id, subject_key)` order.
    let mut counters: Vec<(Uuid, Vec<u8>)> = usages
        .iter()
        .filter_map(|(_, rule_id, _, sub)| sub.clone().map(|k| (*rule_id, k)))
        .collect();
    counters.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    counters.dedup();
    for (rule_id, subject_key) in counters {
        sqlx::query(
            "UPDATE sales_rule_usage_counters SET uses = uses - 1, updated_at = now() WHERE rule_id = $1 AND subject_key = $2 AND uses > 0",
        )
        .bind(rule_id)
        .bind(subject_key.as_slice())
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    // 3. Mark ledger rows released (one-way terminal state enforced by SQL trigger).
    let usage_ids: Vec<Uuid> = usages.into_iter().map(|(id, _, _, _)| id).collect();
    sqlx::query(
        r#"
        UPDATE sales_rule_usages
        SET status = 'released', updated_at = now()
        WHERE id = ANY($1)
          AND status = 'reserved'
        "#,
    )
    .bind(&usage_ids)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    Ok(())
}

// ============================================================================
// Admin CRUD, Customer Groups, Coupon Listing, Batch Queue & Simulation (§9)
// ============================================================================

/// List all customer groups (`guest`, `retail`, `b2b`, ...) for Admin rule configuration & simulation.
pub async fn list_customer_groups(pool: &PgPool) -> Result<Vec<CustomerGroupView>, GelyanError> {
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, code, name FROM customer_groups ORDER BY CASE code WHEN 'guest' THEN 0 WHEN 'retail' THEN 1 ELSE 2 END, name ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok(rows
        .into_iter()
        .map(|(id, code, name)| CustomerGroupView { id, code, name })
        .collect())
}

struct ValidatedStep {
    starts_at: OffsetDateTime,
    ends_at: OffsetDateTime,
    action_value: Decimal,
}

struct ValidatedRulePayload {
    channel_id: Uuid,
    channel_timezone: String,
    currency_code: CurrencyCode,
    minor_units: u32,
    name: String,
    label_i18n: BTreeMap<String, String>,
    is_active: bool,
    valid_from: OffsetDateTime,
    valid_to: Option<OffsetDateTime>,
    coupon_mode: CouponMode,
    announcement: Announcement,
    personal_reason: Option<PersonalReason>,
    individual_distribution_confirmed: bool,
    progressive_steps: Vec<ValidatedStep>,
    priority: i32,
    stop_further_rules: bool,
    action_type: RuleActionType,
    action_value: Decimal,
    max_discounted_units: Option<i32>,
    applies_to_shipping: bool,
    free_shipping_methods: Vec<FreeShippingMethodRef>,
    conditions: RuleConditions,
    customer_group_ids: Vec<Uuid>,
    uses_per_customer: Option<i32>,
    uses_per_guest_email: Option<i32>,
    single_coupon: Option<(String, String, Option<i32>)>,
}

const LABEL_CONTROL_CHARS_MESSAGE: &str = "Le libellé doit compter au plus 160 caractères, sans caractère de contrôle (tabulation, retour à la ligne…).";

/// A rule name or customer label: no control character at all (they have no place in a one-line
/// label) and only characters XML 1.0 accepts, since the label is printed on Factur-X invoices.
fn is_printable_label(value: &str) -> bool {
    value
        .chars()
        .all(|ch| !ch.is_control() && crate::accounting::facturx::is_xml_char(ch))
}

async fn validate_upsert_input_tx(
    tx: &mut Transaction<'_, Postgres>,
    input: &UpsertSalesRuleInput,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<ValidatedRulePayload, GelyanError> {
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let channel_row: Option<(String, String, i16)> = sqlx::query_as(
        r#"
        SELECT le.timezone, ch.base_currency, cur.minor_units
        FROM channels ch
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        JOIN currencies cur ON cur.code = ch.base_currency
        WHERE ch.id = $1
        "#,
    )
    .bind(input.channel_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let Some((channel_timezone, currency_raw, minor_raw)) = channel_row else {
        fields.insert(
            "channel_id".to_owned(),
            vec!["channel not found".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid cart price rule".to_owned(),
            fields,
        });
    };
    let currency_code = parse_currency(&currency_raw)?;
    let minor_units = minor_raw as u32;

    let name = input.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 160 {
        fields.insert(
            "name".to_owned(),
            vec!["must be between 1 and 160 characters".to_owned()],
        );
    } else if !is_printable_label(&name) {
        fields.insert(
            "name".to_owned(),
            vec![LABEL_CONTROL_CHARS_MESSAGE.to_owned()],
        );
    }

    let mut label_i18n = BTreeMap::new();
    for (k, v) in &input.label_i18n {
        let key = k.trim();
        let val = v.trim();
        if !key.is_empty() && !val.is_empty() {
            // The customer label is frozen on the order and becomes the Factur-X BT-139 reason: a
            // control character accepted here would make that invoice impossible to render
            // (review P14E-002).
            if !is_printable_label(val) || val.chars().count() > 160 {
                fields.insert(
                    "label_i18n".to_owned(),
                    vec![LABEL_CONTROL_CHARS_MESSAGE.to_owned()],
                );
            }
            label_i18n.insert(key.to_owned(), val.to_owned());
        }
    }
    if label_i18n.is_empty() {
        fields.insert(
            "label_i18n".to_owned(),
            vec!["at least one customer label (e.g. fr-FR) is required".to_owned()],
        );
    }

    if input.priority < 0 {
        fields.insert("priority".to_owned(), vec!["must be >= 0".to_owned()]);
    }

    let valid_from = match parse_local_datetime_utc(&input.valid_from, &channel_timezone) {
        Ok(ts) => Some(ts),
        Err(err) => {
            fields.insert("valid_from".to_owned(), vec![err.to_string()]);
            None
        }
    };
    let valid_to = match input
        .valid_to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match parse_local_datetime_utc(raw, &channel_timezone) {
            Ok(ts) => Some(ts),
            Err(err) => {
                fields.insert("valid_to".to_owned(), vec![err.to_string()]);
                None
            }
        },
        None => None,
    };
    if let (Some(from), Some(to)) = (valid_from, valid_to)
        && to <= from
    {
        fields.insert(
            "valid_to".to_owned(),
            vec!["must be strictly after valid_from".to_owned()],
        );
    }

    // Action validation.
    let max_rule_amount = Decimal::from(MAX_RULE_AMOUNT_WHOLE);
    let mut action_value = input.action_value;
    match input.action_type {
        RuleActionType::Percent => {
            if action_value <= Decimal::ZERO || action_value > Decimal::ONE_HUNDRED {
                fields.insert(
                    "action_value".to_owned(),
                    vec!["percentage must be > 0 and <= 100".to_owned()],
                );
            } else if !fits_minor_units(action_value, 4) {
                fields.insert(
                    "action_value".to_owned(),
                    vec!["percentage supports at most 4 decimal places".to_owned()],
                );
            }
            if input.max_discounted_units.is_some() {
                fields.insert(
                    "max_discounted_units".to_owned(),
                    vec!["only allowed for fixed_per_item actions".to_owned()],
                );
            }
        }
        RuleActionType::FixedPerItem => {
            if action_value <= Decimal::ZERO {
                fields.insert(
                    "action_value".to_owned(),
                    vec!["discount amount must be > 0".to_owned()],
                );
            } else if action_value > max_rule_amount {
                fields.insert(
                    "action_value".to_owned(),
                    vec![format!(
                        "discount amount must be <= {MAX_RULE_AMOUNT_WHOLE}"
                    )],
                );
            } else if !fits_minor_units(action_value, minor_units) {
                fields.insert(
                    "action_value".to_owned(),
                    vec![format!(
                        "discount amount must have at most {minor_units} decimal places"
                    )],
                );
            } else {
                action_value = round_currency(action_value, minor_units);
            }
            if input.max_discounted_units.is_some_and(|u| u <= 0) {
                fields.insert(
                    "max_discounted_units".to_owned(),
                    vec!["must be strictly positive".to_owned()],
                );
            }
            if input.applies_to_shipping {
                fields.insert(
                    "applies_to_shipping".to_owned(),
                    vec!["only supported for percent actions".to_owned()],
                );
            }
        }
        RuleActionType::FixedCart => {
            if action_value <= Decimal::ZERO {
                fields.insert(
                    "action_value".to_owned(),
                    vec!["discount amount must be > 0".to_owned()],
                );
            } else if action_value > max_rule_amount {
                fields.insert(
                    "action_value".to_owned(),
                    vec![format!(
                        "discount amount must be <= {MAX_RULE_AMOUNT_WHOLE}"
                    )],
                );
            } else if !fits_minor_units(action_value, minor_units) {
                fields.insert(
                    "action_value".to_owned(),
                    vec![format!(
                        "discount amount must have at most {minor_units} decimal places"
                    )],
                );
            } else {
                action_value = round_currency(action_value, minor_units);
            }
            if input.max_discounted_units.is_some() {
                fields.insert(
                    "max_discounted_units".to_owned(),
                    vec!["only allowed for fixed_per_item actions".to_owned()],
                );
            }
            if input.applies_to_shipping {
                fields.insert(
                    "applies_to_shipping".to_owned(),
                    vec!["only supported for percent actions".to_owned()],
                );
            }
        }
        RuleActionType::FreeShipping => {
            action_value = Decimal::ZERO;
            if input.max_discounted_units.is_some() {
                fields.insert(
                    "max_discounted_units".to_owned(),
                    vec!["only allowed for fixed_per_item actions".to_owned()],
                );
            }
            if input.applies_to_shipping {
                fields.insert(
                    "applies_to_shipping".to_owned(),
                    vec!["not used for free_shipping".to_owned()],
                );
            }
        }
    }

    // Validate `free_shipping_methods` against registered carriers when carriers are supplied.
    let mut cleaned_shipping_methods = Vec::new();
    if input.action_type == RuleActionType::FreeShipping {
        for m in &input.free_shipping_methods {
            let carrier_code = m.carrier_code.trim().to_owned();
            let method_code = m.method_code.trim().to_owned();
            if carrier_code.is_empty() || method_code.is_empty() {
                fields
                    .entry("free_shipping_methods".to_owned())
                    .or_default()
                    .push(
                        "Indiquez un transporteur et une méthode (transporteur:methode)."
                            .to_owned(),
                    );
                continue;
            }
            if !shipping_carriers.is_empty()
                && !shipping_carriers.iter().any(|c| c.code() == carrier_code)
            {
                fields
                    .entry("free_shipping_methods".to_owned())
                    .or_default()
                    .push(format!(
                        "Transporteur inconnu « {carrier_code} » : choisissez un transporteur activé."
                    ));
                continue;
            }
            let entry = FreeShippingMethodRef {
                carrier_code,
                method_code,
            };
            if !cleaned_shipping_methods.contains(&entry) {
                cleaned_shipping_methods.push(entry);
            }
        }
    }

    // Validate customer groups (at least one, all existing).
    let mut group_ids: Vec<Uuid> = Vec::new();
    for &gid in &input.customer_group_ids {
        if !group_ids.contains(&gid) {
            group_ids.push(gid);
        }
    }
    if group_ids.is_empty() {
        fields.insert(
            "customer_group_ids".to_owned(),
            vec!["select at least one customer group".to_owned()],
        );
    } else {
        let found: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM customer_groups WHERE id = ANY($1)")
                .bind(&group_ids)
                .fetch_one(&mut **tx)
                .await
                .map_err(db_err)?;
        if found != group_ids.len() as i64 {
            fields.insert(
                "customer_group_ids".to_owned(),
                vec!["one or more customer groups do not exist".to_owned()],
            );
        }
    }

    if input.uses_per_customer.is_some_and(|v| v <= 0) {
        fields.insert(
            "uses_per_customer".to_owned(),
            vec!["must be strictly positive".to_owned()],
        );
    }
    if input.uses_per_guest_email.is_some_and(|v| v <= 0) {
        fields.insert(
            "uses_per_guest_email".to_owned(),
            vec!["must be strictly positive".to_owned()],
        );
    }
    if input.uses_per_guest_email.is_some() && input.coupon_mode == CouponMode::Automatic {
        // The guest email is unknown while the cart is priced, so an automatic rule could only be
        // refused at PlaceOrder after being shown (review CR-02): the limit requires a code.
        fields.insert(
            "uses_per_guest_email".to_owned(),
            vec!["La limite par e-mail invité n’est possible qu’avec un code promo.".to_owned()],
        );
    }

    // Validate conditions.
    let mut conditions = input.conditions.clone();
    if let Err(GelyanError::Validation { fields: cond_f, .. }) = conditions.normalize_and_validate()
    {
        fields.extend(cond_f);
    }
    if let Some(min_sub) = conditions.min_subtotal
        && min_sub > Decimal::ZERO
    {
        if min_sub > max_rule_amount {
            fields.insert(
                "conditions.min_subtotal".to_owned(),
                vec![format!("must be <= {MAX_RULE_AMOUNT_WHOLE}")],
            );
        } else if !fits_minor_units(min_sub, minor_units) {
            fields.insert(
                "conditions.min_subtotal".to_owned(),
                vec![format!("must have at most {minor_units} decimal places")],
            );
        } else {
            conditions.min_subtotal = Some(round_currency(min_sub, minor_units));
        }
    }
    if !conditions.destination_countries.is_empty() {
        let valid_countries: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM countries WHERE code = ANY($1) AND is_active = TRUE",
        )
        .bind(&conditions.destination_countries)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;
        if valid_countries != conditions.destination_countries.len() as i64 {
            fields.insert(
                "conditions.destination_countries".to_owned(),
                vec!["one or more country codes are unknown or inactive".to_owned()],
            );
        }
    }
    let all_cat_ids: Vec<Uuid> = conditions
        .include_category_ids
        .iter()
        .chain(conditions.exclude_category_ids.iter())
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if !all_cat_ids.is_empty() {
        let valid_cats: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM categories WHERE id = ANY($1)")
                .bind(&all_cat_ids)
                .fetch_one(&mut **tx)
                .await
                .map_err(db_err)?;
        if valid_cats != all_cat_ids.len() as i64 {
            fields.insert(
                "conditions.include_category_ids".to_owned(),
                vec!["one or more category IDs do not exist".to_owned()],
            );
        }
    }

    // Validate single_code coupon.
    let single_coupon = match input.coupon_mode {
        CouponMode::SingleCode => {
            if input.single_coupon_usage_limit.is_some_and(|l| l <= 0) {
                fields.insert(
                    "single_coupon_usage_limit".to_owned(),
                    vec!["must be strictly positive".to_owned()],
                );
            }
            match input
                .single_coupon_code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => match normalize_coupon_code(raw) {
                    Ok((trimmed, norm)) => Some((trimmed, norm, input.single_coupon_usage_limit)),
                    Err(_) => {
                        fields.insert(
                            "single_coupon_code".to_owned(),
                            vec!["must be 4 to 32 characters from A-Z, 0-9 and '-'".to_owned()],
                        );
                        None
                    }
                },
                None => {
                    fields.insert(
                        "single_coupon_code".to_owned(),
                        vec!["a coupon code is required for single_code mode".to_owned()],
                    );
                    None
                }
            }
        }
        CouponMode::Automatic | CouponMode::Generated => None,
    };

    // An active 100 % rule with shipping brings every cart it applies to down to 0 €, and adding
    // items never makes such a cart payable again, with or without a code, whatever its minimum
    // subtotal, minimum quantity, destinations or groups (reviews P14E-033, P14E-058). Only a
    // product filter keeps an item outside the rule payable. `cart_offer_universal_free` also
    // refuses filters that leave no product out.
    // A later progressive step counts like the first value (review P14I-009).
    let c = &conditions;
    let reaches_everything = input.is_active
        && input.action_type == RuleActionType::Percent
        && input.applies_to_shipping
        && c.include_category_ids.is_empty()
        && c.include_skus.is_empty()
        && c.include_attribute_options.is_empty()
        && c.exclude_category_ids.is_empty()
        && c.exclude_skus.is_empty()
        && c.exclude_attribute_options.is_empty()
        && !c.exclude_on_sale;
    if reaches_everything && input.action_value >= Decimal::ONE_HUNDRED {
        fields.insert(
            "action_value".to_owned(),
            vec![UNIVERSAL_FREE_RULE_FR.to_owned()],
        );
    } else if reaches_everything
        && input
            .progressive_steps
            .iter()
            .any(|step| step.action_value >= Decimal::ONE_HUNDRED)
    {
        fields.insert(
            "progressive_steps".to_owned(),
            vec![UNIVERSAL_FREE_RULE_FR.to_owned()],
        );
    }

    let announcement = input.announcement.unwrap_or(Announcement::Public);
    let personal_reason = match announcement {
        // An automatic rule reaches every cart of its groups, and a shared code can be passed on:
        // neither is given to one person (decision 3, review P14E-059).
        Announcement::Personal if input.coupon_mode != CouponMode::Generated => {
            fields.insert(
                "announcement".to_owned(),
                vec![PERSONAL_NEEDS_INDIVIDUAL_CODES_FR.to_owned()],
            );
            None
        }
        Announcement::Personal => {
            if input.personal_reason.is_none() {
                fields.insert(
                    "personal_reason".to_owned(),
                    vec!["Indiquez pourquoi cette offre est personnelle.".to_owned()],
                );
            }
            if !input.individual_distribution_confirmed {
                fields.insert(
                    "individual_distribution_confirmed".to_owned(),
                    vec![
                        "Confirmez que chaque code est remis individuellement à un client choisi."
                            .to_owned(),
                    ],
                );
            }
            input.personal_reason
        }
        Announcement::Public => {
            if input.personal_reason.is_some() || input.individual_distribution_confirmed {
                fields.insert(
                    "personal_reason".to_owned(),
                    vec!["Réservé aux offres personnelles.".to_owned()],
                );
            }
            None
        }
    };

    let progressive_steps = validate_progressive_steps(
        input,
        &channel_timezone,
        minor_units,
        action_value,
        valid_from,
        valid_to,
        &mut fields,
    );

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "cart price rule validation failed".to_owned(),
            fields,
        });
    }

    let valid_from = valid_from.ok_or_else(|| GelyanError::Internal {
        message: "validated valid_from missing".to_owned(),
    })?;

    Ok(ValidatedRulePayload {
        channel_id: input.channel_id,
        channel_timezone,
        currency_code,
        minor_units,
        name,
        label_i18n,
        is_active: input.is_active,
        valid_from,
        valid_to,
        coupon_mode: input.coupon_mode,
        announcement,
        personal_reason,
        individual_distribution_confirmed: announcement == Announcement::Personal
            && input.individual_distribution_confirmed,
        progressive_steps,
        priority: input.priority,
        stop_further_rules: input.stop_further_rules,
        action_type: input.action_type,
        action_value,
        max_discounted_units: input.max_discounted_units,
        applies_to_shipping: input.applies_to_shipping,
        free_shipping_methods: cleaned_shipping_methods,
        conditions,
        customer_group_ids: group_ids,
        uses_per_customer: input.uses_per_customer,
        uses_per_guest_email: input.uses_per_guest_email,
        single_coupon,
    })
}

/// Declared steps of a progressive reduction (decision 6): they fill the rule period without a gap
/// and the benefit only grows. The same conditions are enforced by `cart_offer_verify_steps`.
fn validate_progressive_steps(
    input: &UpsertSalesRuleInput,
    timezone: &str,
    minor_units: u32,
    action_value: Decimal,
    valid_from: Option<OffsetDateTime>,
    valid_to: Option<OffsetDateTime>,
    fields: &mut BTreeMap<String, Vec<String>>,
) -> Vec<ValidatedStep> {
    if input.progressive_steps.is_empty() {
        return Vec::new();
    }
    let mut refuse = |message: &str| {
        fields
            .entry("progressive_steps".to_owned())
            .or_default()
            .push(message.to_owned());
    };
    let decimals = match input.action_type {
        RuleActionType::Percent => 4,
        RuleActionType::FixedPerItem => minor_units,
        RuleActionType::FixedCart | RuleActionType::FreeShipping => {
            refuse("Les paliers concernent un pourcentage ou un montant par article.");
            return Vec::new();
        }
    };
    if input.progressive_steps.len() < 2 || input.progressive_steps.len() > MAX_PROGRESSIVE_STEPS {
        refuse("Prévoyez entre 2 et 20 paliers.");
        return Vec::new();
    }
    let mut steps: Vec<ValidatedStep> = Vec::with_capacity(input.progressive_steps.len());
    for step in &input.progressive_steps {
        let (Ok(starts_at), Ok(ends_at)) = (
            parse_local_datetime_utc(&step.starts_at, timezone),
            parse_local_datetime_utc(&step.ends_at, timezone),
        ) else {
            refuse("Une date de palier est invalide.");
            return Vec::new();
        };
        if ends_at <= starts_at {
            refuse("Chaque palier doit finir après son début.");
        }
        if !fits_minor_units(step.action_value, decimals)
            || (input.action_type == RuleActionType::Percent
                && step.action_value > Decimal::ONE_HUNDRED)
            || step.action_value > Decimal::from(MAX_RULE_AMOUNT_WHOLE)
        {
            refuse("La valeur d’un palier est invalide.");
        }
        if let Some(previous) = steps.last() {
            if previous.ends_at != starts_at {
                refuse("Chaque palier doit commencer à la fin du précédent.");
            }
            if step.action_value <= previous.action_value {
                refuse("La remise doit augmenter à chaque palier.");
            }
        }
        steps.push(ValidatedStep {
            starts_at,
            ends_at,
            action_value: step.action_value,
        });
    }
    let first = steps
        .first()
        .map(|step| (step.starts_at, step.action_value));
    if valid_from.is_some_and(|from| first != Some((from, action_value))) {
        refuse("Le premier palier doit reprendre le début et la valeur de la règle.");
    }
    if steps.last().map(|step| step.ends_at) != valid_to {
        refuse("Le dernier palier doit finir en même temps que la règle.");
    }
    steps
}

fn rule_field_err(field: &str, message: &str) -> GelyanError {
    GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: "cart price rule validation failed".to_owned(),
        fields: BTreeMap::from([(field.to_owned(), vec![message.to_owned()])]),
    }
}

/// Refusal of an announced start without 30 days of recorded prices; `with_coverage_date` adds the date.
const INCOMPLETE_HISTORY_FR: &str =
    "Historique incomplet : 30 jours complets de prix enregistrés doivent précéder le lancement.";

/// Constraints of `sales_rules` that depend on the catalogue or the price history, so only the
/// database can check them, with the field the merchant has to change.
const RULE_CONSTRAINT_FIELDS: [(&str, &str, &str); 9] = [
    (
        "chk_sales_rules_threshold_precision",
        "conditions.min_subtotal",
        "Le montant minimum est plus précis que la devise du canal.",
    ),
    (
        "chk_sales_rules_universal_free_automatic",
        "action_value",
        UNIVERSAL_FREE_RULE_FR,
    ),
    (
        "chk_sales_rules_universal_free_steps",
        "progressive_steps",
        UNIVERSAL_FREE_RULE_FR,
    ),
    (
        "chk_sales_rules_announced_market",
        "announcement",
        "Les réductions annoncées au public exigent un canal dont les prix sont affichés TTC.",
    ),
    (
        "chk_sales_rules_announced_coverage",
        "valid_from",
        INCOMPLETE_HISTORY_FR,
    ),
    (
        "chk_sales_rules_personal_is_individual",
        "announcement",
        PERSONAL_NEEDS_INDIVIDUAL_CODES_FR,
    ),
    (
        "chk_sales_rules_automatic_is_public",
        "announcement",
        PERSONAL_NEEDS_INDIVIDUAL_CODES_FR,
    ),
    (
        "chk_sales_rule_codes_personal_single_use",
        "announcement",
        "Chaque code d’une offre personnelle ne peut servir qu’une fois.",
    ),
    (
        "cart_offer_steps",
        "progressive_steps",
        "Les paliers concernent une réduction annoncée, remplissent toute sa période et augmentent à chaque étape.",
    ),
];

fn map_rule_db_err(err: sqlx::Error) -> GelyanError {
    let sqlx::Error::Database(ref info) = err else {
        return db_err(err);
    };
    match (info.code().as_deref(), info.constraint()) {
        (Some("23505"), Some("idx_sales_rules_active_priority")) => GelyanError::Conflict {
            code: "sales_rule_priority_conflict".to_owned(),
            message: "Une autre règle active de ce canal utilise déjà cette priorité.".to_owned(),
        },
        (Some("23505"), Some("sales_rule_coupons_channel_id_code_normalized_key")) => {
            GelyanError::Validation {
                code: "coupon_code_exists".to_owned(),
                message: "Ce code promo existe déjà sur ce canal.".to_owned(),
                fields: BTreeMap::from([(
                    "single_coupon_code".to_owned(),
                    vec!["Ce code promo est déjà utilisé sur ce canal.".to_owned()],
                )]),
            }
        }
        (Some("23514"), Some(constraint)) => RULE_CONSTRAINT_FIELDS
            .iter()
            .find(|(name, _, _)| *name == constraint)
            .map(|(_, field, message)| rule_field_err(field, message))
            .unwrap_or_else(|| db_err(err)),
        _ => db_err(err),
    }
}

/// Complete a coverage refusal with the first date the merchant can choose.
async fn with_coverage_date(pool: &PgPool, channel_id: Uuid, err: GelyanError) -> GelyanError {
    let GelyanError::Validation { ref fields, .. } = err else {
        return err;
    };
    let is_coverage = fields.get("valid_from").is_some_and(|messages| {
        messages
            .iter()
            .any(|m| m.starts_with("Historique incomplet"))
    });
    if !is_coverage {
        return err;
    }
    let first: Result<Option<(OffsetDateTime, String, String)>, sqlx::Error> = sqlx::query_as(
        "SELECT cart_offer_coverage_at(o.trusted_since, le.timezone), le.timezone, o.health
         FROM cart_offer_channels o
         JOIN channels ch ON ch.id = o.channel_id
         JOIN legal_entities le ON le.id = ch.legal_entity_id
         WHERE o.channel_id = $1",
    )
    .bind(channel_id)
    .fetch_optional(pool)
    .await;
    let Ok(Some((first, timezone, health))) = first else {
        return err;
    };
    if health == "blocked" {
        return rule_field_err(
            "valid_from",
            "Historique incomplet : l’enregistrement des prix de ce canal est suspendu.",
        );
    }
    let Ok(local) = format_local_datetime_in_timezone(first, &timezone) else {
        return err;
    };
    let (date, time) = local.split_once('T').unwrap_or((&local, "00:00"));
    let date = date.rsplit('-').collect::<Vec<_>>().join("/");
    rule_field_err(
        "valid_from",
        &format!(
            "Historique incomplet : 30 jours complets de prix enregistrés doivent précéder le lancement. Choisissez un début à partir du {date} à {time}."
        ),
    )
}

/// Record the declared steps. Other steps than before start a new campaign generation.
async fn save_progressive_steps_tx(
    tx: &mut Transaction<'_, Postgres>,
    rule_id: Uuid,
    steps: &[ValidatedStep],
) -> Result<(), GelyanError> {
    let mut payload = Vec::with_capacity(steps.len());
    for step in steps {
        let format = |at: OffsetDateTime| {
            at.format(&time::format_description::well_known::Rfc3339)
                .map_err(|err| GelyanError::Internal {
                    message: err.to_string(),
                })
        };
        payload.push(json!({
            "starts_at": format(step.starts_at)?,
            "ends_at": format(step.ends_at)?,
            "action_value": step.action_value.to_string(),
        }));
    }
    sqlx::query("SELECT cart_offer_set_steps($1, $2)")
        .bind(rule_id)
        .bind(Value::Array(payload))
        .execute(&mut **tx)
        .await
        .map_err(map_rule_db_err)?;
    Ok(())
}

/// Create a new cart price rule.
pub async fn create_sales_rule(
    pool: &PgPool,
    input: &UpsertSalesRuleInput,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<SalesRuleDetailView, GelyanError> {
    match insert_sales_rule(pool, input, shipping_carriers).await {
        Ok(rule_id) => get_sales_rule(pool, rule_id).await,
        Err(err) => Err(with_coverage_date(pool, input.channel_id, err).await),
    }
}

async fn insert_sales_rule(
    pool: &PgPool,
    input: &UpsertSalesRuleInput,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<Uuid, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_channel_tx(&mut tx, input.channel_id).await?;
    let v = validate_upsert_input_tx(&mut tx, input, shipping_carriers).await?;
    check_publication_token_tx(&mut tx, None, &v, input.publication_token.as_deref()).await?;

    let label_json = serde_json::to_value(&v.label_i18n).map_err(ser_err)?;
    let methods_json = serde_json::to_value(&v.free_shipping_methods).map_err(ser_err)?;
    let cond_json = serde_json::to_value(&v.conditions).map_err(ser_err)?;

    let rule_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO sales_rules (
            channel_id, name, label_i18n, is_active,
            valid_period, coupon_mode, announcement, priority, stop_further_rules,
            action_type, action_value, max_discounted_units, applies_to_shipping,
            free_shipping_methods, conditions, uses_per_customer, uses_per_guest_email,
            personal_reason, individual_distribution_confirmed
        )
        VALUES (
            $1, $2, $3, $4,
            tstzrange($5, $6, '[)'), $7, $8, $9, $10,
            $11, $12, $13, $14,
            $15, $16, $17, $18,
            $19, $20
        )
        RETURNING id
        "#,
    )
    .bind(v.channel_id)
    .bind(&v.name)
    .bind(label_json)
    .bind(v.is_active)
    .bind(v.valid_from)
    .bind(v.valid_to)
    .bind(v.coupon_mode.as_str())
    .bind(v.announcement.as_str())
    .bind(v.priority)
    .bind(v.stop_further_rules)
    .bind(v.action_type.as_str())
    .bind(v.action_value)
    .bind(v.max_discounted_units)
    .bind(v.applies_to_shipping)
    .bind(methods_json)
    .bind(cond_json)
    .bind(v.uses_per_customer)
    .bind(v.uses_per_guest_email)
    .bind(v.personal_reason.map(PersonalReason::as_str))
    .bind(v.individual_distribution_confirmed)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_rule_db_err)?;

    for gid in &v.customer_group_ids {
        sqlx::query(
            "INSERT INTO sales_rule_customer_groups (rule_id, customer_group_id) VALUES ($1, $2)",
        )
        .bind(rule_id)
        .bind(*gid)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }
    // The database classifies a rule for the groups it reaches (review P14I-046): the row was
    // written before them, so it is classified again now that they are recorded.
    sqlx::query("UPDATE sales_rules SET updated_at = updated_at WHERE id = $1")
        .bind(rule_id)
        .execute(&mut *tx)
        .await
        .map_err(map_rule_db_err)?;

    if let Some((raw_code, norm_code, usage_limit)) = &v.single_coupon {
        sqlx::query(
            r#"
            INSERT INTO sales_rule_coupons (rule_id, channel_id, code, code_normalized, usage_limit)
            VALUES ($1, $2, $3, $4, $5)
            "#,
        )
        .bind(rule_id)
        .bind(v.channel_id)
        .bind(raw_code)
        .bind(norm_code)
        .bind(*usage_limit)
        .execute(&mut *tx)
        .await
        .map_err(map_rule_db_err)?;
    }

    save_progressive_steps_tx(&mut tx, rule_id, &v.progressive_steps).await?;
    let _ = (&v.channel_timezone, v.currency_code, v.minor_units);
    tx.commit().await.map_err(map_rule_db_err)?;
    Ok(rule_id)
}

/// Update an existing cart price rule.
pub async fn update_sales_rule(
    pool: &PgPool,
    rule_id: Uuid,
    input: &UpsertSalesRuleInput,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<SalesRuleDetailView, GelyanError> {
    match replace_sales_rule(pool, rule_id, input, shipping_carriers).await {
        Ok(()) => get_sales_rule(pool, rule_id).await,
        Err(err) => Err(with_coverage_date(pool, input.channel_id, err).await),
    }
}

async fn replace_sales_rule(
    pool: &PgPool,
    rule_id: Uuid,
    input: &UpsertSalesRuleInput,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_rule_tx(&mut tx, rule_id).await?;

    // Lock order for every Admin write on a rule: its batches, then its coupons (`id ASC`), then the
    // rule itself — the same coupons-before-rule order as PlaceOrder and `delete_sales_rule`.
    // Batches first waits for a generation chunk in flight, so a mode switch below never misses
    // codes that chunk is about to commit (counter-review CC-02); coupons before the rule keeps an
    // edit and a delete of the same rule from deadlocking (counter-review CC-06).
    sqlx::query(
        "SELECT id FROM sales_rule_coupon_batches WHERE rule_id = $1 ORDER BY id FOR UPDATE",
    )
    .bind(rule_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    sqlx::query("SELECT id FROM sales_rule_coupons WHERE rule_id = $1 ORDER BY id FOR UPDATE")
        .bind(rule_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    let existing: Option<(Uuid, String, OffsetDateTime)> = sqlx::query_as(
        // `FOR NO KEY UPDATE` (not `FOR UPDATE`): a concurrent PlaceOrder holds the coupon row and then
        // takes `FOR KEY SHARE` on this rule through the usage foreign keys. A full `FOR UPDATE` here
        // would make an ordinary edit wait on every checkout of an automatic rule (review CR-03).
        "SELECT channel_id, coupon_mode, updated_at FROM sales_rules WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(rule_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let Some((existing_channel_id, existing_mode_raw, existing_updated_at)) = existing else {
        return Err(GelyanError::NotFound {
            resource: format!("sales_rule {rule_id}"),
        });
    };
    if let Some(expected) = input.expected_updated_at
        && existing_updated_at != expected
    {
        return Err(GelyanError::Conflict {
            code: "sales_rule_changed".to_owned(),
            message: "sales rule was modified concurrently; reload before saving".to_owned(),
        });
    }
    let existing_mode = CouponMode::parse(&existing_mode_raw)?;

    let mut v = validate_upsert_input_tx(&mut tx, input, shipping_carriers).await?;
    keep_unedited_period_bounds_tx(&mut tx, rule_id, input, &mut v).await?;

    if v.coupon_mode != existing_mode {
        // A mode switch is only allowed on a rule no order uses. `FOR UPDATE` conflicts with the
        // `FOR KEY SHARE` an in-flight PlaceOrder takes through its usage row, so the check below
        // sees every order that could still commit (counter-review CC-03). Coupons are already
        // locked, so no checkout can be waiting on us here.
        sqlx::query("SELECT id FROM sales_rules WHERE id = $1 FOR UPDATE")
            .bind(rule_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }

    let has_orders: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sales_rule_usages WHERE rule_id = $1)")
            .bind(rule_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;

    if v.channel_id != existing_channel_id {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "channel_id cannot be changed on an existing rule".to_owned(),
            fields: BTreeMap::from([(
                "channel_id".to_owned(),
                vec!["cannot be modified after creation".to_owned()],
            )]),
        });
    }
    if has_orders && v.coupon_mode != existing_mode {
        return Err(GelyanError::Conflict {
            code: "sales_rule_in_use".to_owned(),
            message: "cannot change coupon_mode of a rule already used by orders".to_owned(),
        });
    }

    check_publication_token_tx(
        &mut tx,
        Some(rule_id),
        &v,
        input.publication_token.as_deref(),
    )
    .await?;

    // The groups come first: the rule row is classified for the groups it reaches (review P14I-046).
    sqlx::query("DELETE FROM sales_rule_customer_groups WHERE rule_id = $1")
        .bind(rule_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    for gid in &v.customer_group_ids {
        sqlx::query(
            "INSERT INTO sales_rule_customer_groups (rule_id, customer_group_id) VALUES ($1, $2)",
        )
        .bind(rule_id)
        .bind(*gid)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let label_json = serde_json::to_value(&v.label_i18n).map_err(ser_err)?;
    let methods_json = serde_json::to_value(&v.free_shipping_methods).map_err(ser_err)?;
    let cond_json = serde_json::to_value(&v.conditions).map_err(ser_err)?;

    sqlx::query(
        r#"
        UPDATE sales_rules
        SET name = $2,
            label_i18n = $3,
            is_active = $4,
            valid_period = tstzrange($5, $6, '[)'),
            coupon_mode = $7,
            announcement = $8,
            priority = $9,
            stop_further_rules = $10,
            action_type = $11,
            action_value = $12,
            max_discounted_units = $13,
            applies_to_shipping = $14,
            free_shipping_methods = $15,
            conditions = $16,
            uses_per_customer = $17,
            uses_per_guest_email = $18,
            personal_reason = $19,
            individual_distribution_confirmed = $20,
            review_reason = NULL,
            review_previous_active = FALSE,
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(rule_id)
    .bind(&v.name)
    .bind(label_json)
    .bind(v.is_active)
    .bind(v.valid_from)
    .bind(v.valid_to)
    .bind(v.coupon_mode.as_str())
    .bind(v.announcement.as_str())
    .bind(v.priority)
    .bind(v.stop_further_rules)
    .bind(v.action_type.as_str())
    .bind(v.action_value)
    .bind(v.max_discounted_units)
    .bind(v.applies_to_shipping)
    .bind(methods_json)
    .bind(cond_json)
    .bind(v.uses_per_customer)
    .bind(v.uses_per_guest_email)
    .bind(v.personal_reason.map(PersonalReason::as_str))
    .bind(v.individual_distribution_confirmed)
    .execute(&mut *tx)
    .await
    .map_err(map_rule_db_err)?;

    // Reconcile coupons when switching coupon_mode on an unused rule (`!has_orders`), preventing
    // orphaned generated or single-code rows.
    if !has_orders && existing_mode != v.coupon_mode {
        sqlx::query("DELETE FROM sales_rule_coupons WHERE rule_id = $1")
            .bind(rule_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        sqlx::query("DELETE FROM sales_rule_coupon_batches WHERE rule_id = $1")
            .bind(rule_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }

    // Reconcile single_code coupon.
    match v.coupon_mode {
        CouponMode::SingleCode => {
            if let Some((raw_code, norm_code, usage_limit)) = &v.single_coupon {
                let existing_coupon: Option<(Uuid, String, i32)> = sqlx::query_as(
                    "SELECT id, code_normalized, times_used FROM sales_rule_coupons WHERE rule_id = $1 ORDER BY created_at ASC LIMIT 1 FOR UPDATE",
                )
                .bind(rule_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;

                match existing_coupon {
                    Some((cid, old_norm, times_used)) => {
                        if let Some(limit) = usage_limit
                            && *limit < times_used
                        {
                            return Err(GelyanError::Validation {
                                code: "validation_failed".to_owned(),
                                message: "usage limit cannot be lower than current uses".to_owned(),
                                fields: BTreeMap::from([(
                                    "single_coupon_usage_limit".to_owned(),
                                    vec![format!("must be at least {times_used} (already used)")],
                                )]),
                            });
                        }
                        if (times_used > 0 || has_orders) && old_norm != *norm_code {
                            return Err(GelyanError::Conflict {
                                code: "sales_rule_in_use".to_owned(),
                                message: "cannot rename a coupon code that has already been used"
                                    .to_owned(),
                            });
                        }
                        sqlx::query(
                            "UPDATE sales_rule_coupons SET code = $2, code_normalized = $3, usage_limit = $4 WHERE id = $1",
                        )
                        .bind(cid)
                        .bind(raw_code)
                        .bind(norm_code)
                        .bind(*usage_limit)
                        .execute(&mut *tx)
                        .await
                        .map_err(map_rule_db_err)?;
                    }
                    None => {
                        sqlx::query(
                            "INSERT INTO sales_rule_coupons (rule_id, channel_id, code, code_normalized, usage_limit) VALUES ($1, $2, $3, $4, $5)",
                        )
                        .bind(rule_id)
                        .bind(v.channel_id)
                        .bind(raw_code)
                        .bind(norm_code)
                        .bind(*usage_limit)
                        .execute(&mut *tx)
                        .await
                        .map_err(map_rule_db_err)?;
                    }
                }
            }
        }
        CouponMode::Automatic => {
            if !has_orders {
                sqlx::query("DELETE FROM sales_rule_coupons WHERE rule_id = $1")
                    .bind(rule_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
            }
        }
        CouponMode::Generated => {}
    }

    save_progressive_steps_tx(&mut tx, rule_id, &v.progressive_steps).await?;
    tx.commit().await.map_err(map_rule_db_err)?;
    Ok(())
}

/// Deactivate a rule (`is_active = FALSE`). Safe for rules already used by orders.
pub async fn deactivate_sales_rule(
    pool: &PgPool,
    rule_id: Uuid,
) -> Result<SalesRuleDetailView, GelyanError> {
    let updated =
        sqlx::query("UPDATE sales_rules SET is_active = FALSE, updated_at = now() WHERE id = $1")
            .bind(rule_id)
            .execute(pool)
            .await
            .map_err(db_err)?;
    if updated.rows_affected() == 0 {
        return Err(GelyanError::NotFound {
            resource: format!("sales_rule {rule_id}"),
        });
    }
    get_sales_rule(pool, rule_id).await
}

/// Delete an unused cart price rule. Rules used by any order CANNOT be deleted (`409 sales_rule_in_use`).
pub async fn delete_sales_rule(pool: &PgPool, rule_id: Uuid) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_rule_tx(&mut tx, rule_id).await?;
    // Same lock order as `update_sales_rule` (spec §6): batches, then coupons (`id ASC`), then the
    // rule. A generation worker holds its batch row and then takes `FOR KEY SHARE` on the rule for
    // every code it inserts; waiting on the batch first lets that chunk commit before the cascade
    // instead of deadlocking with it (review P14E-001). Coupons before the rule keeps PlaceOrder,
    // which locks a coupon and then shares the rule, out of the cycle (review CR-03).
    sqlx::query(
        "SELECT id FROM sales_rule_coupon_batches WHERE rule_id = $1 ORDER BY id FOR UPDATE",
    )
    .bind(rule_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    sqlx::query("SELECT id FROM sales_rule_coupons WHERE rule_id = $1 ORDER BY id FOR UPDATE")
        .bind(rule_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    let exists: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM sales_rules WHERE id = $1 FOR UPDATE")
            .bind(rule_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
    if exists.is_none() {
        return Err(GelyanError::NotFound {
            resource: format!("sales_rule {rule_id}"),
        });
    }

    let has_orders: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sales_rule_usages WHERE rule_id = $1)")
            .bind(rule_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
    if has_orders {
        return Err(GelyanError::Conflict {
            code: "sales_rule_in_use".to_owned(),
            message: "Une règle déjà utilisée par une commande ne peut plus être supprimée ; désactivez-la.".to_owned(),
        });
    }

    let res = sqlx::query("DELETE FROM sales_rules WHERE id = $1")
        .bind(rule_id)
        .execute(&mut *tx)
        .await;
    match res {
        Ok(_) => {
            tx.commit().await.map_err(db_err)?;
            Ok(())
        }
        Err(sqlx::Error::Database(ref info)) if info.code().as_deref() == Some("23503") => {
            Err(GelyanError::Conflict {
                code: "sales_rule_in_use".to_owned(),
                message: "Une règle déjà utilisée par une commande ne peut plus être supprimée ; désactivez-la.".to_owned(),
            })
        }
        Err(err) => Err(db_err(err)),
    }
}

/// Fetch complete Admin detail of a single cart price rule.
pub async fn get_sales_rule(
    pool: &PgPool,
    rule_id: Uuid,
) -> Result<SalesRuleDetailView, GelyanError> {
    let now = database_clock(pool).await?;
    let row = sqlx::query(
        r#"
        SELECT
            r.id, r.channel_id, ch.code AS channel_code, ch.name AS channel_name,
            le.timezone AS channel_timezone, ch.base_currency AS currency_code, cur.minor_units,
            ch.default_tax_included,
            r.name, r.label_i18n, r.is_active,
            lower(r.valid_period) AS valid_from,
            CASE WHEN upper_inf(r.valid_period) THEN NULL ELSE upper(r.valid_period) END AS valid_to,
            r.coupon_mode, r.announcement, r.priority, r.stop_further_rules,
            r.action_type, r.action_value, r.max_discounted_units, r.applies_to_shipping,
            r.free_shipping_methods, r.conditions, r.uses_per_customer, r.uses_per_guest_email,
            r.created_at, r.updated_at, r.offer_class, r.review_reason, r.review_previous_active,
            r.personal_reason, r.individual_distribution_confirmed,
            (SELECT COUNT(*) FROM sales_rule_usages u WHERE u.rule_id = r.id AND u.status IN ('reserved', 'consumed')) AS uses_count,
            EXISTS (SELECT 1 FROM sales_rule_usages u WHERE u.rule_id = r.id) AS has_orders
        FROM sales_rules r
        JOIN channels ch ON ch.id = r.channel_id
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        JOIN currencies cur ON cur.code = ch.base_currency
        WHERE r.id = $1
        "#,
    )
    .bind(rule_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("sales_rule {rule_id}"),
    })?;

    let customer_group_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT customer_group_id FROM sales_rule_customer_groups WHERE rule_id = $1 ORDER BY customer_group_id",
    )
    .bind(rule_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let coupon_mode = CouponMode::parse(row.try_get("coupon_mode").map_err(db_err)?)?;
    let (single_coupon_code, single_coupon_usage_limit, single_coupon_times_used) = if coupon_mode
        == CouponMode::SingleCode
    {
        let c: Option<(String, Option<i32>, i32)> = sqlx::query_as(
                "SELECT code, usage_limit, times_used FROM sales_rule_coupons WHERE rule_id = $1 ORDER BY created_at ASC LIMIT 1",
            )
            .bind(rule_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
        match c {
            Some((code, lim, used)) => (Some(code), lim, Some(used)),
            None => (None, None, None),
        }
    } else {
        (None, None, None)
    };

    let steps: Vec<(OffsetDateTime, OffsetDateTime, Decimal)> = sqlx::query_as(
        "SELECT s.starts_at, s.ends_at, s.action_value FROM cart_offer_steps s
         JOIN sales_rules r ON r.id = s.campaign_id AND r.offer_generation = s.generation
         WHERE r.id = $1 ORDER BY s.ordinal",
    )
    .bind(rule_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let publication = crate::offers::rule_publications(pool, &[rule_id])
        .await?
        .remove(&rule_id)
        .unwrap_or_default();

    let channel_timezone: String = row.try_get("channel_timezone").map_err(db_err)?;
    let currency_code = parse_currency(row.try_get("currency_code").map_err(db_err)?)?;
    let minor_units = row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32;
    let is_active: bool = row.try_get("is_active").map_err(db_err)?;
    let valid_from: OffsetDateTime = row.try_get("valid_from").map_err(db_err)?;
    let valid_to: Option<OffsetDateTime> = row.try_get("valid_to").map_err(db_err)?;
    let announcement = Announcement::parse(row.try_get("announcement").map_err(db_err)?)?;
    let action_type = RuleActionType::parse(row.try_get("action_type").map_err(db_err)?)?;
    let action_value: Decimal = row.try_get("action_value").map_err(db_err)?;
    let conditions = parse_conditions(&row.try_get::<Value, _>("conditions").map_err(db_err)?)?;
    let free_shipping_methods: Vec<FreeShippingMethodRef> = serde_json::from_value(
        row.try_get::<Value, _>("free_shipping_methods")
            .map_err(db_err)?,
    )
    .map_err(|err| GelyanError::Internal {
        message: format!("invalid free_shipping_methods: {err}"),
    })?;
    let label_i18n = parse_label_i18n(&row.try_get::<Value, _>("label_i18n").map_err(db_err)?);
    let valid_from_local =
        format_local_datetime_in_timezone(valid_from, &channel_timezone).unwrap_or_default();
    let valid_to_local = valid_to
        .map(|ts| format_local_datetime_in_timezone(ts, &channel_timezone).unwrap_or_default());

    let (classification, review_reason) = rule_class_from_row(&row)?;
    let local = |at: OffsetDateTime| {
        format_local_datetime_in_timezone(at, &channel_timezone).unwrap_or_default()
    };
    let progressive_steps = steps
        .into_iter()
        .map(|(starts_at, ends_at, value)| ProgressiveStepView {
            starts_at,
            ends_at,
            starts_at_local: local(starts_at),
            ends_at_local: local(ends_at),
            action_value: value.normalize().to_string(),
            action_value_display: format_action_value_display(
                action_type,
                value,
                currency_code,
                minor_units,
                DEFAULT_DISPLAY_LOCALE,
            ),
        })
        .collect();

    Ok(SalesRuleDetailView {
        id: row.try_get("id").map_err(db_err)?,
        channel_id: row.try_get("channel_id").map_err(db_err)?,
        channel_code: row.try_get("channel_code").map_err(db_err)?,
        channel_name: row.try_get("channel_name").map_err(db_err)?,
        channel_timezone,
        currency_code,
        currency_minor_units: minor_units,
        channel_tax_included: row.try_get("default_tax_included").map_err(db_err)?,
        name: row.try_get("name").map_err(db_err)?,
        label_i18n,
        is_active,
        status: SalesRuleStatus::compute(is_active, valid_from, valid_to, now),
        valid_from,
        valid_to,
        valid_from_local,
        valid_to_local,
        coupon_mode,
        announcement,
        personal_reason: row
            .try_get::<Option<String>, _>("personal_reason")
            .map_err(db_err)?
            .as_deref()
            .map(PersonalReason::parse)
            .transpose()?,
        individual_distribution_confirmed: row
            .try_get("individual_distribution_confirmed")
            .map_err(db_err)?,
        progressive_steps,
        classification,
        announced_qualification: explain_announced_qualification(classification),
        publication,
        review_reason,
        review_previous_active: row.try_get("review_previous_active").map_err(db_err)?,
        priority: row.try_get("priority").map_err(db_err)?,
        stop_further_rules: row.try_get("stop_further_rules").map_err(db_err)?,
        action_type,
        action_value: action_value.normalize().to_string(),
        action_value_display: format_action_value_display(
            action_type,
            action_value,
            currency_code,
            minor_units,
            DEFAULT_DISPLAY_LOCALE,
        ),
        max_discounted_units: row.try_get("max_discounted_units").map_err(db_err)?,
        applies_to_shipping: row.try_get("applies_to_shipping").map_err(db_err)?,
        free_shipping_methods,
        conditions,
        customer_group_ids,
        uses_per_customer: row.try_get("uses_per_customer").map_err(db_err)?,
        uses_per_guest_email: row.try_get("uses_per_guest_email").map_err(db_err)?,
        single_coupon_code,
        single_coupon_usage_limit,
        single_coupon_times_used,
        uses_count: row.try_get("uses_count").map_err(db_err)?,
        has_orders: row.try_get("has_orders").map_err(db_err)?,
        created_at: row.try_get("created_at").map_err(db_err)?,
        updated_at: row.try_get("updated_at").map_err(db_err)?,
    })
}

/// Clock every rule period is compared with.
async fn database_clock(pool: &PgPool) -> Result<OffsetDateTime, GelyanError> {
    sqlx::query_scalar("SELECT cart_offer_clock()")
        .fetch_one(pool)
        .await
        .map_err(db_err)
}

fn rule_class_from_row(
    row: &sqlx::postgres::PgRow,
) -> Result<(OfferClass, Option<RuleReviewReason>), GelyanError> {
    let review: Option<String> = row.try_get("review_reason").map_err(db_err)?;
    Ok((
        OfferClass::parse(row.try_get("offer_class").map_err(db_err)?)?,
        review.as_deref().map(RuleReviewReason::parse).transpose()?,
    ))
}

/// The editor sends local minutes: a bound sent back as it was displayed keeps its stored instant,
/// with its seconds and the right side of a repeated autumn hour, instead of being rebuilt from
/// the minute (review P14E-035).
async fn keep_unedited_period_bounds_tx(
    tx: &mut Transaction<'_, Postgres>,
    rule_id: Uuid,
    input: &UpsertSalesRuleInput,
    v: &mut ValidatedRulePayload,
) -> Result<(), GelyanError> {
    let stored: Option<(OffsetDateTime, Option<OffsetDateTime>)> = sqlx::query_as(
        "SELECT lower(valid_period), upper(valid_period) FROM sales_rules WHERE id = $1",
    )
    .bind(rule_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    let Some((stored_from, stored_to)) = stored else {
        return Ok(());
    };
    let unchanged = |sent: &str, stored: OffsetDateTime| {
        format_local_datetime_in_timezone(stored, &v.channel_timezone)
            .is_ok_and(|shown| shown == sent.trim().replace(' ', "T"))
    };
    if unchanged(&input.valid_from, stored_from) {
        v.valid_from = stored_from;
    }
    if let (Some(sent), Some(stored)) = (input.valid_to.as_deref(), stored_to)
        && unchanged(sent, stored)
    {
        v.valid_to = Some(stored);
    }
    Ok(())
}

/// `(page - 1) * per_page`, refused as a `page` field error when it would overflow (review
/// P14E-025).
fn page_offset(page: i64, per_page: i64) -> Result<i64, GelyanError> {
    (page - 1)
        .checked_mul(per_page)
        .ok_or_else(|| GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "page is too large".to_owned(),
            fields: BTreeMap::from([("page".to_owned(), vec!["Page trop grande.".to_owned()])]),
        })
}

/// Paginated list of cart price rules with server-computed statuses, filters, and sort (`§9`).
pub async fn list_sales_rules(
    pool: &PgPool,
    filter: &SalesRuleListFilter,
) -> Result<PaginatedSalesRules, GelyanError> {
    let page = filter.page.max(1);
    let per_page = filter.per_page.clamp(1, 100);
    let offset = page_offset(page, per_page)?;
    let now = database_clock(pool).await?;

    let status_filter = filter.status.map(SalesRuleStatus::as_str);
    let mode_filter = filter.coupon_mode.map(CouponMode::as_str);
    let q_pattern = filter
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", crate::orders::escape_ilike_pattern(s)));

    let order_clause = match filter.sort {
        SalesRuleSort::PriorityAsc => "r.priority ASC, r.created_at ASC, r.id ASC",
        SalesRuleSort::PriorityDesc => "r.priority DESC, r.created_at DESC, r.id DESC",
        SalesRuleSort::CreatedDesc => "r.created_at DESC, r.id DESC",
        SalesRuleSort::NameAsc => "lower(r.name) ASC, r.id ASC",
        SalesRuleSort::UsesDesc => "uses_count DESC, r.priority ASC, r.id ASC",
    };

    let count_sql = r#"
        SELECT COUNT(*)
        FROM sales_rules r
        WHERE ($1::uuid IS NULL OR r.channel_id = $1)
          AND ($2::text IS NULL OR r.coupon_mode = $2)
          AND (
              $3::text IS NULL
              OR ($3 = 'inactive' AND r.is_active = FALSE)
              OR ($3 = 'scheduled' AND r.is_active = TRUE AND lower(r.valid_period) > $5)
              OR ($3 = 'expired' AND r.is_active = TRUE AND NOT upper_inf(r.valid_period) AND upper(r.valid_period) <= $5)
              OR ($3 = 'active' AND r.is_active = TRUE AND r.valid_period @> $5)
          )
          AND (
              $4::text IS NULL
              OR r.name ILIKE $4 ESCAPE '\'
              OR EXISTS (
                  SELECT 1 FROM sales_rule_coupons c
                  WHERE c.rule_id = r.id AND c.code_normalized ILIKE $4 ESCAPE '\'
              )
          )
    "#;
    let total: i64 = sqlx::query_scalar(count_sql)
        .bind(filter.channel_id)
        .bind(mode_filter)
        .bind(status_filter)
        .bind(q_pattern.as_deref())
        .bind(now)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;

    let mut qb: sqlx::QueryBuilder<sqlx::Postgres> = sqlx::QueryBuilder::new(
        r#"
        SELECT
            r.id, r.channel_id, ch.code AS channel_code, ch.name AS channel_name,
            ch.base_currency AS currency_code, cur.minor_units, r.name, r.label_i18n, r.is_active,
            lower(r.valid_period) AS valid_from,
            CASE WHEN upper_inf(r.valid_period) THEN NULL ELSE upper(r.valid_period) END AS valid_to,
            r.coupon_mode, r.announcement, r.priority, r.stop_further_rules,
            r.action_type, r.action_value,
            r.created_at, r.updated_at, r.offer_class, r.review_reason, r.review_previous_active,
            r.personal_reason, r.individual_distribution_confirmed,
            (SELECT COUNT(*) FROM sales_rule_usages u WHERE u.rule_id = r.id AND u.status IN ('reserved', 'consumed')) AS uses_count,
            EXISTS (SELECT 1 FROM sales_rule_usages u WHERE u.rule_id = r.id) AS has_orders,
            (SELECT c.code FROM sales_rule_coupons c WHERE c.rule_id = r.id ORDER BY c.created_at ASC LIMIT 1) AS single_coupon_code
        FROM sales_rules r
        JOIN channels ch ON ch.id = r.channel_id
        JOIN currencies cur ON cur.code = ch.base_currency
        WHERE 1 = 1
        "#,
    );
    if let Some(channel_id) = filter.channel_id {
        qb.push(" AND r.channel_id = ").push_bind(channel_id);
    }
    if let Some(mode) = mode_filter {
        qb.push(" AND r.coupon_mode = ").push_bind(mode);
    }
    if let Some(status) = status_filter {
        match status {
            "inactive" => {
                qb.push(" AND r.is_active = FALSE");
            }
            "scheduled" => {
                qb.push(" AND r.is_active = TRUE AND lower(r.valid_period) > ")
                    .push_bind(now);
            }
            "expired" => {
                qb.push(" AND r.is_active = TRUE AND NOT upper_inf(r.valid_period) AND upper(r.valid_period) <= ")
                    .push_bind(now);
            }
            "active" => {
                qb.push(" AND r.is_active = TRUE AND r.valid_period @> ")
                    .push_bind(now);
            }
            _ => {}
        }
    }
    if let Some(pat) = q_pattern.as_deref() {
        qb.push(" AND (r.name ILIKE ")
            .push_bind(pat)
            .push(r" ESCAPE '\' OR EXISTS (SELECT 1 FROM sales_rule_coupons c WHERE c.rule_id = r.id AND c.code_normalized ILIKE ")
            .push_bind(pat)
            .push(r" ESCAPE '\'))");
    }
    qb.push(" ORDER BY ")
        .push(order_clause)
        .push(" LIMIT ")
        .push_bind(per_page)
        .push(" OFFSET ")
        .push_bind(offset);

    let rows = qb.build().fetch_all(pool).await.map_err(db_err)?;
    let mut ids: Vec<Uuid> = Vec::with_capacity(rows.len());
    for row in &rows {
        ids.push(row.try_get("id").map_err(db_err)?);
    }
    let mut publications = crate::offers::rule_publications(pool, &ids).await?;

    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let is_active: bool = row.try_get("is_active").map_err(db_err)?;
        let valid_from: OffsetDateTime = row.try_get("valid_from").map_err(db_err)?;
        let valid_to: Option<OffsetDateTime> = row.try_get("valid_to").map_err(db_err)?;
        let name: String = row.try_get("name").map_err(db_err)?;
        let label_map = parse_label_i18n(&row.try_get::<Value, _>("label_i18n").map_err(db_err)?);
        let label = resolve_rule_label(&label_map, DEFAULT_DISPLAY_LOCALE, &name);
        let coupon_mode = CouponMode::parse(row.try_get("coupon_mode").map_err(db_err)?)?;
        let announcement = Announcement::parse(row.try_get("announcement").map_err(db_err)?)?;
        let action_type = RuleActionType::parse(row.try_get("action_type").map_err(db_err)?)?;
        let action_value: Decimal = row.try_get("action_value").map_err(db_err)?;
        let single_code: Option<String> = if coupon_mode == CouponMode::SingleCode {
            row.try_get("single_coupon_code").map_err(db_err)?
        } else {
            None
        };

        let currency_code = parse_currency(row.try_get("currency_code").map_err(db_err)?)?;
        let minor_units = row.try_get::<i16, _>("minor_units").map_err(db_err)? as u32;
        let (classification, review_reason) = rule_class_from_row(&row)?;
        let id: Uuid = row.try_get("id").map_err(db_err)?;
        items.push(SalesRuleSummaryView {
            id,
            channel_id: row.try_get("channel_id").map_err(db_err)?,
            channel_code: row.try_get("channel_code").map_err(db_err)?,
            channel_name: row.try_get("channel_name").map_err(db_err)?,
            currency_code,
            name,
            label,
            is_active,
            status: SalesRuleStatus::compute(is_active, valid_from, valid_to, now),
            valid_from,
            valid_to,
            coupon_mode,
            announcement,
            classification,
            publication: publications.remove(&id).unwrap_or_default(),
            review_reason,
            priority: row.try_get("priority").map_err(db_err)?,
            stop_further_rules: row.try_get("stop_further_rules").map_err(db_err)?,
            action_type,
            action_value: action_value.normalize().to_string(),
            action_value_display: format_action_value_display(
                action_type,
                action_value,
                currency_code,
                minor_units,
                DEFAULT_DISPLAY_LOCALE,
            ),
            uses_count: row.try_get("uses_count").map_err(db_err)?,
            has_orders: row.try_get("has_orders").map_err(db_err)?,
            single_coupon_code: single_code,
            created_at: row.try_get("created_at").map_err(db_err)?,
            updated_at: row.try_get("updated_at").map_err(db_err)?,
        });
    }

    Ok(PaginatedSalesRules {
        items,
        total,
        page,
        per_page,
    })
}

/// Paginated coupon list for a rule (`Codes` tab).
pub async fn list_rule_coupons(
    pool: &PgPool,
    rule_id: Uuid,
    q: Option<&str>,
    batch_id: Option<Uuid>,
    page: i64,
    per_page: i64,
) -> Result<PaginatedCoupons, GelyanError> {
    ensure_rule_exists(pool, rule_id).await?;
    let page = page.max(1);
    let per_page = per_page.clamp(1, 200);
    let offset = page_offset(page, per_page)?;
    let q_pattern = q.map(str::trim).filter(|s| !s.is_empty()).map(|s| {
        format!(
            "%{}%",
            crate::orders::escape_ilike_pattern(&s.to_ascii_uppercase())
        )
    });

    let total: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM sales_rule_coupons
        WHERE rule_id = $1
          AND ($2::uuid IS NULL OR batch_id = $2)
          AND ($3::text IS NULL OR code_normalized LIKE $3 ESCAPE '\')
        "#,
    )
    .bind(rule_id)
    .bind(batch_id)
    .bind(q_pattern.as_deref())
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    type RuleCouponDbRow = (
        Uuid,
        Uuid,
        String,
        String,
        Option<i32>,
        i32,
        Option<Uuid>,
        OffsetDateTime,
    );
    let rows: Vec<RuleCouponDbRow> = sqlx::query_as(
        r#"
            SELECT id, rule_id, code, code_normalized, usage_limit, times_used, batch_id, created_at
            FROM sales_rule_coupons
            WHERE rule_id = $1
              AND ($2::uuid IS NULL OR batch_id = $2)
              AND ($3::text IS NULL OR code_normalized LIKE $3 ESCAPE '\')
            ORDER BY created_at DESC, id DESC
            LIMIT $4 OFFSET $5
            "#,
    )
    .bind(rule_id)
    .bind(batch_id)
    .bind(q_pattern.as_deref())
    .bind(per_page)
    .bind(offset)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(PaginatedCoupons {
        items: rows
            .into_iter()
            .map(
                |(
                    id,
                    rule_id,
                    code,
                    code_normalized,
                    usage_limit,
                    times_used,
                    batch_id,
                    created_at,
                )| {
                    SalesRuleCouponView {
                        id,
                        rule_id,
                        code,
                        code_normalized,
                        usage_limit,
                        times_used,
                        batch_id,
                        created_at,
                    }
                },
            )
            .collect(),
        total,
        page,
        per_page,
    })
}

/// One page of a rule's generation batches, newest first with a stable order (review P14E-020).
pub async fn list_rule_coupon_batches(
    pool: &PgPool,
    rule_id: Uuid,
    page: i64,
    per_page: i64,
) -> Result<PaginatedCouponBatches, GelyanError> {
    ensure_rule_exists(pool, rule_id).await?;
    let page = page.max(1);
    let per_page = per_page.clamp(1, 100);
    let offset = page_offset(page, per_page)?;
    let (total, has_pending): (i64, bool) = sqlx::query_as(
        r#"
        SELECT count(*), COALESCE(bool_or(status IN ('queued', 'running')), FALSE)
        FROM sales_rule_coupon_batches
        WHERE rule_id = $1
        "#,
    )
    .bind(rule_id)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    let rows = sqlx::query(
        r#"
        SELECT id, rule_id, requested_qty, generated_qty, code_length, format,
               prefix, suffix, dash_every, usage_limit, status, error_message,
               created_at, completed_at
        FROM sales_rule_coupon_batches
        WHERE rule_id = $1
        ORDER BY created_at DESC, id DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(rule_id)
    .bind(per_page)
    .bind(offset)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(PaginatedCouponBatches {
        items: rows
            .into_iter()
            .map(batch_from_row)
            .collect::<Result<_, _>>()?,
        total,
        page,
        per_page,
        has_pending,
    })
}

/// Enqueue a batch generation job (`promotions.generate_coupons`) for a `generated` rule.
pub async fn enqueue_coupon_batch(
    pool: &PgPool,
    rule_id: Uuid,
    input: &GenerateCouponsInput,
) -> Result<CouponBatchView, GelyanError> {
    match queue_coupon_batch(pool, rule_id, input).await {
        Ok(batch_id) => get_coupon_batch(pool, rule_id, batch_id).await,
        Err(err @ GelyanError::Validation { .. }) => {
            let channel_id: Option<Uuid> =
                sqlx::query_scalar("SELECT channel_id FROM sales_rules WHERE id = $1")
                    .bind(rule_id)
                    .fetch_optional(pool)
                    .await
                    .map_err(db_err)?;
            Err(match channel_id {
                Some(channel_id) => with_coverage_date(pool, channel_id, err).await,
                None => err,
            })
        }
        Err(err) => Err(err),
    }
}

async fn queue_coupon_batch(
    pool: &PgPool,
    rule_id: Uuid,
    input: &GenerateCouponsInput,
) -> Result<Uuid, GelyanError> {
    let (quantity, code_length, prefix, suffix, dash_every, usage_limit) =
        validate_generate_coupons_input(input)?;

    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_rule_tx(&mut tx, rule_id).await?;
    let rule_row: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT channel_id, coupon_mode FROM sales_rules WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(rule_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let Some((channel_id, coupon_mode_raw)) = rule_row else {
        return Err(GelyanError::NotFound {
            resource: format!("sales_rule {rule_id}"),
        });
    };
    if CouponMode::parse(&coupon_mode_raw)? != CouponMode::Generated {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "batch generation is only available for rules in generated coupon mode"
                .to_owned(),
            fields: BTreeMap::from([(
                "coupon_mode".to_owned(),
                vec!["rule must be in 'generated' coupon mode".to_owned()],
            )]),
        });
    }
    let may_launch =
        check_new_codes_tx(&mut tx, rule_id, input.publication_token.as_deref()).await?;

    // Guessing resistance holds for the whole channel, not batch by batch (review P14E-011): a
    // random guess of a given shape may hit a code of any batch with that shape, so the batches
    // of one channel are serialized and their codes counted together.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('gelyan:coupon-batches:' || $1::text, 0))",
    )
    .bind(channel_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    let same_shape: i64 = sqlx::query_scalar(
        r#"
        SELECT COALESCE(SUM(requested_qty), 0)::bigint
        FROM sales_rule_coupon_batches
        WHERE channel_id = $1 AND format = $2 AND code_length = $3
          AND prefix = $4 AND suffix = $5 AND status <> 'failed'
        "#,
    )
    .bind(channel_id)
    .bind(input.format.as_str())
    .bind(code_length)
    .bind(&prefix)
    .bind(&suffix)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let channel_codes = u128::try_from(same_shape)
        .unwrap_or(0)
        .saturating_add(u128::try_from(quantity).unwrap_or(0));
    if channel_codes.saturating_mul(super::coupons::MIN_KEYSPACE_PER_CODE)
        > super::coupons::generation_capacity(input.format, code_length)
    {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "coupon keyspace shared with earlier batches is too small".to_owned(),
            fields: BTreeMap::from([(
                "code_length".to_owned(),
                vec![
                    "Avec les lots déjà créés sur ce canal au même format, ces codes seraient trop faciles à deviner. Allongez les codes ou choisissez un autre préfixe."
                        .to_owned(),
                ],
            )]),
        });
    }

    let batch_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO sales_rule_coupon_batches (
            rule_id, channel_id, requested_qty, code_length, format,
            prefix, suffix, dash_every, usage_limit, may_launch, status
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'queued')
        RETURNING id
        "#,
    )
    .bind(rule_id)
    .bind(channel_id)
    .bind(quantity)
    .bind(code_length)
    .bind(input.format.as_str())
    .bind(&prefix)
    .bind(&suffix)
    .bind(dash_every)
    .bind(usage_limit)
    .bind(may_launch)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| match map_rule_db_err(err) {
        GelyanError::Validation { fields, .. } => rule_field_err(
            "usage_limit",
            fields.values().flatten().next().map_or("", String::as_str),
        ),
        other => other,
    })?;

    let payload = json!({ "batch_id": batch_id });
    let job_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        VALUES ('default', $1, $2, 5)
        RETURNING id
        "#,
    )
    .bind(JOB_TYPE_PROMOTIONS_GENERATE_COUPONS)
    .bind(payload)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    sqlx::query("UPDATE sales_rule_coupon_batches SET job_id = $2 WHERE id = $1")
        .bind(batch_id)
        .bind(job_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;
    Ok(batch_id)
}

/// Fetch status & progress of a coupon generation batch.
pub async fn get_coupon_batch(
    pool: &PgPool,
    rule_id: Uuid,
    batch_id: Uuid,
) -> Result<CouponBatchView, GelyanError> {
    let row = sqlx::query(
        r#"
        SELECT id, rule_id, requested_qty, generated_qty, code_length, format,
               prefix, suffix, dash_every, usage_limit, status, error_message,
               created_at, completed_at
        FROM sales_rule_coupon_batches
        WHERE id = $1 AND rule_id = $2
        "#,
    )
    .bind(batch_id)
    .bind(rule_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("coupon_batch {batch_id}"),
    })?;

    batch_from_row(row)
}

/// Export all coupon codes belonging to `batch_id` as a spreadsheet-safe UTF-8 CSV.
pub async fn export_coupon_batch_csv(
    pool: &PgPool,
    rule_id: Uuid,
    batch_id: Uuid,
) -> Result<(String, String), GelyanError> {
    let _batch = get_coupon_batch(pool, rule_id, batch_id).await?;
    let rows: Vec<(String, Option<i32>, i32, OffsetDateTime)> = sqlx::query_as(
        r#"
        SELECT code, usage_limit, times_used, created_at
        FROM sales_rule_coupons
        WHERE rule_id = $1 AND batch_id = $2
        ORDER BY id ASC
        "#,
    )
    .bind(rule_id)
    .bind(batch_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let filename = format!("coupons-{}.csv", &batch_id.to_string()[..8]);
    let csv = format_coupon_batch_csv(&rows);
    Ok((filename, csv))
}

fn batch_from_row(row: sqlx::postgres::PgRow) -> Result<CouponBatchView, GelyanError> {
    Ok(CouponBatchView {
        id: row.try_get("id").map_err(db_err)?,
        rule_id: row.try_get("rule_id").map_err(db_err)?,
        requested_qty: row.try_get("requested_qty").map_err(db_err)?,
        generated_qty: row.try_get("generated_qty").map_err(db_err)?,
        code_length: row.try_get("code_length").map_err(db_err)?,
        format: CouponFormat::parse(row.try_get("format").map_err(db_err)?)?,
        prefix: row.try_get("prefix").map_err(db_err)?,
        suffix: row.try_get("suffix").map_err(db_err)?,
        dash_every: row.try_get("dash_every").map_err(db_err)?,
        usage_limit: row.try_get("usage_limit").map_err(db_err)?,
        status: CouponBatchStatus::parse(row.try_get("status").map_err(db_err)?)?,
        error_message: row.try_get("error_message").map_err(db_err)?,
        created_at: row.try_get("created_at").map_err(db_err)?,
        completed_at: row.try_get("completed_at").map_err(db_err)?,
    })
}

async fn ensure_rule_exists(pool: &PgPool, rule_id: Uuid) -> Result<(), GelyanError> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sales_rules WHERE id = $1)")
            .bind(rule_id)
            .fetch_one(pool)
            .await
            .map_err(db_err)?;
    if !exists {
        return Err(GelyanError::NotFound {
            resource: format!("sales_rule {rule_id}"),
        });
    }
    Ok(())
}

// ============================================================================
// Admin Simulation Panel (Zero DB Writes, Real Calculation Engine, §9)
// ============================================================================

/// Simulate cart rules on a merchant-supplied sample basket using the REAL promotion & VAT engines
/// inside a rolled-back transaction (zero DB writes).
pub async fn simulate_cart_rules(
    pool: &PgPool,
    input: &SimulationInput,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<SimulationResult, GelyanError> {
    // Same Art. 59c decision as the cart (review P14E-031): priced at origin first, and again at
    // destination only when its net after discounts takes the year over the threshold.
    match simulate_cart_rules_pass(pool, input, shipping_carriers, false).await? {
        (result, false) => Ok(result),
        (_, true) => Ok(
            simulate_cart_rules_pass(pool, input, shipping_carriers, true)
                .await?
                .0,
        ),
    }
}

/// What decides the class, the scope and the audience of an offer, drafted or saved.
struct OfferTerms {
    channel_id: Uuid,
    action_type: RuleActionType,
    announcement: Announcement,
    conditions: RuleConditions,
    is_active: bool,
    valid_from: OffsetDateTime,
    valid_to: Option<OffsetDateTime>,
    customer_group_ids: Vec<Uuid>,
}

impl OfferTerms {
    fn of(draft: &ValidatedRulePayload) -> Self {
        Self {
            channel_id: draft.channel_id,
            action_type: draft.action_type,
            announcement: draft.announcement,
            conditions: draft.conditions.clone(),
            is_active: draft.is_active,
            valid_from: draft.valid_from,
            valid_to: draft.valid_to,
            customer_group_ids: draft.customer_group_ids.clone(),
        }
    }

    fn audience(&self, running: Option<(Uuid, i64)>) -> DraftAudience<'_> {
        DraftAudience {
            groups: &self.customer_group_ids,
            countries: &self.conditions.destination_countries,
            is_active: self.is_active,
            from: self.valid_from,
            to: self.valid_to,
            running,
        }
    }
}

/// Class the database gives the offer once written. `running` is the saved campaign it continues,
/// with its generation: one already announced and in force keeps its class (review P14I-067).
async fn classify_offer_tx(
    tx: &mut Transaction<'_, Postgres>,
    terms: &OfferTerms,
    conditions: &Value,
    running: Option<(Uuid, i64)>,
) -> Result<OfferClass, GelyanError> {
    let (rule_id, generation) = running.unzip();
    let class: String = sqlx::query_scalar(
        "SELECT cart_offer_classify(jsonb_populate_record(NULL::sales_rules, jsonb_build_object(
             'id', $8::uuid, 'offer_generation', $9::bigint, 'is_active', $10::boolean,
             'channel_id', $1, 'action_type', $2, 'announcement', $3, 'conditions', $4::jsonb,
             'valid_period', tstzrange($5, $6, '[)'))), $7)",
    )
    .bind(terms.channel_id)
    .bind(terms.action_type.as_str())
    .bind(terms.announcement.as_str())
    .bind(conditions)
    .bind(terms.valid_from)
    .bind(terms.valid_to)
    .bind(&terms.customer_group_ids)
    .bind(rule_id)
    .bind(generation)
    .bind(terms.is_active)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    OfferClass::parse(&class)
}

/// Classify a draft like the database would, and give each product the reference price it has in the
/// running campaign, or would get from a launch made now.
async fn simulate_offer_tx(
    tx: &mut Transaction<'_, Postgres>,
    saved_rule_id: Option<Uuid>,
    draft: &ValidatedRulePayload,
    eval_now: OffsetDateTime,
    customer_group_id: Uuid,
    destination: Option<(&str, &str)>,
    products: &[Uuid],
) -> Result<(SimulatedOffer, BTreeMap<Uuid, LineReference>), GelyanError> {
    let conditions = serde_json::to_value(&draft.conditions).map_err(ser_err)?;
    // A saved campaign with the same terms keeps the reference prices it froze.
    let running = match saved_rule_id {
        Some(rule_id) => {
            SavedCampaign::under_draft(tx, rule_id, draft)
                .await?
                .running
        }
        None => None,
    };
    let terms = OfferTerms::of(draft);
    let classification = classify_offer_tx(tx, &terms, &conditions, running).await?;
    let scheduled = if !draft.is_active {
        Some(PublicationStatus::Inactive)
    } else if draft.valid_to.is_some_and(|to| to <= eval_now) {
        Some(PublicationStatus::Ended)
    } else if draft.valid_from > eval_now {
        Some(PublicationStatus::Scheduled)
    } else {
        None
    };
    if classification != OfferClass::Announced {
        let offer = SimulatedOffer {
            classification,
            status: scheduled.unwrap_or(PublicationStatus::Ready),
            indicative: false,
            scope: DraftScope::default(),
        };
        return Ok((offer, BTreeMap::new()));
    }

    let scope = draft_scope(tx, draft.channel_id, &conditions, &terms.audience(running)).await?;
    let mut references = provisional_references(
        tx,
        draft.channel_id,
        customer_group_id,
        destination,
        products,
    )
    .await?;
    let mut frozen = 0_usize;
    if let Some(rule) = running {
        let current = cart_references(
            tx,
            draft.channel_id,
            customer_group_id,
            destination,
            products,
            &[rule],
        )
        .await?;
        for product in products {
            if let Some(reference @ LineReference::Frozen { .. }) =
                current.of_product(*product).get(&rule.0)
            {
                references.insert(*product, *reference);
                frozen += 1;
            }
        }
    }
    let proven = references
        .values()
        .any(|reference| matches!(reference, LineReference::Frozen { .. }));
    // A product whose history is behind leaves the minimum unknown: the draft waits.
    let waiting = references
        .values()
        .any(|reference| matches!(reference, LineReference::Pending));
    let offer = SimulatedOffer {
        classification,
        status: scheduled.unwrap_or(if proven && !waiting {
            PublicationStatus::Ready
        } else {
            PublicationStatus::Warming
        }),
        indicative: frozen < products.len(),
        scope,
    };
    Ok((offer, references))
}

/// What publishing a draft would do, computed by the server before any write (reviews P14I-008,
/// P14I-015): the real classification, the products reached and left out, and whether the
/// merchant must confirm the scope of an announced reduction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationPreview {
    pub classification: OfferClass,
    pub scope: DraftScope,
    /// Products the draft reaches that the saved announced campaign does not reach yet.
    pub new_count: i64,
    /// Customer groups the draft reaches that the saved announced campaign does not reach yet
    /// (review P14I-042), sorted.
    pub added_group_ids: Vec<Uuid>,
    /// Destination countries the draft adds to those of the saved announced campaign, sorted.
    pub added_countries: Vec<String>,
    /// The saved campaign was limited to some destination countries and the draft lifts the
    /// limit: every other country is added.
    pub opens_all_countries: bool,
    /// First publication, new announcement, new terms (a new generation), a wider scope or a
    /// wider audience.
    pub needs_confirmation: bool,
    /// Digest of everything above (review P14I-050). The write compares it under the channel
    /// guard: a publication that needs a confirmation the merchant did not give for this exact
    /// preview is refused.
    pub confirmation_token: String,
}

impl PublicationPreview {
    fn new(
        classification: OfferClass,
        scope: DraftScope,
        new_count: i64,
        audience: AddedAudience,
        needs_confirmation: bool,
    ) -> Self {
        // The SKU is what the merchant read in the confirmation (review P14I-063).
        let excluded: Vec<(Uuid, &str, &str)> = scope
            .excluded
            .iter()
            .map(|product| {
                (
                    product.product_id,
                    product.sku.as_str(),
                    product.reason.as_str(),
                )
            })
            .collect();
        let unverified: Vec<(Uuid, &str, bool, Option<i64>)> = scope
            .unverified
            .iter()
            .map(|product| {
                (
                    product.product_id,
                    product.sku.as_str(),
                    product.partial,
                    product.next_check_at.map(OffsetDateTime::unix_timestamp),
                )
            })
            .collect();
        let canonical = json!([
            classification.as_str(),
            scope.affected_count,
            scope.verified_count,
            unverified,
            scope.excluded_count,
            excluded,
            new_count,
            audience.groups,
            audience.countries,
            audience.all_countries,
            needs_confirmation,
        ]);
        let confirmation_token = hex::encode(Sha256::digest(canonical.to_string().as_bytes()));
        Self {
            classification,
            scope,
            new_count,
            added_group_ids: audience.groups,
            added_countries: audience.countries,
            opens_all_countries: audience.all_countries,
            needs_confirmation,
            confirmation_token,
        }
    }
}

/// Preview the publication of a draft, strictly read-only.
pub async fn preview_sales_rule_publication(
    pool: &PgPool,
    saved_rule_id: Option<Uuid>,
    input: &UpsertSalesRuleInput,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
) -> Result<PublicationPreview, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    let mut draft = validate_upsert_input_tx(&mut tx, input, shipping_carriers).await?;
    // The same bounds as the write will keep: the preview and the write compare one draft.
    if let Some(rule_id) = saved_rule_id {
        keep_unedited_period_bounds_tx(&mut tx, rule_id, input, &mut draft).await?;
    }
    let preview = draft_preview_tx(&mut tx, saved_rule_id, &draft).await?;
    tx.rollback().await.map_err(db_err)?;
    Ok(preview)
}

/// What new codes for a saved rule would start, strictly read-only (review P14I-090): a campaign
/// whose last code is used, or that has none yet, launches with the first one it receives.
pub async fn preview_coupon_batch_publication(
    pool: &PgPool,
    rule_id: Uuid,
) -> Result<PublicationPreview, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    let (terms, saved) = saved_offer_tx(&mut tx, rule_id).await?;
    let preview = publication_preview_tx(&mut tx, Some((rule_id, &saved)), &terms).await?;
    tx.rollback().await.map_err(db_err)?;
    Ok(preview)
}

/// The terms of a saved rule and its campaign once it receives new codes.
async fn saved_offer_tx(
    tx: &mut Transaction<'_, Postgres>,
    rule_id: Uuid,
) -> Result<(OfferTerms, SavedCampaign), GelyanError> {
    let row = sqlx::query(
        "SELECT r.channel_id, r.action_type, r.announcement, r.conditions, r.is_active,
                lower(r.valid_period) AS valid_from, upper(r.valid_period) AS valid_to,
                r.offer_generation, now.running,
                now.running OR cart_offer_scheduled(r.channel_id, r.id) AS continues,
                ARRAY(SELECT g.customer_group_id FROM sales_rule_customer_groups g
                      WHERE g.rule_id = r.id ORDER BY g.customer_group_id) AS groups
         FROM sales_rules r
         CROSS JOIN LATERAL (
             SELECT cart_offer_running(r.channel_id, r.id) IS NOT NULL AS running) now
         WHERE r.id = $1",
    )
    .bind(rule_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("sales_rule {rule_id}"),
    })?;
    let terms = OfferTerms {
        channel_id: row.try_get("channel_id").map_err(db_err)?,
        action_type: RuleActionType::parse(row.try_get("action_type").map_err(db_err)?)?,
        announcement: Announcement::parse(row.try_get("announcement").map_err(db_err)?)?,
        conditions: parse_conditions(&row.try_get("conditions").map_err(db_err)?)?,
        is_active: row.try_get("is_active").map_err(db_err)?,
        valid_from: row.try_get("valid_from").map_err(db_err)?,
        valid_to: row.try_get("valid_to").map_err(db_err)?,
        customer_group_ids: row.try_get("groups").map_err(db_err)?,
    };
    let generation: i64 = row.try_get("offer_generation").map_err(db_err)?;
    let saved = SavedCampaign {
        running: row
            .try_get::<bool, _>("running")
            .map_err(db_err)?
            .then_some((rule_id, generation)),
        continues: row.try_get("continues").map_err(db_err)?,
    };
    Ok((terms, saved))
}

/// New codes start only what the merchant confirmed, like a write of the rule. A progressive
/// reduction that would no longer be announced has no steps to follow: it needs another campaign.
/// Returns whether the codes may still launch a campaign when they are written later: not when a
/// client that confirms launches only added codes to a campaign in force (review P14I-095).
async fn check_new_codes_tx(
    tx: &mut Transaction<'_, Postgres>,
    rule_id: Uuid,
    seen: Option<&str>,
) -> Result<bool, GelyanError> {
    let (terms, saved) = saved_offer_tx(tx, rule_id).await?;
    if saved.continues || !terms.is_active {
        return Ok(seen.is_none() || saved.running.is_none());
    }
    let preview = publication_preview_tx(tx, Some((rule_id, &saved)), &terms).await?;
    let progressive: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM cart_offer_steps s
                        JOIN sales_rules r ON r.id = s.campaign_id AND r.offer_generation = s.generation
                        WHERE r.id = $1)",
    )
    .bind(rule_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if progressive && preview.classification != OfferClass::Announced {
        return Err(rule_field_err(
            "progressive_steps",
            "Plus aucun article seul n’atteint le montant minimum : cette réduction progressive ne peut pas repartir. Créez une nouvelle règle.",
        ));
    }
    check_token(&preview, seen)?;
    if preview.needs_confirmation {
        let covered: bool = sqlx::query_scalar("SELECT cart_offer_start_covered($1, $2)")
            .bind(terms.channel_id)
            .bind(terms.valid_from)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_err)?;
        if !covered {
            return Err(rule_field_err("valid_from", INCOMPLETE_HISTORY_FR));
        }
    }
    Ok(true)
}

/// Why a queued batch can no longer be written, in French for the Admin, or `None`. The answers of
/// `check_new_codes_tx` may have changed since the batch was queued.
pub(super) async fn queued_codes_refusal_tx(
    tx: &mut Transaction<'_, Postgres>,
    rule_id: Uuid,
    may_launch: bool,
) -> Result<Option<String>, GelyanError> {
    // No preview has an empty token.
    match check_new_codes_tx(tx, rule_id, (!may_launch).then_some("")).await {
        Ok(_) => Ok(None),
        Err(GelyanError::Conflict { .. }) => Ok(Some(
            "La campagne s’est terminée avant l’écriture de ces codes : ils en lanceraient une nouvelle. Générez un nouveau lot pour la confirmer."
                .to_owned(),
        )),
        Err(GelyanError::Validation { fields, .. }) => {
            Ok(fields.into_values().flatten().next())
        }
        Err(other) => Err(other),
    }
}

/// What publishing `draft` would do, read in `tx`: by the preview, and again by the write under
/// the channel guard (review P14I-050).
async fn draft_preview_tx(
    tx: &mut Transaction<'_, Postgres>,
    saved_rule_id: Option<Uuid>,
    draft: &ValidatedRulePayload,
) -> Result<PublicationPreview, GelyanError> {
    let saved = match saved_rule_id {
        Some(rule_id) => Some((
            rule_id,
            SavedCampaign::under_draft(tx, rule_id, draft).await?,
        )),
        None => None,
    };
    let saved = saved.as_ref().map(|(rule_id, saved)| (*rule_id, saved));
    publication_preview_tx(tx, saved, &OfferTerms::of(draft)).await
}

async fn publication_preview_tx(
    tx: &mut Transaction<'_, Postgres>,
    saved_rule: Option<(Uuid, &SavedCampaign)>,
    draft: &OfferTerms,
) -> Result<PublicationPreview, GelyanError> {
    let conditions = serde_json::to_value(&draft.conditions).map_err(ser_err)?;
    // A saved campaign with the same terms keeps the reference prices it froze.
    let running = saved_rule.and_then(|(_, saved)| saved.running);
    let continues = saved_rule.is_some_and(|(_, saved)| saved.continues);
    let classification = classify_offer_tx(tx, draft, &conditions, running).await?;
    let over: bool = sqlx::query_scalar("SELECT COALESCE($1 <= cart_offer_clock(), FALSE)")
        .bind(draft.valid_to)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;
    if classification != OfferClass::Announced || !draft.is_active || over {
        return Ok(PublicationPreview::new(
            classification,
            DraftScope::default(),
            0,
            AddedAudience::default(),
            false,
        ));
    }
    let scope = draft_scope(tx, draft.channel_id, &conditions, &draft.audience(running)).await?;
    // A saved campaign that is over, used up, or started before its date announces nothing yet or any
    // more (reviews P14I-082, P14I-090, P14I-091).
    let saved: Option<(bool, String, Value, Vec<Uuid>)> = match saved_rule {
        Some((rule_id, _)) => sqlx::query_as(
            "SELECT r.is_active AND COALESCE(upper(r.valid_period) > cart_offer_clock(), TRUE)
                        AND ($3 OR cart_offer_running(r.channel_id, r.id) IS NOT NULL
                             OR (cart_offer_scheduled(r.channel_id, r.id)
                                 AND $4 > cart_offer_clock())),
                    r.offer_class, r.conditions,
                    ARRAY(SELECT g.customer_group_id FROM sales_rule_customer_groups g
                          WHERE g.rule_id = r.id ORDER BY g.customer_group_id)
             FROM sales_rules r
             WHERE r.id = $1 AND r.channel_id = $2",
        )
        .bind(rule_id)
        .bind(draft.channel_id)
        .bind(continues)
        .bind(draft.valid_from)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?,
        None => None,
    };
    let mut audience = AddedAudience::default();
    let (new_count, announced_before) = match &saved {
        Some((true, saved_class, saved_conditions, saved_groups)) if saved_class == "announced" => {
            audience = AddedAudience::between(
                saved_groups,
                saved_conditions,
                &draft.customer_group_ids,
                &draft.conditions.destination_countries,
            );
            let widened: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM cart_offer_facts f
                 WHERE f.channel_id = $1 AND f.kind = 'product' AND f.to_revision IS NULL
                   AND f.payload -> 'stores' <> '[]'::jsonb AND f.payload -> 'prices' <> '[]'::jsonb
                   AND cart_offer_rule_covers($2, f.payload)
                   AND NOT cart_offer_rule_covers($3, f.payload)",
            )
            .bind(draft.channel_id)
            .bind(&conditions)
            .bind(saved_conditions)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_err)?;
            (widened, true)
        }
        _ => (scope.affected_count + scope.excluded_count, false),
    };
    let needs_confirmation =
        !announced_before || !continues || new_count > 0 || audience.is_wider();
    Ok(PublicationPreview::new(
        classification,
        scope,
        new_count,
        audience,
        needs_confirmation,
    ))
}

/// The write publishes what the merchant confirmed (review P14I-050): under the channel guard, the
/// preview is computed again; when it needs a confirmation, the token the merchant saw must be its
/// own. A revision of the catalogue that changes nothing the merchant confirms keeps the token.
async fn check_publication_token_tx(
    tx: &mut Transaction<'_, Postgres>,
    saved_rule_id: Option<Uuid>,
    draft: &ValidatedRulePayload,
    seen: Option<&str>,
) -> Result<(), GelyanError> {
    if seen.is_none() {
        return Ok(());
    }
    check_token(&draft_preview_tx(tx, saved_rule_id, draft).await?, seen)
}

fn check_token(preview: &PublicationPreview, seen: Option<&str>) -> Result<(), GelyanError> {
    if preview.needs_confirmation && seen.is_some_and(|seen| preview.confirmation_token != seen) {
        return Err(GelyanError::Conflict {
            code: "sales_rule_publication_changed".to_owned(),
            message: "what this rule would publish changed since it was previewed; preview and \
                      confirm it again"
                .to_owned(),
        });
    }
    Ok(())
}

/// Who the draft reaches that the saved announced campaign does not reach yet (review P14I-042):
/// new customer groups, new destination countries, or every country once a limit is lifted.
#[derive(Debug, Default)]
struct AddedAudience {
    groups: Vec<Uuid>,
    countries: Vec<String>,
    all_countries: bool,
}

impl AddedAudience {
    fn between(
        saved_groups: &[Uuid],
        saved_conditions: &Value,
        groups: &[Uuid],
        countries: &[String],
    ) -> Self {
        let mut added_groups: Vec<Uuid> = groups
            .iter()
            .filter(|group| !saved_groups.contains(group))
            .copied()
            .collect();
        added_groups.sort_unstable();
        added_groups.dedup();
        // No list means every country, before and after.
        let saved_countries: Vec<&str> = saved_conditions
            .get("destination_countries")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let (added_countries, all_countries) = if saved_countries.is_empty() {
            (Vec::new(), false)
        } else if countries.is_empty() {
            (Vec::new(), true)
        } else {
            let mut added: Vec<String> = countries
                .iter()
                .filter(|country| !saved_countries.contains(&country.as_str()))
                .cloned()
                .collect();
            added.sort_unstable();
            added.dedup();
            (added, false)
        };
        Self {
            groups: added_groups,
            countries: added_countries,
            all_countries,
        }
    }

    fn is_wider(&self) -> bool {
        !self.groups.is_empty() || !self.countries.is_empty() || self.all_countries
    }
}

/// What a saved rule is to the write under preview.
#[derive(Debug, Default)]
struct SavedCampaign {
    /// The rule and its generation when it is in force now and stays so: publishing keeps its
    /// frozen references and its generation.
    running: Option<(Uuid, i64)>,
    /// The write starts and interrupts nothing: the campaign goes on, still waits for its date, or
    /// stays without a usable code.
    continues: bool,
}

impl SavedCampaign {
    /// The saved rule beside a draft with the same commercial terms. Any other terms, a rule that is
    /// inactive or over, a start brought forward to now, a start put off, and codes given back to a
    /// used-up campaign, whatever its new start, all launch again from other references (reviews
    /// P14I-082, P14I-090, P14I-091, P14I-092).
    async fn under_draft(
        tx: &mut Transaction<'_, Postgres>,
        rule_id: Uuid,
        draft: &ValidatedRulePayload,
    ) -> Result<Self, GelyanError> {
        let row: Option<(Uuid, i64, bool, bool)> = sqlx::query_as(
            "SELECT r.id, r.offer_generation, now.running AND $11 <= cart_offer_clock(),
                    CASE WHEN now.running THEN $11 <= cart_offer_clock()
                         WHEN $11 > cart_offer_clock()
                              AND cart_offer_scheduled(r.channel_id, r.id) THEN TRUE
                         WHEN r.coupon_mode = 'single_code' THEN NOT EXISTS (
                             SELECT 1 FROM sales_rule_coupons c
                             WHERE c.rule_id = r.id AND ($12::int IS NULL OR c.times_used < $12))
                         ELSE cart_offer_rule_availability(r.id, r.coupon_mode)
                              NOT IN ('available', 'reserved') END
             FROM sales_rules r
             CROSS JOIN LATERAL (
                 SELECT cart_offer_running(r.channel_id, r.id) IS NOT NULL AS running) now
             WHERE r.id = $1 AND r.is_active AND r.action_type = $2 AND r.action_value = $3
               AND COALESCE(upper(r.valid_period) > cart_offer_clock(), TRUE)
               AND r.max_discounted_units IS NOT DISTINCT FROM $4 AND r.applies_to_shipping = $5
               AND r.coupon_mode = $6 AND r.announcement = $7
               AND ($8::text IS NULL OR EXISTS (
                    SELECT 1 FROM sales_rule_coupons c
                    WHERE c.rule_id = r.id AND c.code_normalized = $8))
               AND ARRAY(SELECT s.action_value FROM cart_offer_steps s
                         WHERE s.campaign_id = r.id AND s.generation = r.offer_generation
                         ORDER BY s.ordinal) = $9::numeric[]
               AND ARRAY(SELECT s.ends_at FROM cart_offer_steps s
                         WHERE s.campaign_id = r.id AND s.generation = r.offer_generation
                         ORDER BY s.ordinal) = $10::timestamptz[]",
        )
        .bind(rule_id)
        .bind(draft.action_type.as_str())
        .bind(draft.action_value)
        .bind(draft.max_discounted_units)
        .bind(draft.applies_to_shipping)
        .bind(draft.coupon_mode.as_str())
        .bind(draft.announcement.as_str())
        .bind(
            draft
                .single_coupon
                .as_ref()
                .map(|(_, normalized, _)| normalized),
        )
        .bind(
            draft
                .progressive_steps
                .iter()
                .map(|step| step.action_value)
                .collect::<Vec<_>>(),
        )
        .bind(
            draft
                .progressive_steps
                .iter()
                .map(|step| step.ends_at)
                .collect::<Vec<_>>(),
        )
        .bind(draft.valid_from)
        .bind(
            draft
                .single_coupon
                .as_ref()
                .and_then(|(_, _, limit)| *limit),
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?;
        Ok(
            row.map_or_else(Self::default, |(id, generation, running, continues)| Self {
                running: running.then_some((id, generation)),
                continues,
            }),
        )
    }
}

/// Placeholder that stands for "one valid generated code" in a draft simulation without a code.
pub const SIMULATED_GENERATED_CODE: &str = "SIMU-CODE";

/// Shown when an active 100 % rule with shipping would make carts free (decision 34).
pub(crate) const UNIVERSAL_FREE_RULE_FR: &str = "Une règle à 100 % livraison comprise rendrait gratuit chaque panier qu’elle touche, même au-delà d’un seuil : ajouter un article ne permettrait jamais de payer, et les commandes à 0 € ne sont pas encore possibles. Limitez la règle à certains produits, excluez-en, ou baissez le pourcentage.";

/// Shown when a shared or automatic offer is declared personal (decisions 3 and 45).
pub(crate) const PERSONAL_NEEDS_INDIVIDUAL_CODES_FR: &str = "Une offre personnelle utilise des codes générés à usage unique, remis chacun à un client choisi. Un code partagé ou une règle automatique s’adresse au public : choisissez « Publique ».";

/// Most steps of one progressive reduction.
const MAX_PROGRESSIVE_STEPS: usize = 20;

/// Most lines one simulation may hold (review P14E-012).
const MAX_SIMULATION_LINES: usize = 100;
/// Highest simulated shipping amount (review P14E-012).
const MAX_SIMULATION_SHIPPING: Decimal = Decimal::from_parts(1_000_000, 0, 0, false, 0);

/// One simulation pass; the flag says whether the cart must be priced again at destination.
async fn simulate_cart_rules_pass(
    pool: &PgPool,
    input: &SimulationInput,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    force_destination: bool,
) -> Result<(SimulationResult, bool), GelyanError> {
    if input.items.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "simulation requires at least one item".to_owned(),
            fields: BTreeMap::from([(
                "items".to_owned(),
                vec!["add at least one product to simulate".to_owned()],
            )]),
        });
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    // Enforce read-only semantics at PostgreSQL level: simulation NEVER writes to the database.
    // One snapshot keeps prices, rules and reference prices consistent without the channel guard.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    let ch = sqlx::query(
        r#"
        SELECT
            ch.id, ch.legal_entity_id, ch.base_currency AS currency_code, ch.default_country,
            ch.default_tax_included, cur.minor_units,
            le.timezone, le.is_vat_exempt, le.vat_exemption_mention,
            oc.is_eu_vat_territory AS origin_is_eu,
            COALESCE(
                (SELECT s.locale FROM stores s WHERE s.channel_id = ch.id AND s.is_active = TRUE
                 ORDER BY s.is_default DESC, s.created_at ASC LIMIT 1),
                'fr-FR'
            ) AS store_locale
        FROM channels ch
        JOIN currencies cur ON cur.code = ch.base_currency
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        JOIN countries oc ON oc.code = ch.default_country
        WHERE ch.id = $1
        "#,
    )
    .bind(input.channel_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("channel {}", input.channel_id),
    })?;

    let currency = parse_currency(ch.try_get("currency_code").map_err(db_err)?)?;
    let minor_units = ch.try_get::<i16, _>("minor_units").map_err(db_err)? as u32;
    let channel_tax_included: bool = ch.try_get("default_tax_included").map_err(db_err)?;
    let origin_country: String = ch.try_get("default_country").map_err(db_err)?;
    let origin_is_eu: bool = ch.try_get("origin_is_eu").map_err(db_err)?;
    let is_vat_exempt: bool = ch.try_get("is_vat_exempt").map_err(db_err)?;
    let vat_exemption_mention: Option<String> =
        ch.try_get("vat_exemption_mention").map_err(db_err)?;
    let timezone: String = ch.try_get("timezone").map_err(db_err)?;
    let store_locale: String = ch.try_get("store_locale").map_err(db_err)?;

    let tax_settings = load_channel_tax_settings_tx(&mut tx, input.channel_id, None).await?;
    let seller = SellerTaxProfile {
        origin_country: origin_country.clone(),
        origin_is_eu_vat_territory: origin_is_eu,
        is_vat_exempt,
        vat_exemption_mention,
        cross_border_policy: tax_settings.cross_border_policy,
    };

    let has_explicit_destination = input
        .destination_country
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let dest_country = input
        .destination_country
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_uppercase)
        .unwrap_or_else(|| origin_country.clone());

    let dest_is_eu: bool = sqlx::query_scalar(
        "SELECT is_eu_vat_territory FROM countries WHERE code = $1 AND is_active = TRUE",
    )
    .bind(&dest_country)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: format!("unknown destination country '{dest_country}'"),
        fields: BTreeMap::from([(
            "destination_country".to_owned(),
            vec!["country not found or inactive".to_owned()],
        )]),
    })?;

    let eval_now: OffsetDateTime = sqlx::query_scalar("SELECT cart_offer_clock()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;

    let customer_group_id = match input.customer_group_id {
        Some(gid) => gid,
        None => {
            resolve_effective_customer_group_tx(&mut tx, input.channel_id, None)
                .await?
                .0
        }
    };
    let customer_tax_class_code: String = sqlx::query_scalar(
        r#"
        SELECT tc.code
        FROM customer_groups cg
        JOIN tax_classes tc ON tc.id = cg.tax_class_id
        WHERE cg.id = $1
        "#,
    )
    .bind(customer_group_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .unwrap_or_else(|| "customer_retail".to_owned());

    // Same bounds as a real cart (review P14E-012): with prices at most NUMERIC(19, 4), no line,
    // sum or shipping amount can overflow `Decimal`.
    if input
        .shipping_amount
        .is_some_and(|amt| amt < Decimal::ZERO || amt > MAX_SIMULATION_SHIPPING)
    {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "simulation shipping_amount is out of range".to_owned(),
            fields: BTreeMap::from([(
                "shipping_amount".to_owned(),
                vec!["Le port doit être compris entre 0 et 1 000 000.".to_owned()],
            )]),
        });
    }
    if input.items.len() > MAX_SIMULATION_LINES {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "too many simulation items".to_owned(),
            fields: BTreeMap::from([(
                "items".to_owned(),
                vec![format!("Simulez au plus {MAX_SIMULATION_LINES} articles.")],
            )]),
        });
    }

    // Pass 1: resolve all product rows & compute basket-level `requires_shipping` BEFORE resolving
    // VAT territories so line ordering (e.g. virtual before physical) never changes tax treatment.
    struct SimProductMeta {
        product_id: Uuid,
        parent_id: Option<Uuid>,
        sku: String,
        product_name: String,
        tax_class_id: Uuid,
        qty: Decimal,
    }
    let mut loaded_items: Vec<SimProductMeta> = Vec::with_capacity(input.items.len());
    let mut requires_shipping = false;

    for sim_item in &input.items {
        if sim_item.qty <= Decimal::ZERO
            || sim_item.qty > Decimal::from(crate::cart::MAX_CART_ITEM_QTY)
        {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "simulation item qty is out of range".to_owned(),
                fields: BTreeMap::from([(
                    "items".to_owned(),
                    vec![format!(
                        "Chaque quantité doit être positive et au plus de {} unités.",
                        crate::cart::MAX_CART_ITEM_QTY
                    )],
                )]),
            });
        }
        let prod = sqlx::query(
            r#"
            SELECT p.id, p.parent_id, p.sku, p.product_type, p.tax_class_id,
                   COALESCE(
                       (SELECT pt.name FROM product_translations pt
                        JOIN stores s ON s.id = pt.store_id
                        WHERE pt.product_id = p.id AND s.channel_id = $2
                        ORDER BY s.is_default DESC LIMIT 1),
                       p.sku
                   ) AS product_name
            FROM products p
            WHERE p.id = $1
            "#,
        )
        .bind(sim_item.product_id)
        .bind(input.channel_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("product {}", sim_item.product_id),
        })?;

        let prod_type: String = prod.try_get("product_type").map_err(db_err)?;
        if !matches!(prod_type.as_str(), "virtual" | "downloadable") {
            requires_shipping = true;
        }
        loaded_items.push(SimProductMeta {
            product_id: sim_item.product_id,
            parent_id: prod.try_get("parent_id").map_err(db_err)?,
            sku: prod.try_get("sku").map_err(db_err)?,
            product_name: prod.try_get("product_name").map_err(db_err)?,
            tax_class_id: prod.try_get("tax_class_id").map_err(db_err)?,
            qty: sim_item.qty,
        });
    }

    let mut promo_line_metas: Vec<PromotionsLineMeta> = Vec::with_capacity(loaded_items.len());
    let mut calc_lines: Vec<CalculationLineInput> = Vec::with_capacity(loaded_items.len());
    let mut line_names: Vec<(Uuid, String, String, Decimal)> =
        Vec::with_capacity(loaded_items.len());

    let dest_territory = resolve_vat_territory(&dest_country, "", requires_shipping, dest_is_eu);

    // Art. 59c: destination VAT once the year's distance sales are over EUR 10,000, as in the cart.
    let distance_sale = !is_vat_exempt
        && origin_is_eu
        && dest_territory.is_inside_eu_vat()
        && dest_territory
            .effective_country()
            .is_some_and(|dest| !dest.eq_ignore_ascii_case(&origin_country))
        && !tax_settings.oss_opted_in
        && currency == CurrencyCode::EUR;
    let mut use_destination = force_destination;
    let mut pending_threshold: Option<Decimal> = None;
    if distance_sale && !force_destination {
        let legal_entity_id: Uuid = ch.try_get("legal_entity_id").map_err(db_err)?;
        let totals = crate::tax::compute_oss_totals_tx(
            &mut tx,
            legal_entity_id,
            &origin_country,
            &timezone,
            eval_now,
        )
        .await?;
        if totals.should_apply_destination_vat(false, Decimal::ZERO) {
            use_destination = true;
        } else {
            pending_threshold = Some(totals.current_year_total_eur);
        }
    }

    for meta in loaded_items {
        let origin_tax_rate = if is_vat_exempt {
            Decimal::ZERO
        } else {
            lookup_tax_rule_at_tx(
                &mut tx,
                meta.tax_class_id,
                &customer_tax_class_code,
                &origin_country,
                "",
                "",
                Some(eval_now),
            )
            .await?
            .map(|r| r.rate)
            .ok_or_else(|| GelyanError::Internal {
                message: format!(
                    "missing origin tax rule for product {} in country {}",
                    meta.sku, origin_country
                ),
            })?
        };

        let base_price: Option<(Decimal, bool, Decimal)> = sqlx::query_as(
            r#"
            SELECT price, tax_included,
                   catalog_amount_on_tax_basis(price, tax_included, $5, $6) AS comparison_price
            FROM product_prices
            WHERE product_id = $1
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND min_qty <= $4
              AND valid_period @> $7
            ORDER BY comparison_price ASC, min_qty DESC, updated_at DESC, id ASC
            LIMIT 1
            "#,
        )
        .bind(meta.product_id)
        .bind(input.channel_id)
        .bind(currency.as_str())
        .bind(meta.qty)
        .bind(channel_tax_included)
        .bind(origin_tax_rate)
        .bind(eval_now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;

        let Some((base_p, base_inc, base_comp)) = base_price else {
            return Err(GelyanError::Conflict {
                code: "product_price_missing".to_owned(),
                message: format!("no active price found for product {}", meta.sku),
            });
        };

        let promo_price: Option<(Decimal, bool, Decimal)> = sqlx::query_as(
            r#"
            SELECT promotional_price, tax_included,
                   catalog_amount_on_tax_basis(promotional_price, tax_included, $4, $5) AS comparison_price
            FROM product_promotions
            WHERE product_id = $1
              AND channel_id = $2
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> $6
            ORDER BY comparison_price ASC, id ASC
            LIMIT 1
            "#,
        )
        .bind(meta.product_id)
        .bind(input.channel_id)
        .bind(currency.as_str())
        .bind(channel_tax_included)
        .bind(origin_tax_rate)
        .bind(eval_now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;

        let (unit_price, price_tax_included, is_on_sale) = match promo_price {
            Some((pp, p_inc, p_comp)) if p_comp < base_comp => (pp, p_inc, true),
            _ => (base_p, base_inc, false),
        };

        let eff_tax_country = if is_vat_exempt || !dest_territory.is_inside_eu_vat() {
            origin_country.as_str()
        } else if tax_settings.oss_opted_in || use_destination {
            dest_territory
                .effective_country()
                .unwrap_or(origin_country.as_str())
        } else {
            origin_country.as_str()
        };
        let rule_candidate = if is_vat_exempt || !dest_territory.is_inside_eu_vat() {
            None
        } else {
            lookup_tax_rule_at_tx(
                &mut tx,
                meta.tax_class_id,
                &customer_tax_class_code,
                eff_tax_country,
                "",
                "",
                Some(eval_now),
            )
            .await?
        };
        let resolved_tax =
            resolve_tax_rate_with_short_circuits(&seller, &dest_territory, false, rule_candidate)?;

        let item_id = Uuid::now_v7();
        promo_line_metas.push(PromotionsLineMeta {
            item_id,
            product_id: meta.product_id,
            parent_product_id: meta.parent_id,
            sku: meta.sku.clone(),
            qty: meta.qty,
            raw_unit_price: unit_price,
            price_tax_included,
            origin_tax_rate,
            dest_tax: resolved_tax.clone(),
            is_on_sale,
        });
        calc_lines.push(CalculationLineInput {
            item_id,
            qty: meta.qty,
            unit_price,
            price_tax_included,
            origin_tax_rate,
            tax: resolved_tax,
        });
        line_names.push((meta.product_id, meta.sku, meta.product_name, meta.qty));
    }

    // Optional simulated shipping.
    let mut calc_shipping: Option<CalculationShippingInput> = None;
    let mut raw_shipping_amount = Decimal::ZERO;
    let mut selected_shipping_owned: Option<(String, String)> = match (
        input
            .shipping_carrier_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        input
            .shipping_method_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(c), Some(m)) => Some((c.to_owned(), m.to_owned())),
        _ => None,
    };

    if requires_shipping
        && let Some(ship_amt) = input.shipping_amount.filter(|a| *a > Decimal::ZERO)
    {
        if selected_shipping_owned.is_none() {
            selected_shipping_owned = Some(("standard".to_owned(), "flat_rate".to_owned()));
        }
        let std_class_id: Uuid =
            sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
                .fetch_one(&mut *tx)
                .await
                .map_err(db_err)?;
        let ship_orig_rate = if is_vat_exempt {
            Decimal::ZERO
        } else {
            lookup_tax_rule_at_tx(
                &mut tx,
                std_class_id,
                &customer_tax_class_code,
                &origin_country,
                "",
                "",
                Some(eval_now),
            )
            .await?
            .map(|r| r.rate)
            .ok_or_else(|| GelyanError::Internal {
                message: format!("missing origin shipping tax rule in country {origin_country}"),
            })?
        };
        let dest_territory = resolve_vat_territory(&dest_country, "", true, dest_is_eu);
        let eff_tax_country = if is_vat_exempt || !dest_territory.is_inside_eu_vat() {
            origin_country.as_str()
        } else if tax_settings.oss_opted_in || use_destination {
            dest_territory
                .effective_country()
                .unwrap_or(origin_country.as_str())
        } else {
            origin_country.as_str()
        };
        let ship_cand = if is_vat_exempt || !dest_territory.is_inside_eu_vat() {
            None
        } else {
            lookup_tax_rule_at_tx(
                &mut tx,
                std_class_id,
                &customer_tax_class_code,
                eff_tax_country,
                "",
                "",
                Some(eval_now),
            )
            .await?
        };
        let ship_tax =
            resolve_tax_rate_with_short_circuits(&seller, &dest_territory, false, ship_cand)?;
        raw_shipping_amount = round_currency(
            effective_unit_price(
                ship_amt,
                channel_tax_included,
                channel_tax_included,
                ship_orig_rate,
                &ship_tax,
                &seller,
                minor_units,
            ),
            minor_units,
        );
        calc_shipping = Some(CalculationShippingInput {
            price: ship_amt,
            price_tax_included: channel_tax_included,
            discount: Decimal::ZERO,
            origin_tax_rate: ship_orig_rate,
            tax: ship_tax,
        });
    }

    // If a draft rule was supplied, validate it and evaluate it purely in memory alongside active
    // DB rules inside this READ ONLY transaction (zero DB writes, no spurious priority conflicts).
    let mut effective_coupon_code = input
        .coupon_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut offer: Option<SimulatedOffer> = None;
    let in_memory_draft = if let Some(draft) = &input.draft_rule {
        let v = validate_upsert_input_tx(&mut tx, draft, shipping_carriers).await?;
        if v.channel_id != input.channel_id {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "draft rule channel does not match simulation channel".to_owned(),
                fields: BTreeMap::from([(
                    "draft_rule.channel_id".to_owned(),
                    vec!["must match channel_id".to_owned()],
                )]),
            });
        }
        let draft_rule_id = input.draft_rule_id.unwrap_or_else(Uuid::now_v7);
        let products: Vec<Uuid> = promo_line_metas
            .iter()
            .map(|line| line.product_id)
            .collect();
        let (simulated, references) = simulate_offer_tx(
            &mut tx,
            input.draft_rule_id,
            &v,
            eval_now,
            customer_group_id,
            has_explicit_destination.then_some((dest_country.as_str(), "")),
            &products,
        )
        .await?;
        let is_announced = simulated.classification == OfferClass::Announced;
        offer = Some(simulated);
        let label = resolve_rule_label(&v.label_i18n, &store_locale, &v.name);
        let draft_value = v
            .progressive_steps
            .iter()
            .find(|step| step.starts_at <= eval_now && eval_now < step.ends_at)
            .map_or(v.action_value, |step| step.action_value);
        let action = match v.action_type {
            RuleActionType::Percent => RuleAction::Percent {
                value: draft_value,
                applies_to_shipping: v.applies_to_shipping,
            },
            RuleActionType::FixedPerItem => RuleAction::FixedPerItem {
                value: draft_value,
                max_discounted_units: v.max_discounted_units,
            },
            RuleActionType::FixedCart => RuleAction::FixedCart {
                value: v.action_value,
            },
            RuleActionType::FreeShipping => RuleAction::FreeShipping {
                methods: v.free_shipping_methods.clone(),
            },
        };

        let (coupon_code_display, coupon_code_normalized) = match v.coupon_mode {
            CouponMode::Automatic => (None, None),
            CouponMode::SingleCode => {
                if let Some((raw_code, norm_code, _)) = &v.single_coupon {
                    if effective_coupon_code.is_none() {
                        effective_coupon_code = Some(raw_code.clone());
                    }
                    (Some(raw_code.clone()), Some(norm_code.clone()))
                } else {
                    (None, None)
                }
            }
            CouponMode::Generated => {
                // A typed code stands for the draft only if it is one of this rule's own unused
                // generated codes (review P14E-013); any other code is looked up like at the
                // checkout. With no code, a placeholder marked as such stands for "a valid code".
                match effective_coupon_code
                    .as_deref()
                    .and_then(|c| normalize_coupon_code(c).ok())
                {
                    Some((display, normalized)) => {
                        let owned = match input.draft_rule_id {
                            Some(rule_id) => sqlx::query_scalar::<_, bool>(
                                r#"
                                SELECT EXISTS (
                                    SELECT 1 FROM sales_rule_coupons
                                    WHERE rule_id = $1 AND channel_id = $2
                                      AND code_normalized = $3
                                      AND (usage_limit IS NULL OR times_used < usage_limit)
                                )
                                "#,
                            )
                            .bind(rule_id)
                            .bind(input.channel_id)
                            .bind(&normalized)
                            .fetch_one(&mut *tx)
                            .await
                            .map_err(db_err)?,
                            None => false,
                        };
                        if owned {
                            (Some(display), Some(normalized))
                        } else {
                            (None, None)
                        }
                    }
                    None if effective_coupon_code.is_none() => {
                        effective_coupon_code = Some(SIMULATED_GENERATED_CODE.to_owned());
                        (
                            Some(SIMULATED_GENERATED_CODE.to_owned()),
                            Some(SIMULATED_GENERATED_CODE.to_owned()),
                        )
                    }
                    None => (None, None),
                }
            }
        };

        let rule = PromotionRuleInput {
            rule_id: draft_rule_id,
            label,
            priority: v.priority,
            created_at: eval_now,
            updated_at: eval_now,
            stop_further_rules: v.stop_further_rules,
            announcement: v.announcement,
            is_announced,
            generation: 1,
            action,
            conditions: v.conditions,
            coupon_id: (v.coupon_mode != CouponMode::Automatic).then(Uuid::now_v7),
            coupon_code: coupon_code_display.clone(),
            uses_per_customer: v.uses_per_customer,
            uses_per_guest_email: v.uses_per_guest_email,
        };
        Some(InMemoryDraftRule {
            replaces_rule_id: input.draft_rule_id,
            rule,
            coupon_mode: v.coupon_mode,
            customer_group_ids: v.customer_group_ids,
            coupon_code_normalized,
            coupon_code_display,
            references,
        })
    } else {
        None
    };

    let promo_eval = evaluate_cart_promotions_with_draft_in_tx(
        &mut tx,
        input.channel_id,
        &store_locale,
        currency,
        minor_units,
        channel_tax_included,
        &seller,
        None,
        Some(customer_group_id),
        eval_now,
        effective_coupon_code.as_deref(),
        requires_shipping,
        has_explicit_destination,
        &dest_country,
        "",
        selected_shipping_owned
            .as_ref()
            .map(|(c, m)| (c.as_str(), m.as_str())),
        raw_shipping_amount,
        &promo_line_metas,
        in_memory_draft.as_ref(),
    )
    .await?;

    if let Some(ref mut ship) = calc_shipping {
        ship.discount = promo_eval.calc.shipping_discount;
    }

    let calc_out = calculate_cart_totals_with_line_discounts(
        &CartCalculationInput {
            currency,
            minor_units,
            channel_tax_included,
            seller,
            lines: calc_lines,
            shipping: calc_shipping,
            cart_discount_amount: Decimal::ZERO,
        },
        Some(&promo_eval.calc.line_discounts),
    )?;

    // STRICTLY roll back — simulation NEVER writes anything to the database.
    tx.rollback().await.map_err(db_err)?;

    let fmt = |v: Decimal| -> (Money, String) {
        let m = Money::rounded(v, currency, minor_units);
        let s = m.display_for_locale_with_minor_units(&store_locale, minor_units);
        (m, s)
    };

    let sim_lines = calc_out
        .lines
        .iter()
        .zip(line_names)
        .zip(&promo_line_metas)
        .map(|((line, (product_id, sku, product_name, qty)), meta)| {
            let (u_excl, u_excl_d) = fmt(line.unit_price_excl_tax);
            let (u_incl, u_incl_d) = fmt(line.unit_price_incl_tax);
            let (r_disc, r_disc_d) = fmt(line.row_discount_amount);
            let (r_tax, r_tax_d) = fmt(line.row_tax_amount);
            let (r_excl, r_excl_d) = fmt(line.row_total_excl_tax);
            let (r_incl, r_incl_d) = fmt(line.row_total_incl_tax);
            SimulationLineResult {
                product_id,
                sku,
                product_name,
                qty: qty.normalize().to_string(),
                unit_price_excl_tax: u_excl,
                unit_price_excl_tax_display: u_excl_d,
                unit_price_incl_tax: u_incl,
                unit_price_incl_tax_display: u_incl_d,
                row_discount_amount: r_disc,
                row_discount_amount_display: r_disc_d,
                row_tax_amount: r_tax,
                row_tax_amount_display: r_tax_d,
                row_total_excl_tax: r_excl,
                row_total_excl_tax_display: r_excl_d,
                row_total_incl_tax: r_incl,
                row_total_incl_tax_display: r_incl_d,
                tax_rate_percent: format_rate(line.tax_rate, 2),
                cart_reductions: line_reductions(
                    &promo_eval.calc.applied_rules,
                    meta.item_id,
                    &store_locale,
                    minor_units,
                ),
            }
        })
        .collect();

    let (sub_excl, sub_excl_d) = fmt(calc_out.subtotal_excl_tax);
    let (sub_incl, sub_incl_d) = fmt(calc_out.subtotal_incl_tax);
    let (disc, disc_d) = fmt(calc_out.discount_amount);
    let (ship_excl, ship_excl_d) = fmt(calc_out.shipping_excl_tax);
    let (ship_incl, ship_incl_d) = fmt(calc_out.shipping_incl_tax);
    let needs_destination = !use_destination
        && pending_threshold.is_some_and(|current_year_total| {
            current_year_total + (calc_out.grand_total - calc_out.tax_amount)
                > crate::tax::EU_OSS_THRESHOLD_EUR
        });
    let (tax, tax_d) = fmt(calc_out.tax_amount);
    let (grand, grand_d) = fmt(calc_out.grand_total);

    let coupon_status = if let Some(status) = promo_eval.calc.coupon_status {
        Some(status)
    } else if let Some(code) = effective_coupon_code
        && promo_eval.coupon_auto_removed
    {
        Some(CartCouponStatus {
            status: "invalid".to_owned(),
            code,
            reason: None,
        })
    } else {
        None
    };

    Ok((
        SimulationResult {
            currency_code: currency,
            currency_minor_units: minor_units,
            channel_tax_included,
            lines: sim_lines,
            applied_rules: promo_eval.calc.applied_rules,
            coupon_status,
            subtotal_excl_tax: sub_excl,
            subtotal_excl_tax_display: sub_excl_d,
            subtotal_incl_tax: sub_incl,
            subtotal_incl_tax_display: sub_incl_d,
            discount_amount: disc,
            discount_amount_display: disc_d,
            shipping_excl_tax: ship_excl,
            shipping_excl_tax_display: ship_excl_d,
            shipping_incl_tax: ship_incl,
            shipping_incl_tax_display: ship_incl_d,
            tax_amount: tax,
            tax_amount_display: tax_d,
            grand_total: grand,
            grand_total_display: grand_d,
            tax_breakdown: calc_out.tax_breakdown,
            offer,
        },
        needs_destination,
    ))
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("promotions database error: {err}"),
    }
}

fn ser_err(err: serde_json::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("promotions serialization error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    #[test]
    fn page_offset_refuses_overflow() {
        // Review P14E-025: the largest page that fits is accepted, the next one is a field error.
        let max_page = i64::MAX / 200 + 1;
        assert_eq!(page_offset(max_page, 200).unwrap(), (max_page - 1) * 200);
        assert!(matches!(
            page_offset(max_page + 1, 200),
            Err(GelyanError::Validation { fields, .. }) if fields.contains_key("page")
        ));
        assert!(page_offset(i64::MAX, 20).is_err());
    }

    #[test]
    fn normalize_throttle_ip_groups_ipv6_by_64_and_canonicalizes_mapped_ipv4() {
        let v4 = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
        let v4_mapped = IpAddr::V6("::ffff:203.0.113.7".parse::<Ipv6Addr>().unwrap());
        assert_eq!(normalize_throttle_ip(v4), "203.0.113.7");
        assert_eq!(normalize_throttle_ip(v4_mapped), "203.0.113.7");

        let v6_a = IpAddr::V6("2001:db8:abcd:1234::1".parse::<Ipv6Addr>().unwrap());
        let v6_b = IpAddr::V6(
            "2001:db8:abcd:1234:ffff:eeee:dddd:cccc"
                .parse::<Ipv6Addr>()
                .unwrap(),
        );
        let v6_other = IpAddr::V6("2001:db8:abcd:5678::1".parse::<Ipv6Addr>().unwrap());
        assert_eq!(normalize_throttle_ip(v6_a), "2001:db8:abcd:1234::/64");
        assert_eq!(normalize_throttle_ip(v6_a), normalize_throttle_ip(v6_b));
        assert_ne!(normalize_throttle_ip(v6_a), normalize_throttle_ip(v6_other));
    }

    #[test]
    fn format_action_value_display_uses_french_percent_and_money_formatting() {
        assert_eq!(
            format_action_value_display(
                RuleActionType::Percent,
                "10.00".parse().unwrap(),
                CurrencyCode::EUR,
                2,
                "fr-FR",
            ),
            "10\u{202F}%"
        );
        assert_eq!(
            format_action_value_display(
                RuleActionType::Percent,
                "12.50".parse().unwrap(),
                CurrencyCode::EUR,
                2,
                "fr-FR",
            ),
            "12,5\u{202F}%"
        );
        assert_eq!(
            format_action_value_display(
                RuleActionType::FixedCart,
                "15.5".parse().unwrap(),
                CurrencyCode::EUR,
                2,
                "fr-FR",
            ),
            "15,50\u{202F}€"
        );
        assert_eq!(
            format_action_value_display(
                RuleActionType::FreeShipping,
                Decimal::ZERO,
                CurrencyCode::EUR,
                2,
                "fr-FR",
            ),
            "Livraison offerte"
        );
    }
}
