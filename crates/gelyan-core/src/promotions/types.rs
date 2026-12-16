//! Explicit domain types for cart price rules and coupon codes
//! (`docs/specs/cart-price-rules-and-coupons.md`).

use std::collections::BTreeMap;

use gelyan_types::{CurrencyCode, GelyanError, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// How a cart price rule is triggered (`docs/specs/cart-price-rules-and-coupons.md §2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CouponMode {
    Automatic,
    SingleCode,
    Generated,
}

impl CouponMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::SingleCode => "single_code",
            Self::Generated => "generated",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        match raw {
            "automatic" => Ok(Self::Automatic),
            "single_code" => Ok(Self::SingleCode),
            "generated" => Ok(Self::Generated),
            other => Err(GelyanError::Internal {
                message: format!("invalid sales_rules.coupon_mode '{other}'"),
            }),
        }
    }

    pub fn parse_input(raw: &str, field: &str) -> Result<Self, GelyanError> {
        match raw {
            "automatic" => Ok(Self::Automatic),
            "single_code" => Ok(Self::SingleCode),
            "generated" => Ok(Self::Generated),
            _ => Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: format!("invalid {field}"),
                fields: BTreeMap::from([(
                    field.to_owned(),
                    vec!["expected one of: automatic, single_code, generated".to_owned()],
                )]),
            }),
        }
    }

    #[must_use]
    pub const fn default_announcement(self) -> Announcement {
        match self {
            Self::Automatic | Self::SingleCode => Announcement::Public,
            Self::Generated => Announcement::Personal,
        }
    }
}

/// Omnibus announcement classification (`docs/specs/cart-price-rules-and-coupons.md §4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Announcement {
    Public,
    Personal,
}

impl Announcement {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Personal => "personal",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        match raw {
            "public" => Ok(Self::Public),
            "personal" => Ok(Self::Personal),
            other => Err(GelyanError::Internal {
                message: format!("invalid sales_rules.announcement '{other}'"),
            }),
        }
    }
    pub fn parse_input(raw: &str, field: &str) -> Result<Self, GelyanError> {
        match raw {
            "public" => Ok(Self::Public),
            "personal" => Ok(Self::Personal),
            _ => Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: format!("invalid {field}"),
                fields: BTreeMap::from([(
                    field.to_owned(),
                    vec!["expected one of: public, personal".to_owned()],
                )]),
            }),
        }
    }
}

/// Discriminant for rule discount action (`docs/specs/cart-price-rules-and-coupons.md §2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleActionType {
    Percent,
    FixedPerItem,
    FixedCart,
    FreeShipping,
}

impl RuleActionType {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Percent => "percent",
            Self::FixedPerItem => "fixed_per_item",
            Self::FixedCart => "fixed_cart",
            Self::FreeShipping => "free_shipping",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        match raw {
            "percent" => Ok(Self::Percent),
            "fixed_per_item" => Ok(Self::FixedPerItem),
            "fixed_cart" => Ok(Self::FixedCart),
            "free_shipping" => Ok(Self::FreeShipping),
            other => Err(GelyanError::Internal {
                message: format!("invalid sales_rules.action_type '{other}'"),
            }),
        }
    }
    pub fn parse_input(raw: &str, field: &str) -> Result<Self, GelyanError> {
        match raw {
            "percent" => Ok(Self::Percent),
            "fixed_per_item" => Ok(Self::FixedPerItem),
            "fixed_cart" => Ok(Self::FixedCart),
            "free_shipping" => Ok(Self::FreeShipping),
            _ => Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: format!("invalid {field}"),
                fields: BTreeMap::from([(
                    field.to_owned(),
                    vec![
                        "expected one of: percent, fixed_per_item, fixed_cart, free_shipping"
                            .to_owned(),
                    ],
                )]),
            }),
        }
    }
}

/// Carrier + method reference for restricted `free_shipping` actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FreeShippingMethodRef {
    pub carrier_code: String,
    pub method_code: String,
}

/// Validated typed action executed by a cart price rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAction {
    Percent {
        value: Decimal,
        applies_to_shipping: bool,
    },
    FixedPerItem {
        value: Decimal,
        max_discounted_units: Option<i32>,
    },
    FixedCart {
        value: Decimal,
    },
    FreeShipping {
        methods: Vec<FreeShippingMethodRef>,
    },
}

