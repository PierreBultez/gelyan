//! OpenAPI 3.1 DTOs for cart price rules, coupon codes, batches, and simulation (Sprint P1.4e).
//!
//! All monetary amounts use [`Money`] (strictly JSON strings) alongside server-rendered
//! `*_display` strings. Public DTOs use `sales_rule_id` rather than legacy identifiers.

use std::collections::BTreeMap;
use std::str::FromStr;

use gelyan_core::offers::{PaginatedRuleReferences, RulePublication, RuleReference};
use gelyan_core::promotions::{
    AnnouncedQualification, Announcement, AppliedRuleSnapshot, AttributeOptionCondition,
    CartCouponStatus, CartReduction, CouponBatchView, CouponFormat, CouponMode,
    CouponNotApplicableReason, CustomerGroupView, FreeShippingMethodRef, GenerateCouponsInput,
    PaginatedCoupons, PaginatedSalesRules, PersonalReason, ProgressiveStepInput,
    ProgressiveStepView, RuleActionType, RuleConditions, SalesRuleCouponView, SalesRuleDetailView,
    SalesRuleSummaryView, SimulatedOffer, SimulationInput, SimulationLineInput,
    SimulationLineResult, SimulationResult, UpsertSalesRuleInput,
};
use gelyan_types::{CurrencyCode, GelyanError, Money};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::dto::TaxBreakdownEntryDto;

fn format_rfc3339(ts: OffsetDateTime) -> String {
    ts.format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
}

fn parse_optional_decimal(raw: Option<&str>, field: &str) -> Result<Option<Decimal>, GelyanError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    Decimal::from_str(val).map(Some).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec!["must be a valid decimal string".to_owned()],
        );
        GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!("invalid decimal value for {field}"),
            fields,
        }
    })
}

fn parse_required_decimal(raw: &str, field: &str) -> Result<Decimal, GelyanError> {
    Decimal::from_str(raw.trim()).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec!["must be a valid decimal string".to_owned()],
        );
        GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!("invalid decimal value for {field}"),
            fields,
        }
    })
}

fn parse_opt_rfc3339(
    raw: Option<&str>,
    field: &str,
) -> Result<Option<OffsetDateTime>, GelyanError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    OffsetDateTime::parse(val, &Rfc3339).map(Some).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec!["must be a valid RFC 3339 timestamp".to_owned()],
        );
        GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!("invalid RFC 3339 timestamp for {field}"),
            fields,
        }
    })
}

// ============================================================================
// Storefront & Shared Cart/Order Promotion DTOs
// ============================================================================

/// Storefront request body for `POST /api/store/v1/cart/coupon`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ApplyCartCouponRequestDto {
    /// Coupon code entered by the shopper (4–32 characters in `[A-Z0-9-]`, matched case-insensitively).
    #[schema(example = "BIENVENUE10")]
    pub code: String,
}

/// Frozen promotion rule entry returned on carts, orders, and simulation results.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AppliedRuleDto {
    pub sales_rule_id: Uuid,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coupon_code: Option<String>,
    pub discount_amount: Money,
    #[schema(example = "10,00\u{202F}€")]
    pub discount_amount_display: String,
    pub shipping_discount_amount: Money,
    #[schema(example = "0,00\u{202F}€")]
    pub shipping_discount_amount_display: String,
    pub total_discount_amount: Money,
    #[schema(example = "10,00\u{202F}€")]
    pub total_discount_amount_display: String,
}

impl From<AppliedRuleSnapshot> for AppliedRuleDto {
    fn from(v: AppliedRuleSnapshot) -> Self {
        Self {
            sales_rule_id: v.rule_id,
            label: v.label,
            coupon_code: v.coupon_code,
            discount_amount: v.discount_amount,
            discount_amount_display: v.discount_amount_display,
            shipping_discount_amount: v.shipping_discount_amount,
            shipping_discount_amount_display: v.shipping_discount_amount_display,
            total_discount_amount: v.total_discount_amount,
            total_discount_amount_display: v.total_discount_amount_display,
        }
    }
}

/// One announced reduction on one line, calculated from the lowest price of the 30 days before its
/// announcement. Amounts are in the price mode of the shop, always tax-included for consumers.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CartReductionDto {
    pub sales_rule_id: Uuid,
    pub label: String,
    /// Prior price of one unit.
    pub reference_unit_price: Money,
    #[schema(example = "80,00\u{202F}€")]
    pub reference_unit_price_display: String,
    #[schema(example = "1")]
    pub discounted_quantity: String,
    pub discount_amount: Money,
    #[schema(example = "36,00\u{202F}€")]
    pub discount_amount_display: String,
    /// Line amount right after this reduction.
    pub resulting_line_amount: Money,
    #[schema(example = "64,00\u{202F}€")]
    pub resulting_line_amount_display: String,
}

impl From<CartReduction> for CartReductionDto {
    fn from(v: CartReduction) -> Self {
        Self {
            sales_rule_id: v.sales_rule_id,
            label: v.label,
            reference_unit_price: v.reference_unit_price,
            reference_unit_price_display: v.reference_unit_price_display,
            discounted_quantity: v.discounted_quantity,
            discount_amount: v.discount_amount,
            discount_amount_display: v.discount_amount_display,
            resulting_line_amount: v.resulting_line_amount,
            resulting_line_amount_display: v.resulting_line_amount_display,
        }
    }
}

