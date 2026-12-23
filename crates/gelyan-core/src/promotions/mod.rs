//! Cart price rules & coupon codes domain module (`docs/specs/cart-price-rules-and-coupons.md`).
//!
//! Architecture boundaries:
//! - Pure primitives and explicit Rust types live in [`types`].
//! - The single authoritative discount calculation engine lives in [`calc`].
//! - Code normalisation, CSPRNG batch generation (`async_jobs`), and CSV export live in [`coupons`].
//! - PostgreSQL persistence, Admin CRUD, simulation, storefront apply/remove, and PlaceOrder
//!   usage lifecycle live in [`service`].
//! - Zero Axum dependencies.

pub mod calc;
pub mod coupons;
pub mod service;
pub mod types;

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// 256-bit HMAC key derived from `GELYAN_MASTER_KEY` (`"gelyan/coupon-guest-subject/v1"`)
/// for keying guest-email usage counters without ever storing plaintext emails.
#[derive(Clone)]
pub struct CouponSubjectKey {
    bytes: [u8; 32],
}

impl std::fmt::Debug for CouponSubjectKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CouponSubjectKey([REDACTED])")
    }
}

impl CouponSubjectKey {
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self { bytes }
    }

    /// Compute the 32-byte HMAC-SHA256 subject key for a normalised guest e-mail address.
    #[must_use]
    pub fn for_guest_email(&self, email: &str) -> [u8; 32] {
        let normalized = email.trim().to_ascii_lowercase();
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.bytes)
            .unwrap_or_else(|_| unreachable!("HMAC accepts 32-byte keys"));
        mac.update(b"guest:");
        mac.update(normalized.as_bytes());
        let mut out = [0_u8; 32];
        out.copy_from_slice(&mac.finalize().into_bytes());
        out
    }
}

/// Deterministic 32-byte subject key for a signed-in customer account UUID (non-PII).
#[must_use]
pub fn customer_subject_key(customer_id: Uuid) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"gelyan-customer-v1:");
    hasher.update(customer_id.as_bytes());
    let mut out = [0_u8; 32];
    out.copy_from_slice(&hasher.finalize());
    out
}

pub use calc::{
    AppliedRuleUsageTarget, LineReference, PromotionCalcInput, PromotionCalcOutput,
    PromotionLineInput, PromotionRuleInput, evaluate_cart_promotions,
    explain_announced_qualification,
};
pub use coupons::{
    CouponBatchGenerateHandler, DEFAULT_COUPON_CODE_LENGTH, JOB_TYPE_PROMOTIONS_GENERATE_COUPONS,
    MAX_COUPON_BATCH_QTY, format_coupon_batch_csv, generate_single_code, normalize_coupon_code,
    run_coupon_batch_generation, validate_generate_coupons_input,
};
pub use service::{
    COUPON_ATTEMPTS_PER_CART_HOUR, COUPON_ATTEMPTS_PER_IP_HOUR, EvaluatedCartPromotions,
    PromotionsLineMeta, PublicationPreview, ReservedUsageRecord, consume_order_usages_tx,
    create_sales_rule, deactivate_sales_rule, delete_sales_rule, enqueue_coupon_batch,
    evaluate_cart_promotions_in_tx, export_coupon_batch_csv, get_coupon_batch, get_sales_rule,
    list_customer_groups, list_rule_coupon_batches, list_rule_coupons, list_sales_rules,
    lock_and_increment_usage_counters_tx, preview_coupon_batch_publication,
    preview_sales_rule_publication, record_reserved_usages_tx, release_order_usages_tx,
    simulate_cart_rules, update_sales_rule, validate_and_resolve_storefront_coupon,
};
pub use types::{
    AnnouncedQualification, Announcement, AppliedRuleSnapshot, AttributeOptionCondition,
    CartCouponStatus, CartReduction, CouponBatchStatus, CouponBatchView, CouponFormat, CouponMode,
    CouponNotApplicableReason, CustomerGroupView, FreeShippingMethodRef, GenerateCouponsInput,
    OfferClass, PaginatedCouponBatches, PaginatedCoupons, PaginatedSalesRules, PersonalReason,
    ProgressiveStepInput, ProgressiveStepView, RuleAction, RuleActionType, RuleConditions,
    RuleLineReference, RuleLineShare, RuleReviewReason, SalesRuleCouponView, SalesRuleDetailView,
    SalesRuleListFilter, SalesRuleSort, SalesRuleStatus, SalesRuleSummaryView, SimulatedOffer,
    SimulationInput, SimulationLineInput, SimulationLineResult, SimulationResult,
    UpsertSalesRuleInput, UsageStatus, line_reductions,
};