impl RuleAction {
    #[must_use]
    pub const fn action_type(&self) -> RuleActionType {
        match self {
            Self::Percent { .. } => RuleActionType::Percent,
            Self::FixedPerItem { .. } => RuleActionType::FixedPerItem,
            Self::FixedCart { .. } => RuleActionType::FixedCart,
            Self::FreeShipping { .. } => RuleActionType::FreeShipping,
        }
    }
}

/// Usage ledger lifecycle (`docs/specs/cart-price-rules-and-coupons.md §6 & §8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageStatus {
    Reserved,
    Consumed,
    Released,
}

impl UsageStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Consumed => "consumed",
            Self::Released => "released",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        match raw {
            "reserved" => Ok(Self::Reserved),
            "consumed" => Ok(Self::Consumed),
            "released" => Ok(Self::Released),
            other => Err(GelyanError::Internal {
                message: format!("invalid sales_rule_usages.status '{other}'"),
            }),
        }
    }
}

/// Server-computed display status of a rule at the current instant (`§9`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SalesRuleStatus {
    Active,
    Scheduled,
    Expired,
    Inactive,
}

impl SalesRuleStatus {
    #[must_use]
    pub fn compute(
        is_active: bool,
        valid_from: OffsetDateTime,
        valid_to: Option<OffsetDateTime>,
        now: OffsetDateTime,
    ) -> Self {
        if !is_active {
            return Self::Inactive;
        }
        if now < valid_from {
            return Self::Scheduled;
        }
        if valid_to.is_some_and(|end| now >= end) {
            return Self::Expired;
        }
        Self::Active
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Scheduled => "scheduled",
            Self::Expired => "expired",
            Self::Inactive => "inactive",
        }
    }
}

/// Attribute option condition (`attribute_code` matching one of `option_codes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttributeOptionCondition {
    pub attribute_code: String,
    pub option_codes: Vec<String>,
}

/// Closed-set typed conditions stored in `sales_rules.conditions` (`§2`).
///
/// Unknown JSON fields are rejected at deserialization (`deny_unknown_fields`) and blocked in SQL
/// by `sales_rule_conditions_valid(conditions)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleConditions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_subtotal: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_qty: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub destination_countries: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include_category_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_category_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include_skus: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_skus: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include_attribute_options: Vec<AttributeOptionCondition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_attribute_options: Vec<AttributeOptionCondition>,
    #[serde(default)]
    pub exclude_on_sale: bool,
}

impl RuleConditions {
    /// Normalize and validate all condition fields.
    pub fn normalize_and_validate(&mut self) -> Result<(), GelyanError> {
        let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();

        if let Some(sub) = self.min_subtotal
            && sub <= Decimal::ZERO
        {
            fields.insert(
                "conditions.min_subtotal".to_owned(),
                vec!["must be strictly greater than 0".to_owned()],
            );
        }
        if let Some(qty) = self.min_qty
            && qty <= 0
        {
            fields.insert(
                "conditions.min_qty".to_owned(),
                vec!["must be strictly greater than 0".to_owned()],
            );
        }

        let mut norm_countries = Vec::with_capacity(self.destination_countries.len());
        for raw in &self.destination_countries {
            let code = raw.trim().to_ascii_uppercase();
            if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
                fields
                    .entry("conditions.destination_countries".to_owned())
                    .or_default()
                    .push(format!("invalid ISO country code '{raw}'"));
            } else if !norm_countries.contains(&code) {
                norm_countries.push(code);
            }
        }
        self.destination_countries = norm_countries;

        let dedup_strings = |list: &Vec<String>| -> Vec<String> {
            let mut out = Vec::new();
            for s in list {
                let trimmed = s.trim();
                if !trimmed.is_empty()
                    && !out.iter().any(|x: &String| x.eq_ignore_ascii_case(trimmed))
                {
                    out.push(trimmed.to_owned());
                }
            }
            out
        };
        self.include_skus = dedup_strings(&self.include_skus);
        self.exclude_skus = dedup_strings(&self.exclude_skus);