/// Structured reason why a valid coupon on the cart is currently not applying.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum CouponNotApplicableReasonDto {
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
    /// The delivery country is needed to know the prior price.
    PendingDestination,
    /// The prior price is not established yet.
    ReferencePending,
    NotCombinable,
}

impl From<CouponNotApplicableReason> for CouponNotApplicableReasonDto {
    fn from(v: CouponNotApplicableReason) -> Self {
        match v {
            CouponNotApplicableReason::MinimumSubtotal {
                missing_amount,
                missing_amount_display,
            } => Self::MinimumSubtotal {
                missing_amount,
                missing_amount_display,
            },
            CouponNotApplicableReason::MinimumQuantity {
                min_qty,
                current_qty,
            } => Self::MinimumQuantity {
                min_qty,
                current_qty,
            },
            CouponNotApplicableReason::NoEligibleItems => Self::NoEligibleItems,
            CouponNotApplicableReason::Destination => Self::Destination,
            CouponNotApplicableReason::PendingDestination => Self::PendingDestination,
            CouponNotApplicableReason::ReferencePending => Self::ReferencePending,
            CouponNotApplicableReason::NotCombinable => Self::NotCombinable,
        }
    }
}

/// Current coupon evaluation state attached to a cart or simulation response.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CartCouponStatusDto {
    /// `"applied"`, `"not_applicable"`, or (in simulation) `"invalid"`.
    pub status: String,
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<CouponNotApplicableReasonDto>,
}

impl From<CartCouponStatus> for CartCouponStatusDto {
    fn from(v: CartCouponStatus) -> Self {
        Self {
            status: v.status,
            code: v.code,
            reason: v.reason.map(Into::into),
        }
    }
}

// ============================================================================
// Admin Customer Groups
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCustomerGroupDto {
    pub id: Uuid,
    pub code: String,
    pub name: String,
}