        let dedup_uuids = |list: &Vec<Uuid>| -> Vec<Uuid> {
            let mut out = Vec::new();
            for &id in list {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
            out
        };
        self.include_category_ids = dedup_uuids(&self.include_category_ids);
        self.exclude_category_ids = dedup_uuids(&self.exclude_category_ids);

        let validate_attr_filters =
            |filters: &mut Vec<AttributeOptionCondition>,
             field_name: &str,
             errs: &mut BTreeMap<String, Vec<String>>| {
                let mut cleaned = Vec::new();
                for f in filters.drain(..) {
                    let attr = f.attribute_code.trim().to_owned();
                    if attr.is_empty() {
                        errs.entry(field_name.to_owned())
                            .or_default()
                            .push("attribute_code must not be empty".to_owned());
                        continue;
                    }
                    let opts = dedup_strings(&f.option_codes);
                    if opts.is_empty() {
                        errs.entry(field_name.to_owned()).or_default().push(format!(
                            "attribute '{attr}' requires at least one option code"
                        ));
                        continue;
                    }
                    cleaned.push(AttributeOptionCondition {
                        attribute_code: attr,
                        option_codes: opts,
                    });
                }
                *filters = cleaned;
            };
        validate_attr_filters(
            &mut self.include_attribute_options,
            "conditions.include_attribute_options",
            &mut fields,
        );
        validate_attr_filters(
            &mut self.exclude_attribute_options,
            "conditions.exclude_attribute_options",
            &mut fields,
        );

        if !fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid cart price rule conditions".to_owned(),
                fields,
            });
        }
        Ok(())
    }
}

/// Omnibus announced-reduction qualification explanation (shared between Admin UI and engine).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnouncedQualification {
    pub is_announced: bool,
    pub reason_code: String,
    pub explanation_fr: String,
}

/// Frozen snapshot entry stored in `carts.applied_rules_snapshot` and `orders.applied_rules_snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedRuleSnapshot {
    pub rule_id: Uuid,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coupon_code: Option<String>,
    /// Merchandise line discount allocated by this rule (`Σ line_shares`, exact to minor units).
    pub discount_amount: Money,
    pub discount_amount_display: String,
    /// Shipping discount allocated by this rule.
    pub shipping_discount_amount: Money,
    pub shipping_discount_amount_display: String,
    /// Combined discount (`discount_amount + shipping_discount_amount`).
    pub total_discount_amount: Money,
    pub total_discount_amount_display: String,
    /// Non-zero share of `discount_amount` per line, so Factur-X can emit one BG-27 allowance per
    /// rule with that rule's own BT-139 label (review CR-05). `item_id` is the cart item id in a
    /// cart snapshot and the order item id once frozen by PlaceOrder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_shares: Vec<RuleLineShare>,
    /// Whether the amounts above include VAT (the channel's price mode when the cart was priced).
    /// Frozen with the order so the invoice labels the discount from the sale, not from today's
    /// channel settings (review P14E-036). `None` on snapshots written before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amounts_tax_included: Option<bool>,
}

/// One rule's discount on one line, in the channel's price mode (TTC or HT).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleLineShare {
    pub item_id: Uuid,
    pub amount: Money,
}

/// Reason a valid coupon currently on a cart is not applying (`§5` & `§10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum CouponNotApplicableReason {
    MinimumSubtotal {
        missing_amount: Money,
        missing_amount_display: String,
    },
    MinimumQuantity {
        min_qty: i64,
        current_qty: i64,
    },
    NoEligibleItems,
    Destination,
    PendingDestination,
    /// A higher-priority rule applied with *Stop further rules*, so this coupon cannot stack
    /// with it (review CR-10).
    NotCombinable,
}

/// Current coupon state returned on storefront cart responses (`§5` & `§10`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartCouponStatus {
    /// `"applied"` or `"not_applicable"`.
    pub status: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<CouponNotApplicableReason>,
}

/// Character format for batch coupon generation (`§5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CouponFormat {
    Alphanumeric,
    Letters,
    Digits,
}