impl From<CustomerGroupView> for AdminCustomerGroupDto {
    fn from(v: CustomerGroupView) -> Self {
        Self {
            id: v.id,
            code: v.code,
            name: v.name,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCustomerGroupListResponseDto {
    pub items: Vec<AdminCustomerGroupDto>,
}

// ============================================================================
// Admin Sales Rules CRUD
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAttributeOptionConditionDto {
    pub attribute_code: String,
    pub option_codes: Vec<String>,
}

impl From<AttributeOptionCondition> for AdminAttributeOptionConditionDto {
    fn from(v: AttributeOptionCondition) -> Self {
        Self {
            attribute_code: v.attribute_code,
            option_codes: v.option_codes,
        }
    }
}

impl From<AdminAttributeOptionConditionDto> for AttributeOptionCondition {
    fn from(v: AdminAttributeOptionConditionDto) -> Self {
        Self {
            attribute_code: v.attribute_code,
            option_codes: v.option_codes,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AdminRuleConditionsDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_subtotal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_qty: Option<i64>,
    #[serde(default)]
    pub destination_countries: Vec<String>,
    #[serde(default)]
    pub include_category_ids: Vec<Uuid>,
    #[serde(default)]
    pub exclude_category_ids: Vec<Uuid>,
    #[serde(default)]
    pub include_skus: Vec<String>,
    #[serde(default)]
    pub exclude_skus: Vec<String>,
    #[serde(default)]
    pub include_attribute_options: Vec<AdminAttributeOptionConditionDto>,
    #[serde(default)]
    pub exclude_attribute_options: Vec<AdminAttributeOptionConditionDto>,
    #[serde(default)]
    pub exclude_on_sale: bool,
}

impl From<RuleConditions> for AdminRuleConditionsDto {
    fn from(v: RuleConditions) -> Self {
        Self {
            min_subtotal: v.min_subtotal.map(|d| d.normalize().to_string()),
            min_qty: v.min_qty,
            destination_countries: v.destination_countries,
            include_category_ids: v.include_category_ids,
            exclude_category_ids: v.exclude_category_ids,
            include_skus: v.include_skus,
            exclude_skus: v.exclude_skus,
            include_attribute_options: v
                .include_attribute_options
                .into_iter()
                .map(Into::into)
                .collect(),
            exclude_attribute_options: v
                .exclude_attribute_options
                .into_iter()
                .map(Into::into)
                .collect(),
            exclude_on_sale: v.exclude_on_sale,
        }
    }
}

impl TryFrom<AdminRuleConditionsDto> for RuleConditions {
    type Error = GelyanError;

    fn try_from(v: AdminRuleConditionsDto) -> Result<Self, Self::Error> {
        Ok(Self {
            min_subtotal: parse_optional_decimal(
                v.min_subtotal.as_deref(),
                "conditions.min_subtotal",
            )?,
            min_qty: v.min_qty,
            destination_countries: v.destination_countries,
            include_category_ids: v.include_category_ids,
            exclude_category_ids: v.exclude_category_ids,
            include_skus: v.include_skus,
            exclude_skus: v.exclude_skus,
            include_attribute_options: v
                .include_attribute_options
                .into_iter()
                .map(Into::into)
                .collect(),
            exclude_attribute_options: v
                .exclude_attribute_options
                .into_iter()
                .map(Into::into)
                .collect(),
            exclude_on_sale: v.exclude_on_sale,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminFreeShippingMethodDto {
    pub carrier_code: String,
    pub method_code: String,
}

impl From<FreeShippingMethodRef> for AdminFreeShippingMethodDto {
    fn from(v: FreeShippingMethodRef) -> Self {
        Self {
            carrier_code: v.carrier_code,
            method_code: v.method_code,
        }
    }
}

impl From<AdminFreeShippingMethodDto> for FreeShippingMethodRef {
    fn from(v: AdminFreeShippingMethodDto) -> Self {
        Self {
            carrier_code: v.carrier_code,
            method_code: v.method_code,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAnnouncedQualificationDto {
    pub is_announced: bool,
    pub reason_code: String,
    pub explanation_fr: String,
}

impl From<AnnouncedQualification> for AdminAnnouncedQualificationDto {
    fn from(v: AnnouncedQualification) -> Self {
        Self {
            is_announced: v.is_announced,
            reason_code: v.reason_code,
            explanation_fr: v.explanation_fr,
        }
    }
}

/// Where an offer stands, apart from the activation the merchant asked for.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminRulePublicationDto {
    /// `"inactive"`, `"scheduled"`, `"warming"`, `"partially_ready"`, `"ready"`, `"blocked"`,
    /// `"exhausted"`, or `"ended"`.
    pub status: String,
    /// Products the announced reduction reaches. Zero for any other offer.
    pub affected_count: i64,
    /// Products with a frozen reference price.
    pub ready_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub next_check_at: Option<String>,
    /// `"coverage"`, `"destination"`, `"unsupported_market"`, `"not_payable"`, `"priority"`,
    /// `"quota"`, or `"gap"`.
    pub reasons: Vec<String>,
}

impl From<RulePublication> for AdminRulePublicationDto {
    fn from(v: RulePublication) -> Self {
        Self {
            status: v.status.as_str().to_owned(),
            affected_count: v.affected_count,
            ready_count: v.ready_count,
            next_check_at: v.next_check_at.map(format_rfc3339),
            reasons: v
                .reasons
                .into_iter()
                .map(|reason| reason.as_str().to_owned())
                .collect(),
        }
    }
}

/// One declared step of a progressive reduction, as saved.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProgressiveStepDto {
    #[schema(format = DateTime)]
    pub starts_at: String,
    #[schema(format = DateTime)]
    pub ends_at: String,
    /// Local wall-clock datetime in `channel_timezone` (`YYYY-MM-DDTHH:MM`).
    pub starts_at_local: String,
    pub ends_at_local: String,
    pub action_value: String,
    #[schema(example = "20\u{202F}%")]
    pub action_value_display: String,
}

impl From<ProgressiveStepView> for AdminProgressiveStepDto {
    fn from(v: ProgressiveStepView) -> Self {
        Self {
            starts_at: format_rfc3339(v.starts_at),
            ends_at: format_rfc3339(v.ends_at),
            starts_at_local: v.starts_at_local,
            ends_at_local: v.ends_at_local,
            action_value: v.action_value,
            action_value_display: v.action_value_display,
        }
    }
}

/// One step of a progressive reduction to save.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpsertAdminProgressiveStepDto {
    /// Local wall-clock datetime (`YYYY-MM-DDTHH:MM` or RFC 3339 instant) in the store timezone.
    pub starts_at: String,
    pub ends_at: String,
    /// Decimal string.
    pub action_value: String,
}

/// Frozen reference price of one product, for one group in one set of destinations.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminRuleReferenceDto {
    pub product_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub customer_group_name: String,
    /// Country codes. `CC!` is the part of a country under other VAT rules.
    pub destinations: Vec<String>,
    /// Same vocabulary as the publication status of the rule.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub launched_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub window_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_unit_price: Option<Money>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "80,00\u{202F}€")]
    pub reference_unit_price_display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offered_unit_price: Option<Money>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "64,00\u{202F}€")]
    pub offered_unit_price_display: Option<String>,
    /// Where the lowest price came from: `"catalogue"`, `"automatic"`, or `"code"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub next_check_at: Option<String>,
}

impl From<RuleReference> for AdminRuleReferenceDto {
    fn from(v: RuleReference) -> Self {
        Self {
            product_id: v.product_id,
            sku: v.sku,
            product_name: v.product_name,
            customer_group_name: v.customer_group_name,
            destinations: v.destinations,
            status: v.status.as_str().to_owned(),
            reason: v.reason.map(|reason| reason.as_str().to_owned()),
            launched_at: v.launched_at.map(format_rfc3339),
            window_start: v.window_start.map(format_rfc3339),
            reference_unit_price: v.reference,
            reference_unit_price_display: v.reference_display,
            offered_unit_price: v.offered,
            offered_unit_price_display: v.offered_display,
            source_kind: v.source_kind,
            next_check_at: v.next_check_at.map(format_rfc3339),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminRuleReferenceListResponseDto {
    pub items: Vec<AdminRuleReferenceDto>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

impl From<PaginatedRuleReferences> for AdminRuleReferenceListResponseDto {
    fn from(v: PaginatedRuleReferences) -> Self {
        Self {
            items: v.items.into_iter().map(Into::into).collect(),
            total: v.total,
            page: v.page,
            per_page: v.per_page,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSalesRuleSummaryDto {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub channel_code: String,
    pub channel_name: String,
    pub currency_code: CurrencyCode,
    pub name: String,
    pub label: String,
    pub is_active: bool,
    /// Server-computed status: `"active"`, `"scheduled"`, `"expired"`, or `"inactive"`.
    pub status: String,
    #[schema(format = DateTime)]
    pub valid_from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub valid_to: Option<String>,
    /// `"automatic"`, `"single_code"`, or `"generated"`.
    pub coupon_mode: String,
    /// `"public"` or `"personal"`.
    pub announcement: String,
    /// `"announced"`, `"conditional"`, `"personal"`, `"basket"`, or `"shipping"`.
    pub classification: String,
    pub publication: AdminRulePublicationDto,
    /// Why the rule was suspended for review: `"personal_shared_code"`,
    /// `"personal_unconfirmed"`, `"ambiguous_threshold"`, or `"universal_free"`. Cleared by the
    /// next save.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_reason: Option<String>,
    pub priority: i32,
    pub stop_further_rules: bool,
    /// `"percent"`, `"fixed_per_item"`, `"fixed_cart"`, or `"free_shipping"`.
    pub action_type: String,
    pub action_value: String,
    #[schema(example = "10,00\u{202F}€")]
    pub action_value_display: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub single_coupon_code: Option<String>,
    pub uses_count: i64,
    pub has_orders: bool,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[schema(format = DateTime)]
    pub updated_at: String,
}

impl From<SalesRuleSummaryView> for AdminSalesRuleSummaryDto {
    fn from(v: SalesRuleSummaryView) -> Self {
        Self {
            id: v.id,
            channel_id: v.channel_id,
            channel_code: v.channel_code,
            channel_name: v.channel_name,
            currency_code: v.currency_code,
            name: v.name,
            label: v.label,
            is_active: v.is_active,
            status: v.status.as_str().to_owned(),
            valid_from: format_rfc3339(v.valid_from),
            valid_to: v.valid_to.map(format_rfc3339),
            coupon_mode: v.coupon_mode.as_str().to_owned(),
            announcement: v.announcement.as_str().to_owned(),
            classification: v.classification.as_str().to_owned(),
            publication: v.publication.into(),
            review_reason: v.review_reason.map(|reason| reason.as_str().to_owned()),
            priority: v.priority,
            stop_further_rules: v.stop_further_rules,
            action_type: v.action_type.as_str().to_owned(),
            action_value: v.action_value,
            action_value_display: v.action_value_display,
            single_coupon_code: v.single_coupon_code,
            uses_count: v.uses_count,
            has_orders: v.has_orders,
            created_at: format_rfc3339(v.created_at),
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSalesRuleListResponseDto {
    pub items: Vec<AdminSalesRuleSummaryDto>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

impl From<PaginatedSalesRules> for AdminSalesRuleListResponseDto {
    fn from(v: PaginatedSalesRules) -> Self {
        Self {
            items: v.items.into_iter().map(Into::into).collect(),
            total: v.total,
            page: v.page,
            per_page: v.per_page,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSalesRuleDetailDto {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub channel_code: String,
    pub channel_name: String,
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub channel_tax_included: bool,
    pub channel_timezone: String,
    pub name: String,
    pub label_i18n: BTreeMap<String, String>,
    pub is_active: bool,
    pub status: String,
    #[schema(format = DateTime)]
    pub valid_from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub valid_to: Option<String>,
    /// Local wall-clock datetime string in `channel_timezone` (`YYYY-MM-DDTHH:MM`).
    pub valid_from_local: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_to_local: Option<String>,
    pub customer_group_ids: Vec<Uuid>,
    pub coupon_mode: String,
    pub announcement: String,
    pub priority: i32,
    pub stop_further_rules: bool,
    pub action_type: String,
    pub action_value: String,
    #[schema(example = "10,00\u{202F}€")]
    pub action_value_display: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_discounted_units: Option<i32>,
    pub applies_to_shipping: bool,
    pub free_shipping_methods: Vec<AdminFreeShippingMethodDto>,
    pub conditions: AdminRuleConditionsDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_per_customer: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_per_guest_email: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub single_coupon_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub single_coupon_usage_limit: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub single_coupon_times_used: Option<i32>,
    pub uses_count: i64,
    pub has_orders: bool,
    /// `"birthday"`, `"after_purchase"`, or `"individual_goodwill"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub personal_reason: Option<String>,
    pub individual_distribution_confirmed: bool,
    pub progressive_steps: Vec<AdminProgressiveStepDto>,
    pub announced_qualification: AdminAnnouncedQualificationDto,
    /// `"announced"`, `"conditional"`, `"personal"`, `"basket"`, or `"shipping"`.
    pub classification: String,
    pub publication: AdminRulePublicationDto,
    /// Why the rule was suspended for review: `"personal_shared_code"`,
    /// `"personal_unconfirmed"`, `"ambiguous_threshold"`, or `"universal_free"`. Cleared by the
    /// next save.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_reason: Option<String>,
    /// Whether the rule was active before its suspension for review.
    pub review_previous_active: bool,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[schema(format = DateTime)]
    pub updated_at: String,
}

impl From<SalesRuleDetailView> for AdminSalesRuleDetailDto {
    fn from(v: SalesRuleDetailView) -> Self {
        Self {
            id: v.id,
            channel_id: v.channel_id,
            channel_code: v.channel_code,
            channel_name: v.channel_name,
            currency_code: v.currency_code,
            currency_minor_units: v.currency_minor_units,
            channel_tax_included: v.channel_tax_included,
            channel_timezone: v.channel_timezone,
            name: v.name,
            label_i18n: v.label_i18n,
            is_active: v.is_active,
            status: v.status.as_str().to_owned(),
            valid_from: format_rfc3339(v.valid_from),
            valid_to: v.valid_to.map(format_rfc3339),
            valid_from_local: v.valid_from_local,
            valid_to_local: v.valid_to_local,
            customer_group_ids: v.customer_group_ids,
            coupon_mode: v.coupon_mode.as_str().to_owned(),
            announcement: v.announcement.as_str().to_owned(),
            priority: v.priority,
            stop_further_rules: v.stop_further_rules,
            action_type: v.action_type.as_str().to_owned(),
            action_value: v.action_value,
            action_value_display: v.action_value_display,
            max_discounted_units: v.max_discounted_units,
            applies_to_shipping: v.applies_to_shipping,
            free_shipping_methods: v
                .free_shipping_methods
                .into_iter()
                .map(Into::into)
                .collect(),
            conditions: v.conditions.into(),
            uses_per_customer: v.uses_per_customer,
            uses_per_guest_email: v.uses_per_guest_email,
            single_coupon_code: v.single_coupon_code,
            single_coupon_usage_limit: v.single_coupon_usage_limit,
            single_coupon_times_used: v.single_coupon_times_used,
            uses_count: v.uses_count,
            has_orders: v.has_orders,
            personal_reason: v.personal_reason.map(|reason| reason.as_str().to_owned()),
            individual_distribution_confirmed: v.individual_distribution_confirmed,
            progressive_steps: v.progressive_steps.into_iter().map(Into::into).collect(),
            announced_qualification: v.announced_qualification.into(),
            classification: v.classification.as_str().to_owned(),
            publication: v.publication.into(),
            review_reason: v.review_reason.map(|reason| reason.as_str().to_owned()),
            review_previous_active: v.review_previous_active,
            created_at: format_rfc3339(v.created_at),
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpsertAdminSalesRuleRequestDto {
    pub channel_id: Uuid,
    pub name: String,
    pub label_i18n: BTreeMap<String, String>,
    pub is_active: bool,
    /// Local wall-clock datetime (`YYYY-MM-DDTHH:MM` or RFC 3339 instant) in the store timezone.
    pub valid_from_local: String,
    #[serde(default)]
    pub valid_to_local: Option<String>,
    pub customer_group_ids: Vec<Uuid>,
    /// `"automatic"`, `"single_code"`, or `"generated"`.
    pub coupon_mode: String,
    /// `"public"` (default) or `"personal"`. Only generated single-use codes can be personal.
    #[serde(default)]
    pub announcement: Option<String>,
    /// Required for a personal offer: `"birthday"`, `"after_purchase"`, or
    /// `"individual_goodwill"`.
    #[serde(default)]
    pub personal_reason: Option<String>,
    /// The merchant gives each code to one chosen customer. Required for a personal offer.
    #[serde(default)]
    pub individual_distribution_confirmed: bool,
    /// Adjacent steps filling the whole period, with a benefit that only grows. Empty for a
    /// constant reduction.
    #[serde(default)]
    pub progressive_steps: Vec<UpsertAdminProgressiveStepDto>,
    pub priority: i32,
    #[serde(default)]
    pub stop_further_rules: bool,
    /// `"percent"`, `"fixed_per_item"`, `"fixed_cart"`, or `"free_shipping"`.
    pub action_type: String,
    #[serde(default)]
    pub action_value: Option<String>,
    #[serde(default)]
    pub max_discounted_units: Option<i32>,
    #[serde(default)]
    pub applies_to_shipping: bool,
    #[serde(default)]
    pub free_shipping_methods: Vec<AdminFreeShippingMethodDto>,
    #[serde(default)]
    pub conditions: AdminRuleConditionsDto,
    #[serde(default)]
    pub uses_per_customer: Option<i32>,
    #[serde(default)]
    pub uses_per_guest_email: Option<i32>,
    #[serde(default)]
    pub single_coupon_code: Option<String>,
    #[serde(default)]
    pub single_coupon_usage_limit: Option<i32>,
    /// Optimistic concurrency token (RFC 3339 `updated_at`) checked on `PUT`.
    #[serde(default)]
    #[schema(format = DateTime)]
    pub expected_updated_at: Option<String>,
    /// `confirmation_token` of the publication preview shown to the merchant. When given, the
    /// write recomputes the preview under the channel guard and answers `409
    /// sales_rule_publication_changed` if it needs a confirmation that was not given for that
    /// exact classification, scope and audience.
    #[serde(default)]
    pub publication_token: Option<String>,
}

impl TryFrom<UpsertAdminSalesRuleRequestDto> for UpsertSalesRuleInput {
    type Error = GelyanError;

    fn try_from(v: UpsertAdminSalesRuleRequestDto) -> Result<Self, Self::Error> {
        let coupon_mode = CouponMode::parse_input(&v.coupon_mode, "coupon_mode")?;
        let announcement = v
            .announcement
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|raw| Announcement::parse_input(raw, "announcement"))
            .transpose()?;
        let personal_reason = v
            .personal_reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|raw| PersonalReason::parse_input(raw, "personal_reason"))
            .transpose()?;
        let progressive_steps = v
            .progressive_steps
            .into_iter()
            .enumerate()
            .map(|(idx, step)| {
                Ok(ProgressiveStepInput {
                    starts_at: step.starts_at,
                    ends_at: step.ends_at,
                    action_value: parse_required_decimal(
                        &step.action_value,
                        &format!("progressive_steps[{idx}].action_value"),
                    )?,
                })
            })
            .collect::<Result<Vec<_>, GelyanError>>()?;
        let action_type = RuleActionType::parse_input(&v.action_type, "action_type")?;
        let action_value = parse_optional_decimal(v.action_value.as_deref(), "action_value")?
            .unwrap_or(Decimal::ZERO);
        let conditions = RuleConditions::try_from(v.conditions)?;
        let expected_updated_at =
            parse_opt_rfc3339(v.expected_updated_at.as_deref(), "expected_updated_at")?;
        Ok(Self {
            channel_id: v.channel_id,
            name: v.name,
            label_i18n: v.label_i18n,
            is_active: v.is_active,
            valid_from: v.valid_from_local,
            valid_to: v.valid_to_local,
            customer_group_ids: v.customer_group_ids,
            coupon_mode,
            announcement,
            personal_reason,
            individual_distribution_confirmed: v.individual_distribution_confirmed,
            progressive_steps,
            priority: v.priority,
            stop_further_rules: v.stop_further_rules,
            action_type,
            action_value,
            max_discounted_units: v.max_discounted_units,
            applies_to_shipping: v.applies_to_shipping,
            free_shipping_methods: v
                .free_shipping_methods
                .into_iter()
                .map(Into::into)
                .collect(),
            conditions,
            uses_per_customer: v.uses_per_customer,
            uses_per_guest_email: v.uses_per_guest_email,
            single_coupon_code: v.single_coupon_code,
            single_coupon_usage_limit: v.single_coupon_usage_limit,
            expected_updated_at,
            publication_token: v.publication_token,
        })
    }
}

// ============================================================================
// Admin Coupons & Batch Generation
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSalesRuleCouponDto {
    pub id: Uuid,
    pub sales_rule_id: Uuid,
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_limit: Option<i32>,
    pub times_used: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<Uuid>,
    #[schema(format = DateTime)]
    pub created_at: String,
}

impl From<SalesRuleCouponView> for AdminSalesRuleCouponDto {
    fn from(v: SalesRuleCouponView) -> Self {
        Self {
            id: v.id,
            sales_rule_id: v.rule_id,
            code: v.code,
            usage_limit: v.usage_limit,
            times_used: v.times_used,
            batch_id: v.batch_id,
            created_at: format_rfc3339(v.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSalesRuleCouponListResponseDto {
    pub items: Vec<AdminSalesRuleCouponDto>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

impl From<PaginatedCoupons> for AdminSalesRuleCouponListResponseDto {
    fn from(v: PaginatedCoupons) -> Self {
        Self {
            items: v.items.into_iter().map(Into::into).collect(),
            total: v.total,
            page: v.page,
            per_page: v.per_page,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct GenerateAdminCouponsRequestDto {
    /// Number of unique codes to generate (`1..=100_000`).
    pub quantity: i32,
    /// Random segment length (defaults to 12).
    #[serde(default)]
    pub code_length: Option<i32>,
    /// `"alphanumeric"` (default), `"letters"`, or `"digits"`.
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub prefix: Option<String>,
    #[serde(default)]
    pub suffix: Option<String>,
    /// Optional dash interval (`None` = no dashes).
    #[serde(default)]
    pub dash_every: Option<i32>,
    /// Max uses per generated code (defaults to `1`).
    #[serde(default)]
    pub usage_limit: Option<i32>,
    /// `confirmation_token` of the preview of these codes. When given and the codes would start an
    /// announced campaign that was not confirmed as shown, the answer is `409
    /// sales_rule_publication_changed`.
    #[serde(default)]
    pub publication_token: Option<String>,
}

impl TryFrom<GenerateAdminCouponsRequestDto> for GenerateCouponsInput {
    type Error = GelyanError;

    fn try_from(v: GenerateAdminCouponsRequestDto) -> Result<Self, Self::Error> {
        let format = match v.format.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => CouponFormat::parse_input(raw, "format")?,
            None => CouponFormat::Alphanumeric,
        };
        Ok(Self {
            quantity: v.quantity,
            code_length: v.code_length,
            format,
            prefix: v.prefix,
            suffix: v.suffix,
            dash_every: v.dash_every,
            usage_limit: v.usage_limit,
            publication_token: v.publication_token,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCouponBatchDto {
    pub id: Uuid,
    pub sales_rule_id: Uuid,
    /// `"queued"`, `"running"`, `"completed"`, or `"failed"`.
    pub status: String,
    pub requested_qty: i32,
    pub generated_qty: i32,
    pub code_length: i32,
    pub format: String,
    pub prefix: String,
    pub suffix: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dash_every: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_limit: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub completed_at: Option<String>,
}

impl From<CouponBatchView> for AdminCouponBatchDto {
    fn from(v: CouponBatchView) -> Self {
        Self {
            id: v.id,
            sales_rule_id: v.rule_id,
            status: v.status.as_str().to_owned(),
            requested_qty: v.requested_qty,
            generated_qty: v.generated_qty,
            code_length: v.code_length,
            format: v.format.as_str().to_owned(),
            prefix: v.prefix,
            suffix: v.suffix,
            dash_every: v.dash_every,
            usage_limit: v.usage_limit,
            error_message: v.error_message,
            created_at: format_rfc3339(v.created_at),
            completed_at: v.completed_at.map(format_rfc3339),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCouponBatchListResponseDto {
    pub items: Vec<AdminCouponBatchDto>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
    /// Whether any batch of the rule, on any page, is still queued or running.
    pub has_pending: bool,
}

// ============================================================================
// Admin Cart Simulation
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSimulationItemInputDto {
    pub product_id: Uuid,
    /// Decimal quantity string (e.g. `"2"`).
    pub qty: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SimulateAdminCartRulesRequestDto {
    pub channel_id: Uuid,
    #[serde(default)]
    pub customer_group_id: Option<Uuid>,
    #[serde(default)]
    pub destination_country: Option<String>,
    #[serde(default)]
    pub coupon_code: Option<String>,
    #[serde(default)]
    pub shipping_carrier_code: Option<String>,
    #[serde(default)]
    pub shipping_method_code: Option<String>,
    #[serde(default)]
    pub shipping_amount: Option<String>,
    pub items: Vec<AdminSimulationItemInputDto>,
    /// Optional existing rule id replaced by `draft_rule` during the rolled-back simulation.
    #[serde(default)]
    pub draft_sales_rule_id: Option<Uuid>,
    /// Optional unsaved draft rule evaluated live without writing to the database.
    #[serde(default)]
    pub draft_rule: Option<UpsertAdminSalesRuleRequestDto>,
}

impl TryFrom<SimulateAdminCartRulesRequestDto> for SimulationInput {
    type Error = GelyanError;

    fn try_from(v: SimulateAdminCartRulesRequestDto) -> Result<Self, Self::Error> {
        let mut items = Vec::with_capacity(v.items.len());
        for (idx, item) in v.items.into_iter().enumerate() {
            let qty = parse_required_decimal(&item.qty, &format!("items[{idx}].qty"))?;
            items.push(SimulationLineInput {
                product_id: item.product_id,
                qty,
            });
        }
        let shipping_amount =
            parse_optional_decimal(v.shipping_amount.as_deref(), "shipping_amount")?;
        let draft_rule = v
            .draft_rule
            .map(UpsertSalesRuleInput::try_from)
            .transpose()?;
        Ok(Self {
            channel_id: v.channel_id,
            customer_group_id: v.customer_group_id,
            destination_country: v.destination_country,
            shipping_carrier_code: v.shipping_carrier_code,
            shipping_method_code: v.shipping_method_code,
            shipping_amount,
            coupon_code: v.coupon_code,
            items,
            draft_rule_id: v.draft_sales_rule_id,
            draft_rule,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSimulationLineDto {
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
    /// Announced reductions applied to this line, in the order they applied.
    pub cart_reductions: Vec<CartReductionDto>,
}

impl From<SimulationLineResult> for AdminSimulationLineDto {
    fn from(v: SimulationLineResult) -> Self {
        Self {
            product_id: v.product_id,
            sku: v.sku,
            product_name: v.product_name,
            qty: v.qty,
            unit_price_excl_tax: v.unit_price_excl_tax,
            unit_price_excl_tax_display: v.unit_price_excl_tax_display,
            unit_price_incl_tax: v.unit_price_incl_tax,
            unit_price_incl_tax_display: v.unit_price_incl_tax_display,
            row_discount_amount: v.row_discount_amount,
            row_discount_amount_display: v.row_discount_amount_display,
            row_tax_amount: v.row_tax_amount,
            row_tax_amount_display: v.row_tax_amount_display,
            row_total_excl_tax: v.row_total_excl_tax,
            row_total_excl_tax_display: v.row_total_excl_tax_display,
            row_total_incl_tax: v.row_total_incl_tax,
            row_total_incl_tax_display: v.row_total_incl_tax_display,
            tax_rate_percent: v.tax_rate_percent,
            cart_reductions: v.cart_reductions.into_iter().map(Into::into).collect(),
        }
    }
}

/// A product the simulated draft leaves out.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminExcludedProductDto {
    pub product_id: Uuid,
    pub sku: String,
    /// `"perishable"` (always sold at its current price), `"unavailable"` (no cart can order it
    /// now) or `"coverage"` (fewer than 30 days of price history).
    pub reason: String,
}

/// A product an announced draft reaches without a reference price verified now for all its
/// customers. Those without one pay the current price until it is.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminUnverifiedProductDto {
    pub product_id: Uuid,
    pub sku: String,
    /// `true` when other customer groups or destinations do have a verified reference.
    pub partial: bool,
    /// First instant at which a missing reference can be verified. Absent when it is not known: the
    /// history is being brought up to date, or a price that cannot be confirmed still applies.
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub next_check_at: Option<OffsetDateTime>,
}

impl From<gelyan_core::offers::UnverifiedProduct> for AdminUnverifiedProductDto {
    fn from(v: gelyan_core::offers::UnverifiedProduct) -> Self {
        Self {
            product_id: v.product_id,
            sku: v.sku,
            partial: v.partial,
            next_check_at: v.next_check_at,
        }
    }
}

/// A draft to preview before it is saved.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PreviewAdminSalesRulePublicationRequestDto {
    /// The saved rule the draft replaces, if any.
    #[serde(default)]
    pub sales_rule_id: Option<Uuid>,
    pub rule: UpsertAdminSalesRuleRequestDto,
}

/// What saving the draft would publish, computed by the server before any write.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminPublicationPreviewDto {
    /// `"announced"`, `"conditional"`, `"personal"`, `"basket"`, or `"shipping"`.
    pub classification: String,
    /// Products the announced reduction reaches. Zero for any other offer or an inactive draft.
    pub affected_count: i64,
    /// Among them, products whose reference price is verified now for every customer the offer
    /// reaches. Absent when the offer does not start now: it is verified at its launch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_count: Option<i64>,
    /// First products without one, by SKU.
    pub unverified: Vec<AdminUnverifiedProductDto>,
    pub excluded_count: i64,
    /// First excluded products, by SKU.
    pub excluded: Vec<AdminExcludedProductDto>,
    /// Products the draft reaches that the saved announced campaign does not reach yet.
    pub new_count: i64,
    /// Customer groups the draft reaches that the saved announced campaign does not reach yet.
    pub added_customer_group_ids: Vec<Uuid>,
    /// ISO 3166-1 alpha-2 destination countries the draft adds to those of the saved campaign.
    pub added_destination_countries: Vec<String>,
    /// `true` when the saved campaign was limited to some destination countries and the draft
    /// lifts the limit, reaching every other country.
    pub opens_all_destination_countries: bool,
    /// `true` when the merchant must confirm the scope before saving: first publication, new
    /// announcement, new commercial terms, a wider scope, a wider audience, or a campaign that was
    /// over, used up or scheduled and would start now.
    pub needs_confirmation: bool,
    /// Digest of this preview, sent back as `publication_token` by the write it was shown for.
    pub confirmation_token: String,
}

impl From<gelyan_core::promotions::PublicationPreview> for AdminPublicationPreviewDto {
    fn from(v: gelyan_core::promotions::PublicationPreview) -> Self {
        Self {
            classification: v.classification.as_str().to_owned(),
            affected_count: v.scope.affected_count,
            verified_count: v.scope.verified_count,
            unverified: v.scope.unverified.into_iter().map(Into::into).collect(),
            excluded_count: v.scope.excluded_count,
            excluded: v
                .scope
                .excluded
                .into_iter()
                .map(|product| AdminExcludedProductDto {
                    product_id: product.product_id,
                    sku: product.sku,
                    reason: product.reason,
                })
                .collect(),
            new_count: v.new_count,
            added_customer_group_ids: v.added_group_ids,
            added_destination_countries: v.added_countries,
            opens_all_destination_countries: v.opens_all_countries,
            needs_confirmation: v.needs_confirmation,
            confirmation_token: v.confirmation_token,
        }
    }
}

/// How the simulated draft would be published.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSimulatedOfferDto {
    /// `"announced"`, `"conditional"`, `"personal"`, `"basket"`, or `"shipping"`.
    pub classification: String,
    /// Same vocabulary as the publication status of a saved rule.
    pub status: String,
    /// `true` when the reference prices shown are those of a launch made now. The real ones are
    /// frozen at publication.
    pub indicative: bool,
    /// Products the announced reduction reaches. Zero for any other offer.
    pub affected_count: i64,
    /// Among them, products whose reference price is verified now for every customer the offer
    /// reaches. Absent when the offer does not start now: it is verified at its launch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_count: Option<i64>,
    /// First products without one, by SKU.
    pub unverified: Vec<AdminUnverifiedProductDto>,
    pub excluded_count: i64,
    /// First excluded products, by SKU.
    pub excluded: Vec<AdminExcludedProductDto>,
}

impl From<SimulatedOffer> for AdminSimulatedOfferDto {
    fn from(v: SimulatedOffer) -> Self {
        Self {
            classification: v.classification.as_str().to_owned(),
            status: v.status.as_str().to_owned(),
            indicative: v.indicative,
            affected_count: v.scope.affected_count,
            verified_count: v.scope.verified_count,
            unverified: v.scope.unverified.into_iter().map(Into::into).collect(),
            excluded_count: v.scope.excluded_count,
            excluded: v
                .scope
                .excluded
                .into_iter()
                .map(|product| AdminExcludedProductDto {
                    product_id: product.product_id,
                    sku: product.sku,
                    reason: product.reason,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSimulationResultDto {
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub channel_tax_included: bool,
    pub lines: Vec<AdminSimulationLineDto>,
    pub applied_rules: Vec<AppliedRuleDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coupon_status: Option<CartCouponStatusDto>,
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
    pub tax_breakdown: Vec<TaxBreakdownEntryDto>,
    /// Present when a draft was simulated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offer: Option<AdminSimulatedOfferDto>,
}

impl From<SimulationResult> for AdminSimulationResultDto {
    fn from(v: SimulationResult) -> Self {
        Self {
            currency_code: v.currency_code,
            currency_minor_units: v.currency_minor_units,
            channel_tax_included: v.channel_tax_included,
            lines: v.lines.into_iter().map(Into::into).collect(),
            applied_rules: v.applied_rules.into_iter().map(Into::into).collect(),
            coupon_status: v.coupon_status.map(Into::into),
            subtotal_excl_tax: v.subtotal_excl_tax,
            subtotal_excl_tax_display: v.subtotal_excl_tax_display,
            subtotal_incl_tax: v.subtotal_incl_tax,
            subtotal_incl_tax_display: v.subtotal_incl_tax_display,
            discount_amount: v.discount_amount,
            discount_amount_display: v.discount_amount_display,
            shipping_excl_tax: v.shipping_excl_tax,
            shipping_excl_tax_display: v.shipping_excl_tax_display,
            shipping_incl_tax: v.shipping_incl_tax,
            shipping_incl_tax_display: v.shipping_incl_tax_display,
            tax_amount: v.tax_amount,
            tax_amount_display: v.tax_amount_display,
            grand_total: v.grand_total,
            grand_total_display: v.grand_total_display,
            tax_breakdown: v.tax_breakdown.into_iter().map(Into::into).collect(),
            offer: v.offer.map(Into::into),
        }
    }
}