impl CouponFormat {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Alphanumeric => "alphanumeric",
            Self::Letters => "letters",
            Self::Digits => "digits",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        match raw {
            "alphanumeric" => Ok(Self::Alphanumeric),
            "letters" => Ok(Self::Letters),
            "digits" => Ok(Self::Digits),
            other => Err(GelyanError::Internal {
                message: format!("invalid coupon format '{other}'"),
            }),
        }
    }
    pub fn parse_input(raw: &str, field: &str) -> Result<Self, GelyanError> {
        match raw {
            "alphanumeric" => Ok(Self::Alphanumeric),
            "letters" => Ok(Self::Letters),
            "digits" => Ok(Self::Digits),
            _ => Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: format!("invalid {field}"),
                fields: BTreeMap::from([(
                    field.to_owned(),
                    vec!["expected one of: alphanumeric, letters, digits".to_owned()],
                )]),
            }),
        }
    }
}

/// Batch generation job status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CouponBatchStatus {
    Queued,
    Running,
    Completed,
    Failed,
}

impl CouponBatchStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, GelyanError> {
        match raw {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            other => Err(GelyanError::Internal {
                message: format!("invalid coupon batch status '{other}'"),
            }),
        }
    }
}

// ============================================================================
// Admin views & inputs
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerGroupView {
    pub id: Uuid,
    pub code: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesRuleSummaryView {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub channel_code: String,
    pub channel_name: String,
    pub currency_code: CurrencyCode,
    pub name: String,
    pub label: String,
    pub is_active: bool,
    pub status: SalesRuleStatus,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
    pub coupon_mode: CouponMode,
    pub announcement: Announcement,
    pub is_announced_reduction: bool,
    pub priority: i32,
    pub stop_further_rules: bool,
    pub action_type: RuleActionType,
    pub action_value: String,
    pub action_value_display: String,
    pub uses_count: i64,
    pub has_orders: bool,
    pub single_coupon_code: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesRuleDetailView {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub channel_code: String,
    pub channel_name: String,
    pub channel_timezone: String,
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub channel_tax_included: bool,
    pub name: String,
    pub label_i18n: BTreeMap<String, String>,
    pub is_active: bool,
    pub status: SalesRuleStatus,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
    pub valid_from_local: String,
    pub valid_to_local: Option<String>,
    pub coupon_mode: CouponMode,
    pub announcement: Announcement,
    pub announced_qualification: AnnouncedQualification,
    pub priority: i32,
    pub stop_further_rules: bool,
    pub action_type: RuleActionType,
    pub action_value: String,
    pub action_value_display: String,
    pub max_discounted_units: Option<i32>,
    pub applies_to_shipping: bool,
    pub free_shipping_methods: Vec<FreeShippingMethodRef>,
    pub conditions: RuleConditions,
    pub customer_group_ids: Vec<Uuid>,
    pub uses_per_customer: Option<i32>,
    pub uses_per_guest_email: Option<i32>,
    pub single_coupon_code: Option<String>,
    pub single_coupon_usage_limit: Option<i32>,
    pub single_coupon_times_used: Option<i32>,
    pub uses_count: i64,
    pub has_orders: bool,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct UpsertSalesRuleInput {
    pub channel_id: Uuid,
    pub name: String,
    pub label_i18n: BTreeMap<String, String>,
    pub is_active: bool,
    /// Local store datetime (`YYYY-MM-DDTHH:MM`) or RFC 3339 instant.
    pub valid_from: String,
    /// Optional local store datetime or RFC 3339 instant (`None` = open upper bound).
    pub valid_to: Option<String>,
    pub coupon_mode: CouponMode,
    pub announcement: Option<Announcement>,
    pub priority: i32,
    pub stop_further_rules: bool,
    pub action_type: RuleActionType,
    pub action_value: Decimal,
    pub max_discounted_units: Option<i32>,
    pub applies_to_shipping: bool,
    pub free_shipping_methods: Vec<FreeShippingMethodRef>,
    pub conditions: RuleConditions,
    pub customer_group_ids: Vec<Uuid>,
    pub uses_per_customer: Option<i32>,
    pub uses_per_guest_email: Option<i32>,
    pub single_coupon_code: Option<String>,
    pub single_coupon_usage_limit: Option<i32>,
    /// Optional optimistic concurrency token checked on `update_sales_rule`.
    pub expected_updated_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SalesRuleSort {
    #[default]
    PriorityAsc,
    PriorityDesc,
    CreatedDesc,
    NameAsc,
    UsesDesc,
}

#[derive(Debug, Clone, Default)]
pub struct SalesRuleListFilter {
    pub channel_id: Option<Uuid>,
    pub status: Option<SalesRuleStatus>,
    pub coupon_mode: Option<CouponMode>,
    pub q: Option<String>,
    pub sort: SalesRuleSort,
    pub page: i64,
    pub per_page: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginatedSalesRules {
    pub items: Vec<SalesRuleSummaryView>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesRuleCouponView {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub code: String,
    pub code_normalized: String,
    pub usage_limit: Option<i32>,
    pub times_used: i32,
    pub batch_id: Option<Uuid>,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginatedCoupons {
    pub items: Vec<SalesRuleCouponView>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

/// One page of a rule's generation batches, newest first (review P14E-020).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaginatedCouponBatches {
    pub items: Vec<CouponBatchView>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
    /// Whether any batch of the rule, on any page, is still queued or running.
    pub has_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CouponBatchView {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub requested_qty: i32,
    pub generated_qty: i32,
    pub code_length: i32,
    pub format: CouponFormat,
    pub prefix: String,
    pub suffix: String,
    pub dash_every: Option<i32>,
    pub usage_limit: Option<i32>,
    pub status: CouponBatchStatus,
    pub error_message: Option<String>,
    pub created_at: OffsetDateTime,
    pub completed_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone)]
pub struct GenerateCouponsInput {
    pub quantity: i32,
    pub code_length: Option<i32>,
    pub format: CouponFormat,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub dash_every: Option<i32>,
    pub usage_limit: Option<i32>,
}

#[derive(Debug, Clone)]
pub struct SimulationLineInput {
    pub product_id: Uuid,
    pub qty: Decimal,
}

#[derive(Debug, Clone)]
pub struct SimulationInput {
    pub channel_id: Uuid,
    pub customer_group_id: Option<Uuid>,
    pub destination_country: Option<String>,
    pub shipping_carrier_code: Option<String>,
    pub shipping_method_code: Option<String>,
    pub shipping_amount: Option<Decimal>,
    pub coupon_code: Option<String>,
    pub items: Vec<SimulationLineInput>,
    /// Optional unsaved draft rule to preview alongside (or replacing its existing ID) without DB writes.
    pub draft_rule_id: Option<Uuid>,
    pub draft_rule: Option<UpsertSalesRuleInput>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulationLineResult {
    pub product_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub qty: String,
    pub unit_price_excl_tax: Money,
    pub unit_price_excl_tax_display: String,
    pub unit_price_incl_tax: Money,
    pub unit_price_incl_tax_display: String,
    pub row_discount_amount: Money,
    pub row_discount_amount_display: String,
    pub row_tax_amount: Money,
    pub row_tax_amount_display: String,
    pub row_total_excl_tax: Money,
    pub row_total_excl_tax_display: String,
    pub row_total_incl_tax: Money,
    pub row_total_incl_tax_display: String,
    pub tax_rate_percent: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulationResult {
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub channel_tax_included: bool,
    pub lines: Vec<SimulationLineResult>,
    pub applied_rules: Vec<AppliedRuleSnapshot>,
    pub coupon_status: Option<CartCouponStatus>,
    pub subtotal_excl_tax: Money,
    pub subtotal_excl_tax_display: String,
    pub subtotal_incl_tax: Money,
    pub subtotal_incl_tax_display: String,
    pub discount_amount: Money,
    pub discount_amount_display: String,
    pub shipping_excl_tax: Money,
    pub shipping_excl_tax_display: String,
    pub shipping_incl_tax: Money,
    pub shipping_incl_tax_display: String,
    pub tax_amount: Money,
    pub tax_amount_display: String,
    pub grand_total: Money,
    pub grand_total_display: String,
    pub tax_breakdown: Vec<crate::tax::TaxBreakdownEntry>,
}
