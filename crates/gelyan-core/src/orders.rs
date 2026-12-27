//! Orthogonal 3-axis order lifecycle, FK-safe 3-phase `PlaceOrder`,
//! manual Bank Transfer confirmation, and exactly-once conditional cancel/expiry.
//!
//! Normative reference: `docs/specs/checkout-and-payment-state-machine.md`.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::Arc;

use gelyan_ext::{
    BankTransferInstructions, CarrierErrorCategory, CheckoutHook, CheckoutHookContext,
    PaymentInitiationContext, PaymentProvider, ShippingCarrier, classify_carrier_error,
};
use gelyan_types::{
    Address, CurrencyCode, FulfillmentStatus, GelyanError, Money, OrderNextAction,
    OrderPaymentStatus, OrderStatus, PaymentRefundStatus, PaymentStatus, calendar_year_in_timezone,
    fits_minor_units, format_rate, round_currency,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres, QueryBuilder, Row, Transaction};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::cart::{
    SelectedVariantOption, ShippingResolution, generate_opaque_token, hash_opaque_token,
    lock_active_cart_by_token, read_cart_pickup_search_context,
    recalculate_cart_tx_for_customer_with_clock, resolve_selected_shipping_with_basis_outside_tx,
    validate_active_country_tx,
};
use crate::catalog::parse_currency;
use crate::payments::{
    JOB_TYPE_STRIPE_EXPIRE_SESSION, align_session_expiry_outside_tx, default_cancel_url,
    default_success_url, mark_payment_attempt_failed,
};
use crate::pickup::{
    PickupPointSnapshot, PickupRecipientInput, build_relay_shipping_address,
    is_closed_for_next_7_days, today_in_paris, validate_pickup_recipient,
};
use crate::tax::TaxBreakdownEntry;

const DEFAULT_INVENTORY_SOURCE: &str = "default";

/// Pure domain representation of the 3 orthogonal order axes for transition checks (`§1.2` / `§1.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderAxes {
    pub order_status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub fulfillment_status: FulfillmentStatus,
}

impl OrderAxes {
    /// Enforce Invariant 1 (`§1.3`): a `pending` or `canceled` order MUST NEVER be shipped.
    #[must_use]
    pub const fn can_create_shipment(self) -> bool {
        matches!(
            self.order_status,
            OrderStatus::Confirmed | OrderStatus::OnHold | OrderStatus::Completed
        ) && matches!(
            self.payment_status,
            PaymentStatus::Authorized
                | PaymentStatus::Paid
                | PaymentStatus::PartiallyRefunded
                | PaymentStatus::Refunded
        )
    }

    /// Enforce Invariant 2 (`§1.3`): pre-invoice cancellation boundary.
    #[must_use]
    pub const fn can_cancel_pre_invoice(self) -> bool {
        matches!(
            self.order_status,
            OrderStatus::Draft | OrderStatus::Pending | OrderStatus::OnHold
        ) && matches!(
            self.payment_status,
            PaymentStatus::Unpaid | PaymentStatus::Pending | PaymentStatus::Failed
        ) && matches!(self.fulfillment_status, FulfillmentStatus::Unfulfilled)
    }

    /// Enforce Invariant 5 (`§1.3`): deterministic unhold restoration.
    #[must_use]
    pub const fn unhold_target_status(self) -> Option<OrderStatus> {
        if !matches!(self.order_status, OrderStatus::OnHold) {
            return None;
        }
        if matches!(
            self.payment_status,
            PaymentStatus::Authorized
                | PaymentStatus::Paid
                | PaymentStatus::PartiallyRefunded
                | PaymentStatus::Refunded
        ) {
            Some(OrderStatus::Confirmed)
        } else {
            Some(OrderStatus::Pending)
        }
    }

    /// Whether an order may be placed `on_hold` by an Admin operator (`§1.2`).
    #[must_use]
    pub const fn can_hold(self) -> bool {
        matches!(
            self.order_status,
            OrderStatus::Pending | OrderStatus::Confirmed
        )
    }

    /// Enforce orthogonal fulfillment progression (`§1.2` / `§1.3`):
    /// a `pending`, `canceled`, or unpaid order MUST NEVER advance fulfillment.
    #[must_use]
    pub const fn can_transition_fulfillment(self, target: FulfillmentStatus) -> bool {
        if !self.can_create_shipment() {
            return false;
        }
        matches!(
            (self.fulfillment_status, target),
            (
                FulfillmentStatus::Unfulfilled,
                FulfillmentStatus::PartiallyShipped | FulfillmentStatus::Shipped
            ) | (
                FulfillmentStatus::PartiallyShipped,
                FulfillmentStatus::Shipped
            ) | (
                FulfillmentStatus::Shipped,
                FulfillmentStatus::Delivered | FulfillmentStatus::Returned
            ) | (FulfillmentStatus::Delivered, FulfillmentStatus::Returned)
        )
    }

    /// Whether an order may transition to terminal `completed` (`§1.2`):
    /// requires `confirmed`, a settled payment, and delivered/returned fulfillment.
    #[must_use]
    pub const fn can_complete(self) -> bool {
        self.can_complete_with_untracked_shipments(false)
    }

    const fn can_complete_with_untracked_shipments(self, untracked_shipments: bool) -> bool {
        matches!(self.order_status, OrderStatus::Confirmed)
            && matches!(
                self.payment_status,
                PaymentStatus::Paid | PaymentStatus::PartiallyRefunded | PaymentStatus::Refunded
            )
            && (matches!(
                self.fulfillment_status,
                FulfillmentStatus::Delivered | FulfillmentStatus::Returned
            ) || (matches!(self.fulfillment_status, FulfillmentStatus::Shipped)
                && untracked_shipments))
    }

    /// Pure domain transition validator for Admin orthogonal 3-axis updates.
    pub fn apply_admin_transition(
        self,
        target_order_status: Option<OrderStatus>,
        target_fulfillment_status: Option<FulfillmentStatus>,
    ) -> Result<Self, &'static str> {
        self.apply_admin_transition_with_untracked_shipments(
            target_order_status,
            target_fulfillment_status,
            false,
        )
    }

    fn apply_admin_transition_with_untracked_shipments(
        self,
        target_order_status: Option<OrderStatus>,
        target_fulfillment_status: Option<FulfillmentStatus>,
        untracked_shipments: bool,
    ) -> Result<Self, &'static str> {
        let mut next = self;

        if let Some(target_fs) = target_fulfillment_status
            && target_fs != next.fulfillment_status
        {
            if !next.can_transition_fulfillment(target_fs) {
                return Err(
                    "illegal fulfillment_status transition for current order/payment/fulfillment state",
                );
            }
            next.fulfillment_status = target_fs;
        }

        if let Some(target_os) = target_order_status
            && target_os != next.order_status
        {
            match target_os {
                OrderStatus::OnHold => {
                    if !next.can_hold() {
                        return Err("only pending or confirmed orders can be placed on_hold");
                    }
                    next.order_status = OrderStatus::OnHold;
                }
                OrderStatus::Completed => {
                    if !next.can_complete_with_untracked_shipments(untracked_shipments) {
                        return Err(
                            "order can only be completed when confirmed, settled, and delivered, returned, or shipped without tracking",
                        );
                    }
                    next.order_status = OrderStatus::Completed;
                }
                OrderStatus::Pending | OrderStatus::Confirmed => {
                    if next.unhold_target_status() != Some(target_os) {
                        return Err(
                            "use dedicated unhold/payment workflows for pending/confirmed transitions",
                        );
                    }
                    next.order_status = target_os;
                }
                OrderStatus::Canceled => {
                    return Err("use dedicated cancel endpoint for pre-invoice cancellation");
                }
                OrderStatus::Draft => {
                    return Err("cannot transition an order back to draft");
                }
            }
        }

        Ok(next)
    }
}

/// Centralized settlement hook payload prepared for P2's immutable hash-chained payment journal (`§7.3`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PaymentSettlementEvent {
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub order_payment_id: Uuid,
    pub payment_refund_id: Option<Uuid>,
    pub event_kind: &'static str,
    pub amount: Money,
    pub settled_at: OffsetDateTime,
}

pub(crate) fn emit_payment_settlement_event(event: &PaymentSettlementEvent) {
    tracing::info!(
        legal_entity_id = %event.legal_entity_id,
        order_id = %event.order_id,
        order_payment_id = %event.order_payment_id,
        event_kind = event.event_kind,
        amount = %event.amount.display(),
        currency = %event.amount.currency,
        settled_at = %event.settled_at,
        "payment_settlement_event"
    );
}

/// Checkout input payload validated before Phase 1 (`§2.1`).
#[derive(Debug, Clone)]
pub struct PlaceOrderInput {
    pub cart_token: String,
    pub customer_email: String,
    pub customer_first_name: String,
    pub customer_last_name: String,
    pub billing_address: Address,
    pub shipping_address: Option<Address>,
    pub buyer_company_name: Option<String>,
    pub buyer_siren: Option<String>,
    pub buyer_vat_number: Option<String>,
    pub payment_provider_code: String,
    pub terms_accepted: bool,
    pub terms_version: String,
    pub expected_grand_total: Money,
    /// `CartView::pricing_revision` of the cart the shopper confirmed. Required when the cart holds
    /// an announced reduction (P1.4i, decision 25).
    pub pricing_revision: Option<String>,
}

/// Why the announced reductions of the cart are not the ones the shopper confirmed, if so.
fn announcement_drift(
    input: &PlaceOrderInput,
    cart: &crate::cart::CartView,
    ctx: &crate::cart::RecalculatedCartContext,
) -> Option<&'static str> {
    if ctx.unresolved_announcement {
        return Some(
            "the reference price of a reduction is not available; refresh the cart or remove the code",
        );
    }
    let announced = cart
        .items
        .iter()
        .any(|item| !item.cart_reductions.is_empty());
    match &input.pricing_revision {
        Some(revision) if *revision != cart.pricing_revision => {
            Some("the reductions of the cart changed; review the cart and confirm again")
        }
        None if announced => {
            Some("pricing_revision is required for a cart with an announced reduction")
        }
        _ => None,
    }
}

/// Output returned after Phase 1 + Phase 2 succeed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceOrderOutput {
    pub order_id: Uuid,
    pub order_number: String,
    pub order_status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub fulfillment_status: FulfillmentStatus,
    pub grand_total: Money,
    pub grand_total_display: String,
    pub tracking_token: String,
    pub expires_at: Option<OffsetDateTime>,
    pub redirect_url: Option<String>,
    pub bank_transfer_instructions: Option<BankTransferInstructions>,
    /// Human-readable shipping carrier + method description frozen at order creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipping_description: Option<String>,
    /// Frozen pick-up point snapshot when the order uses a relay delivery method (`schema: 1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pickup_point_snapshot: Option<PickupPointSnapshot>,
    /// Coupon code frozen on the order, if any (`P1.4e`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coupon_code: Option<String>,
    /// Applied cart price rules frozen on the order (`P1.4e`).
    #[serde(default)]
    pub applied_rules: Vec<crate::promotions::AppliedRuleSnapshot>,
}

/// Admin payload for manual Bank Transfer receipt confirmation (`§5.2`).
#[derive(Debug, Clone)]
pub struct ConfirmBankTransferInput {
    pub received_amount: Money,
    pub bank_reference: Option<String>,
    pub received_at: Option<OffsetDateTime>,
    pub comment: Option<String>,
    pub admin_id: Option<Uuid>,
}

/// Outcome of the idempotent unpaid-order expiration helper (`§4.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpireOrderOutcome {
    Expired,
    AlreadyHandled,
}

/// Compact Admin order list row surfacing the 3 orthogonal lifecycle axes and server-computed `next_action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminOrderSummary {
    pub id: Uuid,
    pub order_number: String,
    pub customer_email: String,
    pub customer_first_name: String,
    pub customer_last_name: String,
    pub buyer_company_name: Option<String>,
    pub buyer_siren: Option<String>,
    pub payment_method_title: Option<String>,
    pub order_status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub fulfillment_status: FulfillmentStatus,
    pub next_action: OrderNextAction,
    pub grand_total: Money,
    pub grand_total_display: String,
    pub total_paid: Money,
    pub total_paid_display: String,
    pub has_payment_anomaly: bool,
    pub expires_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
}

/// Order line snapshot returned in Admin order detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminOrderItemView {
    pub id: Uuid,
    pub product_id: Option<Uuid>,
    pub product_type: String,
    pub sku: String,
    pub product_name: String,
    pub qty_ordered: String,
    pub qty_invoiced: String,
    pub qty_shipped: String,
    pub qty_refunded: String,
    pub qty_canceled: String,
    pub qty_shippable: String,
    pub unit_price_excl_tax: Money,
    pub unit_price_incl_tax: Money,
    pub unit_price_incl_tax_display: String,
    pub tax_rate_percent: String,
    pub rate_display: String,
    pub row_discount_amount: Money,
    pub row_tax_amount: Money,
    pub row_total_excl_tax: Money,
    pub row_total_incl_tax: Money,
    pub row_total_incl_tax_display: String,
    pub selected_options: Vec<SelectedVariantOption>,
    /// Announced reductions frozen with the order, in the order they applied (P1.4i).
    pub cart_reductions: Vec<crate::promotions::CartReduction>,
    /// Photo frozen with the line; `None` once the merchant deleted it.
    pub image_url: Option<String>,
}

/// Payment attempt row returned in Admin order detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminOrderPaymentView {
    pub id: Uuid,
    pub attempt_number: i32,
    pub provider_code: String,
    pub method_title: String,
    pub provider_transaction_id: Option<String>,
    pub currency_code: CurrencyCode,
    pub amount_authorized: Money,
    pub amount_captured: Money,
    pub amount_captured_display: String,
    pub amount_refunded: Money,
    pub status: OrderPaymentStatus,
    pub created_at: OffsetDateTime,
}

/// Audit trail row returned in Admin order detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminOrderStatusHistoryView {
    pub id: Uuid,
    pub order_status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub fulfillment_status: FulfillmentStatus,
    pub comment: Option<String>,
    pub created_by_admin_id: Option<Uuid>,
    pub actor_display: String,
    pub created_at: OffsetDateTime,
}

/// Refund ledger row returned in Admin order detail (`payment_refunds` — Sprint 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminPaymentRefundView {
    pub id: Uuid,
    pub order_payment_id: Uuid,
    pub credit_memo_id: Option<Uuid>,
    pub provider_code: String,
    pub provider_refund_id: Option<String>,
    pub currency_code: CurrencyCode,
    pub amount: Money,
    pub amount_display: String,
    pub status: PaymentRefundStatus,
    /// Whether an Admin may settle this refund by hand (`mark-succeeded`), see
    /// [`refund_can_be_settled_manually`].
    pub can_mark_succeeded: bool,
    pub metadata: serde_json::Value,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// Whether an Admin may mark a `payment_refunds` row `succeeded` by hand (review Lot D, `m3`).
///
/// Bank-transfer refunds are always paid back manually by the merchant, so `pending` and `failed`
/// rows qualify. A PSP refund (Stripe) that is still `pending` is being executed by the worker with
/// its own idempotency key: settling it by hand could pay the customer twice. Only a `failed` PSP
/// refund (worker gave up) can be closed manually, after the merchant refunded outside Gelyan.
///
/// Mirrored by the SQL predicate in [`complete_admin_payment_refund`].
#[must_use]
pub fn refund_can_be_settled_manually(provider_code: &str, status: &str) -> bool {
    match status {
        "pending" => provider_code == "bank_transfer",
        "failed" => true,
        _ => false,
    }
}

/// Input payload for Admin orthogonal 3-axis order transition (`POST /api/admin/v1/orders/{id}/transition`).
#[derive(Debug, Clone)]
pub struct TransitionOrderAxesInput {
    pub order_status: Option<OrderStatus>,
    pub fulfillment_status: Option<FulfillmentStatus>,
    pub comment: Option<String>,
    pub admin_id: Option<Uuid>,
}

/// Input payload for auditable late-wire refund recovery on an already-canceled order (`§5.2.5`).
#[derive(Debug, Clone)]
pub struct RecordLateWireRefundInput {
    pub received_amount: Money,
    pub bank_reference: Option<String>,
    pub comment: Option<String>,
    pub admin_id: Option<Uuid>,
}

/// A stored VAT breakdown entry with display values for the order's currency and locale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminOrderTaxBreakdownEntry {
    pub snapshot: TaxBreakdownEntry,
    pub rate_display: String,
    pub taxable_amount_display: String,
    pub vat_amount_display: String,
}

/// Full Admin order detail view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminOrderDetail {
    pub id: Uuid,
    pub order_number: String,
    pub store_name: String,
    pub is_guest_order: bool,
    pub customer_email: String,
    pub customer_first_name: String,
    pub customer_last_name: String,
    pub buyer_company_name: Option<String>,
    pub buyer_siren: Option<String>,
    pub buyer_vat_number: Option<String>,
    pub order_status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub fulfillment_status: FulfillmentStatus,
    pub next_action: OrderNextAction,
    pub expires_at: Option<OffsetDateTime>,
    pub terms_accepted_at: OffsetDateTime,
    pub terms_version: String,
    pub retention_until: OffsetDateTime,
    pub currency_code: CurrencyCode,
    pub billing_address_snapshot: serde_json::Value,
    pub shipping_address_snapshot: Option<serde_json::Value>,
    pub shipping_carrier_code: Option<String>,
    pub shipping_method_code: Option<String>,
    pub shipping_description: Option<String>,
    pub pickup_point_snapshot: Option<PickupPointSnapshot>,
    pub coupon_code: Option<String>,
    pub applied_rules: Vec<crate::promotions::AppliedRuleSnapshot>,
    pub contract_snapshot: serde_json::Value,
    pub tax_breakdown_snapshot: Vec<AdminOrderTaxBreakdownEntry>,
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
    pub total_paid: Money,
    pub total_paid_display: String,
    pub amount_due_display: String,
    pub total_refunded: Money,
    pub total_refunded_display: String,
    pub has_payment_anomaly: bool,
    pub extension_data: serde_json::Value,
    pub items: Vec<AdminOrderItemView>,
    pub payments: Vec<AdminOrderPaymentView>,
    pub refunds: Vec<AdminPaymentRefundView>,
    pub history: Vec<AdminOrderStatusHistoryView>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// Format an annual sequence number deterministically without raw precision format specifiers.
///
/// `calendar_year` is the calendar year in the legal entity's timezone (`sequences.calendar_year`).
#[must_use]
pub fn format_sequence_number(
    prefix: &str,
    calendar_year: i16,
    value: i64,
    pad_length: i32,
    suffix: &str,
) -> String {
    let digits = value.to_string();
    let pad = usize::try_from(pad_length)
        .unwrap_or(6)
        .saturating_sub(digits.len());
    let mut out = String::with_capacity(prefix.len() + 5 + pad + digits.len() + suffix.len());
    out.push_str(prefix);
    out.push_str(&calendar_year.to_string());
    out.push('-');
    for _ in 0..pad {
        out.push('0');
    }
    out.push_str(&digits);
    out.push_str(suffix);
    out
}

/// Validate checkout pre-conditions strictly before opening Phase 1's SQL transaction (`§2.1`).
fn validate_place_order_input(
    input: &PlaceOrderInput,
    payment_provider: &dyn PaymentProvider,
) -> Result<(), GelyanError> {
    let mut fields = BTreeMap::new();

    if input.cart_token.trim().is_empty() {
        fields.insert(
            "cart_token".to_owned(),
            vec!["cart token header is required".to_owned()],
        );
    }
    if !input.terms_accepted {
        fields.insert(
            "terms_accepted".to_owned(),
            vec!["terms and conditions must be explicitly accepted".to_owned()],
        );
    }
    if input.terms_version.trim().is_empty() {
        fields.insert(
            "terms_version".to_owned(),
            vec!["terms_version must not be empty".to_owned()],
        );
    }
    let email = input.customer_email.trim();
    if email.is_empty() || !email.contains('@') || email.starts_with('@') || email.ends_with('@') {
        fields.insert(
            "customer_email".to_owned(),
            vec!["must be a valid email address".to_owned()],
        );
    }
    if input.customer_first_name.trim().is_empty() {
        fields.insert(
            "customer_first_name".to_owned(),
            vec!["must not be empty".to_owned()],
        );
    }
    if input.customer_last_name.trim().is_empty() {
        fields.insert(
            "customer_last_name".to_owned(),
            vec!["must not be empty".to_owned()],
        );
    }

    validate_address("billing_address", &input.billing_address, &mut fields);
    if let Some(addr) = &input.shipping_address {
        validate_address("shipping_address", addr, &mut fields);
    }

    if input.payment_provider_code.trim() != payment_provider.code() {
        fields.insert(
            "payment_provider_code".to_owned(),
            vec![format!(
                "unsupported payment provider '{}'",
                input.payment_provider_code
            )],
        );
    } else if !payment_provider.is_enabled() {
        fields.insert(
            "payment_provider_code".to_owned(),
            vec!["selected payment provider is disabled".to_owned()],
        );
    }

    if let Some(siren) = input
        .buyer_siren
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && (siren.len() != 9 || !siren.bytes().all(|b| b.is_ascii_digit()))
    {
        fields.insert(
            "buyer_siren".to_owned(),
            vec!["must be exactly 9 ASCII digits".to_owned()],
        );
    }

    if let Some(vat) = input
        .buyer_vat_number
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let normalized: String = vat
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let valid_len = (4..=17).contains(&normalized.len());
        let bytes = normalized.as_bytes();
        let valid_prefix = bytes.len() >= 2
            && bytes[0].is_ascii_uppercase()
            && bytes[1].is_ascii_uppercase()
            && bytes[2..].iter().all(u8::is_ascii_alphanumeric);
        if !valid_len || !valid_prefix {
            fields.insert(
                "buyer_vat_number".to_owned(),
                vec!["must start with 2-letter ISO country code followed by 2..=15 alphanumeric characters".to_owned()],
            );
        }
    }

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "checkout payload validation failed".to_owned(),
            fields,
        });
    }

    Ok(())
}

fn validate_address(prefix: &str, addr: &Address, fields: &mut BTreeMap<String, Vec<String>>) {
    if addr.first_name.trim().is_empty() {
        fields.insert(
            format!("{prefix}.first_name"),
            vec!["must not be empty".to_owned()],
        );
    }
    if addr.last_name.trim().is_empty() {
        fields.insert(
            format!("{prefix}.last_name"),
            vec!["must not be empty".to_owned()],
        );
    }
    if addr.street_line1.trim().is_empty() {
        fields.insert(
            format!("{prefix}.street_line1"),
            vec!["must not be empty".to_owned()],
        );
    }
    if addr.city.trim().is_empty() {
        fields.insert(
            format!("{prefix}.city"),
            vec!["must not be empty".to_owned()],
        );
    }
    if addr.postcode.trim().is_empty() {
        fields.insert(
            format!("{prefix}.postcode"),
            vec!["must not be empty".to_owned()],
        );
    }
    let cc = addr.country_code.trim();
    if cc.len() != 2 || !cc.bytes().all(|b| b.is_ascii_alphabetic()) {
        fields.insert(
            format!("{prefix}.country_code"),
            vec!["must be a 2-letter ISO 3166-1 country code".to_owned()],
        );
    }
}

/// RFC 9457 extensions of a retryable `payment_initiation_failed` problem: the committed order's
/// public references plus, for a pick-up delivery, the frozen point (public fields only) so the
/// payment-retry screen shows the point actually stored on the order (P14B-019).
fn payment_retry_extensions(
    order_id: Uuid,
    order_number: &str,
    tracking_token: &str,
    pickup_point: Option<&PickupPointSnapshot>,
) -> BTreeMap<String, serde_json::Value> {
    let mut extensions = BTreeMap::new();
    extensions.insert("order_id".to_owned(), json!(order_id.to_string()));
    extensions.insert("order_number".to_owned(), json!(order_number));
    extensions.insert("tracking_token".to_owned(), json!(tracking_token));
    extensions.insert("retryable".to_owned(), json!(true));
    if let Some(snap) = pickup_point {
        extensions.insert(
            "pickup_point".to_owned(),
            json!({
                "carrier_code": snap.carrier_code,
                "point_id": snap.point_id,
                "name": snap.name,
                "street_lines": snap.street_lines,
                "postcode": snap.postcode,
                "city": snap.city,
                "country_code": snap.country_code,
            }),
        );
    }
    extensions
}

/// Pick-up point checkout options passed to [`place_order_for_storefront_with_pickup`].
#[derive(Debug, Clone, Default)]
pub struct PlaceOrderPickupOptions {
    /// Recipient details (first name, last name, FR/BE/LU mobile phone) when delivering to a pick-up point.
    pub recipient: Option<PickupRecipientInput>,
    /// Optional deterministic UTC clock override for testing the 24 h tolerance & 7 d Paris closures.
    pub clock_override: Option<OffsetDateTime>,
    /// Point id the buyer saw confirmed when submitting. When set and different from the cart's
    /// stored snapshot (a newer selection from another tab, or a stale screen), the order is
    /// refused with `409 cart_changed` and the cart is left untouched.
    pub expected_point_id: Option<String>,
    /// Country of the point the buyer saw confirmed. Point ids are only unique per country, so a
    /// mismatch is refused with `409 cart_changed` the same way, without touching the cart.
    pub expected_country_code: Option<String>,
}

/// Execute the full FK-safe 3-phase `PlaceOrder` workflow (`docs/specs/checkout-and-payment-state-machine.md §2`).
pub async fn place_order(
    pool: &PgPool,
    input: &PlaceOrderInput,
    payment_provider: &dyn PaymentProvider,
) -> Result<PlaceOrderOutput, GelyanError> {
    place_order_inner(
        pool,
        input,
        payment_provider,
        &[],
        None,
        &[],
        false,
        None,
        None,
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions::default(),
    )
    .await
}

/// Execute the full FK-safe 3-phase `PlaceOrder` workflow with registered [`CheckoutHook`]s.
pub async fn place_order_with_hooks(
    pool: &PgPool,
    input: &PlaceOrderInput,
    payment_provider: &dyn PaymentProvider,
    checkout_hooks: &[Arc<dyn CheckoutHook>],
) -> Result<PlaceOrderOutput, GelyanError> {
    place_order_inner(
        pool,
        input,
        payment_provider,
        &[],
        None,
        checkout_hooks,
        false,
        None,
        None,
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions::default(),
    )
    .await
}

/// Execute the full FK-safe 3-phase `PlaceOrder` workflow with registered [`ShippingCarrier`]s
/// (evaluated strictly outside SQL transactions) and [`CheckoutHook`]s.
pub async fn place_order_with_services(
    pool: &PgPool,
    input: &PlaceOrderInput,
    payment_provider: &dyn PaymentProvider,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    explicit_shipping: Option<(&str, &str)>,
    checkout_hooks: &[Arc<dyn CheckoutHook>],
) -> Result<PlaceOrderOutput, GelyanError> {
    place_order_inner(
        pool,
        input,
        payment_provider,
        shipping_carriers,
        explicit_shipping,
        checkout_hooks,
        true,
        None,
        None,
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions::default(),
    )
    .await
}

/// Who places a storefront order (P1.4a).
#[derive(Debug, Clone, Default)]
pub struct CheckoutAccount {
    /// The signed-in customer (session checked by the caller). `None` for a guest checkout.
    pub customer_id: Option<Uuid>,
    /// Key of the guest tracking links. When set, a guest order gets its tracking link and the
    /// `guest_tracking_link` message in the `PlaceOrder` transaction.
    pub tracking_key: Option<crate::accounts::AccountTokenKey>,
    /// Key for guest-email coupon usage counters (`P1.4e`, derived from `GELYAN_MASTER_KEY`).
    pub coupon_subject_key: Option<crate::promotions::CouponSubjectKey>,
}

/// Storefront checkout: [`place_order_with_services`] for a signed-in customer or a guest.
pub async fn place_order_for_storefront(
    pool: &PgPool,
    input: &PlaceOrderInput,
    payment_provider: &dyn PaymentProvider,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    explicit_shipping: Option<(&str, &str)>,
    checkout_hooks: &[Arc<dyn CheckoutHook>],
    account: &CheckoutAccount,
) -> Result<PlaceOrderOutput, GelyanError> {
    place_order_for_storefront_with_pickup(
        pool,
        input,
        payment_provider,
        shipping_carriers,
        explicit_shipping,
        checkout_hooks,
        account,
        &PlaceOrderPickupOptions::default(),
    )
    .await
}

/// Storefront checkout with pick-up point recipient & re-verification support (`P1.4b`).
#[allow(clippy::too_many_arguments)]
pub async fn place_order_for_storefront_with_pickup(
    pool: &PgPool,
    input: &PlaceOrderInput,
    payment_provider: &dyn PaymentProvider,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    explicit_shipping: Option<(&str, &str)>,
    checkout_hooks: &[Arc<dyn CheckoutHook>],
    account: &CheckoutAccount,
    pickup_options: &PlaceOrderPickupOptions,
) -> Result<PlaceOrderOutput, GelyanError> {
    place_order_inner(
        pool,
        input,
        payment_provider,
        shipping_carriers,
        explicit_shipping,
        checkout_hooks,
        true,
        pickup_options.clock_override,
        None,
        account,
        pickup_options,
    )
    .await
}

/// Same as [`place_order`] with injectable Phase 2 clock timestamp for deterministic verification
/// of delayed Phase 2 session expiry alignment (`docs/specs/checkout-and-payment-state-machine.md §6.2`, T9(b)).
pub async fn place_order_with_phase2_clock(
    pool: &PgPool,
    input: &PlaceOrderInput,
    payment_provider: &dyn PaymentProvider,
    phase2_clock_override: OffsetDateTime,
) -> Result<PlaceOrderOutput, GelyanError> {
    place_order_inner(
        pool,
        input,
        payment_provider,
        &[],
        None,
        &[],
        false,
        None,
        Some(phase2_clock_override),
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions::default(),
    )
    .await
}

#[cfg(test)]
async fn place_order_at(
    pool: &PgPool,
    input: &PlaceOrderInput,
    payment_provider: &dyn PaymentProvider,
    eval_now: OffsetDateTime,
) -> Result<PlaceOrderOutput, GelyanError> {
    place_order_inner(
        pool,
        input,
        payment_provider,
        &[],
        None,
        &[],
        false,
        Some(eval_now),
        None,
        &CheckoutAccount::default(),
        &PlaceOrderPickupOptions::default(),
    )
    .await
}

/// VAT / shipping destination `(country, region, postcode)` of a checkout (`m7`).
///
/// The entire destination comes from billing for a virtual cart or shipping for physical goods.
#[cfg(test)]
pub(crate) fn tax_destination(
    input: &PlaceOrderInput,
    requires_shipping: bool,
) -> (&str, Option<&str>, &str) {
    let dest =
        effective_shipping_address(input, requires_shipping).unwrap_or(&input.billing_address);
    (
        dest.country_code.as_str(),
        dest.region.as_deref(),
        dest.postcode.as_str(),
    )
}

fn effective_shipping_address(
    input: &PlaceOrderInput,
    requires_shipping: bool,
) -> Option<&Address> {
    input
        .shipping_address
        .as_ref()
        .filter(|_| requires_shipping)
}

#[allow(clippy::too_many_arguments)]
async fn place_order_inner(
    pool: &PgPool,
    input: &PlaceOrderInput,
    payment_provider: &dyn PaymentProvider,
    shipping_carriers: &[Arc<dyn ShippingCarrier>],
    explicit_shipping: Option<(&str, &str)>,
    checkout_hooks: &[Arc<dyn CheckoutHook>],
    require_shipping_method: bool,
    clock_override: Option<OffsetDateTime>,
    phase2_clock_override: Option<OffsetDateTime>,
    account: &CheckoutAccount,
    pickup_options: &PlaceOrderPickupOptions,
) -> Result<PlaceOrderOutput, GelyanError> {
    validate_place_order_input(input, payment_provider)?;

    // Resolve shipping rate, pick-up point re-verification, AND payment/carrier scope config
    // strictly OUTSIDE any SQL transaction (`AGENTS.md` §3.4, `M7`, `M8`, P1.4b §4).
    let token_hash = hash_opaque_token(input.cart_token.trim());
    let pre_cart_scope = sqlx::query!(
        r#"
        SELECT
            id,
            channel_id,
            store_id,
            shipping_carrier_code,
            shipping_method_code,
            pickup_point_snapshot,
            cart_has_physical_items(id) AS "requires_shipping!"
        FROM carts
        WHERE guest_token_hash = $1
          AND status = 'active'
          AND expires_at > now()
        "#,
        token_hash,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let requires_shipping = pre_cart_scope
        .as_ref()
        .is_some_and(|scope| scope.requires_shipping);

    let (resolved_payment_title, resolved_expiration_secs, expiry_policy) =
        if let Some(ref scope_row) = pre_cart_scope {
            if !payment_provider
                .is_enabled_for_scope(scope_row.channel_id, scope_row.store_id)
                .await?
            {
                let mut fields = BTreeMap::new();
                fields.insert(
                    "payment_provider_code".to_owned(),
                    vec!["selected payment provider is disabled for this channel".to_owned()],
                );
                return Err(GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: "checkout payload validation failed".to_owned(),
                    fields,
                });
            }
            let title = payment_provider
                .resolve_title(scope_row.channel_id, scope_row.store_id)
                .await?;
            let exp_secs = payment_provider
                .resolve_order_expiration_seconds(scope_row.channel_id, scope_row.store_id)
                .await?;
            let policy = payment_provider
                .resolve_expiry_policy(scope_row.channel_id, scope_row.store_id)
                .await?;
            (title, exp_secs, policy)
        } else {
            (
                payment_provider.title().to_owned(),
                payment_provider.order_expiration_seconds(),
                gelyan_ext::PaymentExpiryPolicy::default(),
            )
        };

    // Detect if the active shipping method is a pick-up point method and re-verify outside SQL TX.
    let target_shipping_pair: Option<(String, String)> = match explicit_shipping {
        Some((c, m)) => Some((c.trim().to_owned(), m.trim().to_owned())),
        None => pre_cart_scope.as_ref().and_then(|row| {
            match (&row.shipping_carrier_code, &row.shipping_method_code) {
                (Some(c), Some(m)) if !c.trim().is_empty() && !m.trim().is_empty() => {
                    Some((c.trim().to_owned(), m.trim().to_owned()))
                }
                _ => None,
            }
        }),
    };

    let matched_pickup_carrier: Option<&Arc<dyn ShippingCarrier>> = if requires_shipping {
        target_shipping_pair.as_ref().and_then(|(c, m)| {
            shipping_carriers
                .iter()
                .find(|carrier| carrier.code() == c && carrier.method_supports_pickup_points(m))
        })
    } else {
        None
    };

    let mut verified_pickup_snapshot: Option<PickupPointSnapshot> = None;
    // Carrier settings module and scope the verified snapshot relies on, with the version read
    // before the carrier call; checked again under lock in Phase 1 (P14C-001).
    let mut pickup_contract: Option<(String, Uuid, Uuid, Option<String>)> = None;
    let mut relay_shipping_address_owned: Option<Address> = None;

    if let (Some(carrier), Some(scope_row), Some((target_carrier, target_method))) = (
        matched_pickup_carrier,
        pre_cart_scope.as_ref(),
        target_shipping_pair.as_ref(),
    ) {
        let Some(raw_snap) = scope_row.pickup_point_snapshot.as_ref() else {
            return Err(GelyanError::Validation {
                code: "pickup_point_required".to_owned(),
                message: "a pick-up point must be selected for this delivery method".to_owned(),
                fields: BTreeMap::from([(
                    "pickup_point_id".to_owned(),
                    vec!["Veuillez choisir un point relais avant de commander.".to_owned()],
                )]),
            });
        };

        let Ok(stored_snap) = PickupPointSnapshot::from_json_value(raw_snap) else {
            return Err(reject_and_clear_pickup_if_unchanged(
                pool,
                scope_row.id,
                raw_snap,
                GelyanError::Validation {
                    code: "pickup_point_required".to_owned(),
                    message:
                        "selected pick-up point snapshot is invalid; please choose a point again"
                            .to_owned(),
                    fields: BTreeMap::new(),
                },
            )
            .await);
        };

        // The displayed choice (carrier, method, country, point) is compared with the cart's
        // current selection before any write: a stale screen or an older tab must never clear a
        // newer selection (P14B-008). The cart CHECK already pins the snapshot to the cart's own
        // carrier and method, so a mismatch here can only come from what the buyer was shown.
        let point_differs = pickup_options
            .expected_point_id
            .as_deref()
            .is_some_and(|expected| expected.trim() != stored_snap.point_id);
        let country_differs =
            pickup_options
                .expected_country_code
                .as_deref()
                .is_some_and(|expected| {
                    !expected
                        .trim()
                        .eq_ignore_ascii_case(&stored_snap.country_code)
                });
        let method_differs = stored_snap.carrier_code != *target_carrier
            || stored_snap.method_code != *target_method;
        if point_differs || country_differs || method_differs {
            return Err(GelyanError::Conflict {
                code: "cart_changed".to_owned(),
                message: "the selected pick-up point changed since it was displayed; please review it before ordering".to_owned(),
            });
        }
        let unavailable = |message: &str| GelyanError::Conflict {
            code: "pickup_point_unavailable".to_owned(),
            message: message.to_owned(),
        };

        // Validate recipient (first name, last name, FR/BE/LU mobile normalized E.164).
        let recipient_raw = pickup_options.recipient.clone().or_else(|| {
            input
                .shipping_address
                .as_ref()
                .map(|a| PickupRecipientInput {
                    first_name: a.first_name.clone(),
                    last_name: a.last_name.clone(),
                    phone: a.phone.clone().unwrap_or_default(),
                })
        });
        let Some(recipient_input) = recipient_raw else {
            return Err(GelyanError::Validation {
                code: "invalid_pickup_recipient".to_owned(),
                message: "recipient first name, last name, and mobile phone are required for pick-up point delivery".to_owned(),
                fields: BTreeMap::from([
                    ("first_name".to_owned(), vec!["Le prénom du destinataire est obligatoire.".to_owned()]),
                    ("last_name".to_owned(), vec!["Le nom du destinataire est obligatoire.".to_owned()]),
                    ("phone".to_owned(), vec!["Un numéro de téléphone mobile est obligatoire.".to_owned()]),
                ]),
            });
        };
        let validated_recipient =
            validate_pickup_recipient(&recipient_input, &stored_snap.country_code)?;

        // Compute current parcel weight read-only outside SQL TX.
        let search_ctx = read_cart_pickup_search_context(pool, &input.cart_token).await?;
        let parcel_weight = search_ctx.total_weight_grams;
        if stored_snap
            .max_weight_grams
            .is_some_and(|max_w| parcel_weight > max_w)
        {
            return Err(reject_and_clear_pickup_if_unchanged(
                pool,
                scope_row.id,
                raw_snap,
                unavailable("the selected pick-up point cannot accept the current cart weight"),
            )
            .await);
        }

        // Settings in force now, read before the carrier call (works during an outage).
        let contract_version = crate::pickup::pickup_contract_version(
            pool,
            carrier.pickup_config_module_id(),
            scope_row.channel_id,
            scope_row.store_id,
        )
        .await?;
        // Re-verify point availability with the carrier strictly OUTSIDE any SQL transaction.
        let recheck_now = clock_override.unwrap_or_else(OffsetDateTime::now_utc);
        let today_paris = today_in_paris(recheck_now);

        let final_snap = match carrier
            .get_pickup_point(
                scope_row.channel_id,
                scope_row.store_id,
                &stored_snap.method_code,
                &stored_snap.country_code,
                &stored_snap.point_id,
                parcel_weight,
            )
            .await
        {
            Ok(Some(fresh)) => {
                if fresh
                    .max_weight_grams
                    .is_some_and(|max_w| parcel_weight > max_w)
                    || is_closed_for_next_7_days(&fresh.closures, today_paris)
                    || fresh.country_code != stored_snap.country_code
                {
                    return Err(reject_and_clear_pickup_if_unchanged(
                        pool,
                        scope_row.id,
                        raw_snap,
                        unavailable(
                            "the selected pick-up point is no longer available for this parcel",
                        ),
                    )
                    .await);
                }
                stored_snap
                    .refresh_from(&fresh, recheck_now, parcel_weight)
                    .with_contract_version(contract_version.clone())
            }
            Ok(None) => {
                return Err(reject_and_clear_pickup_if_unchanged(
                    pool,
                    scope_row.id,
                    raw_snap,
                    unavailable("the selected pick-up point is no longer available"),
                )
                .await);
            }
            Err(err) => {
                // Only an identified transient outage may use the tolerance. Explicit carrier
                // refusals (`Rejected`) and configuration errors (`Misconfigured`) fail closed.
                if classify_carrier_error(&err) != Some(CarrierErrorCategory::Unavailable) {
                    return Err(reject_and_clear_pickup_if_unchanged(
                        pool,
                        scope_row.id,
                        raw_snap,
                        unavailable(
                            "the selected pick-up point could not be verified by the carrier",
                        ),
                    )
                    .await);
                }
                // Transient carrier timeout / 5xx outage: proceed with the selection snapshot if it
                // is < 24 h old AND the carrier already accepted this point for a parcel at least as
                // heavy, under the carrier settings still in force (P14C-001); mark
                // `checked_at = None` so the Admin shows the unverified badge (R2).
                if stored_snap.is_within_recheck_tolerance(recheck_now)
                    && stored_snap.covers_weight(parcel_weight)
                    && stored_snap.proven_under(contract_version.as_deref())
                {
                    // Operational witness (no point id, address, cart or recipient data, R3).
                    tracing::warn!(
                        carrier_code = %stored_snap.carrier_code,
                        method_code = %stored_snap.method_code,
                        "pickup point re-verification unavailable; outage tolerance applied"
                    );
                    stored_snap.with_unverified_checked_at()
                } else {
                    return Err(reject_and_clear_pickup_if_unchanged(
                        pool,
                        scope_row.id,
                        raw_snap,
                        unavailable(
                            "the selected pick-up point could not be re-verified for this parcel",
                        ),
                    )
                    .await);
                }
            }
        };

        pickup_contract = carrier.pickup_config_module_id().map(|module_id| {
            (
                module_id.to_owned(),
                scope_row.channel_id,
                scope_row.store_id,
                contract_version.clone(),
            )
        });
        relay_shipping_address_owned = Some(build_relay_shipping_address(
            &validated_recipient,
            &final_snap,
        ));
        verified_pickup_snapshot = Some(final_snap);
    }

    let shipping_address: Option<&Address> =
        if let Some(ref relay_addr) = relay_shipping_address_owned {
            Some(relay_addr)
        } else {
            effective_shipping_address(input, requires_shipping)
        };
    let (dest_country, dest_region, dest_postcode): (&str, Option<&str>, &str) =
        match shipping_address {
            Some(addr) => (
                addr.country_code.as_str(),
                addr.region.as_deref(),
                addr.postcode.as_str(),
            ),
            None => (
                input.billing_address.country_code.as_str(),
                input.billing_address.region.as_deref(),
                input.billing_address.postcode.as_str(),
            ),
        };

    // Weight the shipping quote was computed for: Phase 1 refuses to apply this quote if the
    // locked cart weight differs (stale weight band, P14B-005).
    let mut quote_basis_weight: Option<i64> = None;
    let shipping_resolution = if requires_shipping {
        let base_res = resolve_selected_shipping_with_basis_outside_tx(
            pool,
            &input.cart_token,
            Some(dest_country),
            Some(dest_postcode),
            explicit_shipping,
            shipping_carriers,
        )
        .await
        .map(|(res, basis)| {
            quote_basis_weight = basis;
            res
        });
        match (base_res, verified_pickup_snapshot.clone()) {
            (Ok(ShippingResolution::Selected(quote)), Some(snap)) => {
                ShippingResolution::SelectedWithPickup(quote, Box::new(snap))
            }
            (Ok(ShippingResolution::Cleared), Some(_)) | (Err(_), Some(_)) => {
                let rejection = GelyanError::Conflict {
                    code: "pickup_point_unavailable".to_owned(),
                    message:
                        "the selected pick-up shipping method is no longer eligible for this cart"
                            .to_owned(),
                };
                return Err(
                    match pre_cart_scope
                        .as_ref()
                        .and_then(|row| row.pickup_point_snapshot.as_ref().map(|v| (row.id, v)))
                    {
                        Some((cart_id, raw)) => {
                            reject_and_clear_pickup_if_unchanged(pool, cart_id, raw, rejection)
                                .await
                        }
                        None => rejection,
                    },
                );
            }
            (Ok(other), None) => other,
            (Err(err), None) => return Err(err),
            (Ok(ShippingResolution::SelectedWithPickup(q, s)), Some(_)) => {
                ShippingResolution::SelectedWithPickup(q, s)
            }
            (Ok(ShippingResolution::Unchanged), Some(_)) => ShippingResolution::Unchanged,
        }
    } else {
        ShippingResolution::Cleared
    };

    // ========================================================================
    // Phase 1 — Short SQL Transaction (No External Calls)
    // ========================================================================
    let mut tx = pool.begin().await.map_err(db_err)?;

    // 1. Price history guard (P1.4i, decision 16), then lock Cart FOR UPDATE
    let guarded_products = crate::offers::guard_cart_tx(&mut tx, &token_hash).await?;
    let cart_id = lock_active_cart_by_token(&mut tx, &token_hash).await?;
    let locked_products: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT product_id FROM cart_items WHERE cart_id = $1 ORDER BY product_id",
    )
    .bind(cart_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    if locked_products != guarded_products {
        return Err(GelyanError::Conflict {
            code: "cart_changed".to_owned(),
            message: "cart lines changed concurrently; review the cart and retry".to_owned(),
        });
    }

    // P1.4a: an account's cart is only ever checked out by that account's session.
    let cart_owner: Option<Uuid> =
        sqlx::query_scalar("SELECT customer_id FROM carts WHERE id = $1")
            .bind(cart_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
    if cart_owner.is_some() && cart_owner != account.customer_id {
        return Err(GelyanError::NotFound {
            resource: "cart".to_owned(),
        });
    }

    let locked_requires_shipping = sqlx::query_scalar!(
        r#"SELECT cart_has_physical_items($1) AS "requires_shipping!""#,
        cart_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if locked_requires_shipping != requires_shipping {
        return Err(GelyanError::Conflict {
            code: "cart_changed".to_owned(),
            message: "cart shipping requirements changed; refresh the cart and retry".to_owned(),
        });
    }

    // Re-verify locked cart's shipping method & pick-up snapshot match what we checked outside Phase 1 (TOCTOU guard).
    {
        let (locked_carrier, locked_method, locked_snap_raw): (
            Option<String>,
            Option<String>,
            Option<serde_json::Value>,
        ) = sqlx::query_as(
            "SELECT shipping_carrier_code, shipping_method_code, pickup_point_snapshot FROM carts WHERE id = $1",
        )
        .bind(cart_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;

        match &verified_pickup_snapshot {
            Some(verified_snap) => {
                // The locked selection must be EXACTLY the one rechecked outside the transaction
                // (same point, same `selected_at`): any re-selection in between wins (P14B-004/008).
                let read_snap_raw = pre_cart_scope
                    .as_ref()
                    .and_then(|row| row.pickup_point_snapshot.as_ref());
                let locked_snap_matches =
                    locked_snap_raw.is_some() && locked_snap_raw.as_ref() == read_snap_raw;
                let locked_method_matches = locked_carrier.as_deref()
                    == Some(verified_snap.carrier_code.as_str())
                    && locked_method.as_deref() == Some(verified_snap.method_code.as_str());
                if !locked_snap_matches || !locked_method_matches {
                    tx.rollback().await.map_err(db_err)?;
                    return Err(GelyanError::Conflict {
                        code: "cart_changed".to_owned(),
                        message:
                            "selected pick-up point changed concurrently; review cart and retry"
                                .to_owned(),
                    });
                }
            }
            None => {
                let locked_is_pickup = locked_snap_raw.is_some()
                    || locked_carrier
                        .as_deref()
                        .zip(locked_method.as_deref())
                        .is_some_and(|(c, m)| {
                            shipping_carriers.iter().any(|carrier| {
                                carrier.code() == c && carrier.method_supports_pickup_points(m)
                            })
                        });
                if locked_is_pickup {
                    tx.rollback().await.map_err(db_err)?;
                    return Err(GelyanError::Conflict {
                        code: "cart_changed".to_owned(),
                        message: "cart shipping method switched to a pick-up point concurrently; review cart and retry"
                            .to_owned(),
                    });
                }
            }
        }
    }

    // The carrier settings the point was verified under must still be in force at commit: a save
    // during the carrier call (seen here) or after this point (it waits for this order) never lets
    // an older proof or the outage tolerance through (P14C-001).
    if let Some((module_id, channel_id, store_id, checked_version)) = &pickup_contract {
        let current =
            crate::pickup::lock_pickup_contract_version(&mut tx, module_id, *channel_id, *store_id)
                .await?;
        if current != *checked_version {
            tx.rollback().await.map_err(db_err)?;
            let rejection = GelyanError::Conflict {
                code: "pickup_point_unavailable".to_owned(),
                message: "the carrier settings changed while the pick-up point was being verified"
                    .to_owned(),
            };
            return Err(
                match pre_cart_scope
                    .as_ref()
                    .and_then(|row| row.pickup_point_snapshot.as_ref())
                {
                    Some(raw) => {
                        reject_and_clear_pickup_if_unchanged(pool, cart_id, raw, rejection).await
                    }
                    None => rejection,
                },
            );
        }
    }

    // Validate billing country against active countries; recalculation validates the destination.
    validate_active_country_tx(
        &mut tx,
        &input.billing_address.country_code,
        "billing_address.country_code",
    )
    .await?;

    // 2. Full EN 16931 Recalculation & Anti-Price-Drift Check (409 PRICE_CHANGED)
    let (cart_view, ctx) = recalculate_cart_tx_for_customer_with_clock(
        &mut tx,
        cart_id,
        Some(dest_country),
        dest_region,
        Some(dest_postcode),
        false,
        true,
        &shipping_resolution,
        &[],
        account.customer_id,
        clock_override,
    )
    .await?;

    // Belt-and-suspenders TOCTOU invariant: a resolved pick-up method MUST always carry a verified snapshot.
    if let (Some(c), Some(m)) = (
        ctx.shipping_carrier_code.as_deref(),
        ctx.shipping_method_code.as_deref(),
    ) {
        let resolved_is_pickup = shipping_carriers
            .iter()
            .any(|carrier| carrier.code() == c && carrier.method_supports_pickup_points(m));
        if resolved_is_pickup
            && !verified_pickup_snapshot
                .as_ref()
                .is_some_and(|s| s.carrier_code == c && s.method_code == m)
        {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Conflict {
                code: "cart_changed".to_owned(),
                message:
                    "selected pick-up shipping method changed concurrently; review cart and retry"
                        .to_owned(),
            });
        }
    }

    if ctx.items_meta.is_empty() {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Validation {
            code: "empty_cart".to_owned(),
            message: "cannot place an order with an empty cart".to_owned(),
            fields: BTreeMap::new(),
        });
    }

    // The quote applied by the recalculation must have been computed for the locked weight.
    if let Some(basis) = quote_basis_weight
        && basis != ctx.total_weight_grams
    {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Conflict {
            code: "cart_changed".to_owned(),
            message: "cart weight changed while the shipping rate was computed; review the cart and retry"
                .to_owned(),
        });
    }

    if let Some(ref verified_snap) = verified_pickup_snapshot
        && (verified_snap
            .max_weight_grams
            .is_some_and(|max_w| ctx.total_weight_grams > max_w)
            || verified_snap
                .checked_weight_grams
                .is_some_and(|w| ctx.total_weight_grams > w))
    {
        tx.rollback().await.map_err(db_err)?;
        let rejection = GelyanError::Conflict {
            code: "pickup_point_unavailable".to_owned(),
            message: "the selected pick-up point cannot accept the current cart weight".to_owned(),
        };
        return Err(
            match pre_cart_scope
                .as_ref()
                .and_then(|row| row.pickup_point_snapshot.as_ref())
            {
                Some(raw) => {
                    reject_and_clear_pickup_if_unchanged(pool, cart_id, raw, rejection).await
                }
                None => rejection,
            },
        );
    }

    // Mandatory shipping address & method for physical goods (`C3`, Spec §7.2).
    if cart_view.requires_shipping && shipping_address.is_none() {
        tx.rollback().await.map_err(db_err)?;
        let mut fields = BTreeMap::new();
        fields.insert(
            "shipping_address".to_owned(),
            vec!["shipping address is required for physical goods".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "checkout payload validation failed".to_owned(),
            fields,
        });
    }
    if require_shipping_method && cart_view.requires_shipping && ctx.shipping_carrier_code.is_none()
    {
        tx.rollback().await.map_err(db_err)?;
        let mut fields = BTreeMap::new();
        fields.insert(
            "shipping_method_code".to_owned(),
            vec!["a valid shipping method must be selected before placing the order".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "shipping_method_required".to_owned(),
            message: "a valid shipping method is required for physical goods".to_owned(),
            fields,
        });
    }

    // Surface coupon exhaustion explicitly (`409 coupon_usage_exhausted`) even when the limit was
    // reached just before `recalculate_cart_tx` stripped the coupon, rolling back with zero stock reserved.
    if ctx.coupon_exhausted {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Conflict {
            code: "coupon_usage_exhausted".to_owned(),
            message: "coupon usage limit has been reached".to_owned(),
        });
    }

    let expected_rounded =
        round_currency(input.expected_grand_total.amount, ctx.currency_minor_units);
    let recalculated_rounded =
        round_currency(ctx.calculation.grand_total, ctx.currency_minor_units);

    if input.expected_grand_total.currency != ctx.currency_code
        || expected_rounded != recalculated_rounded
    {
        // ROLLBACK immediately (0 stock locked, 0 sequence values consumed).
        tx.rollback().await.map_err(db_err)?;

        let expected_str = Money::new(expected_rounded, input.expected_grand_total.currency)
            .display_with_minor_units(ctx.currency_minor_units);
        let recalculated_str = Money::new(recalculated_rounded, ctx.currency_code)
            .display_with_minor_units(ctx.currency_minor_units);

        let mut extensions = BTreeMap::new();
        extensions.insert("expected_grand_total".to_owned(), json!(expected_str));
        extensions.insert(
            "recalculated_grand_total".to_owned(),
            json!(recalculated_str),
        );
        extensions.insert("currency".to_owned(), json!(ctx.currency_code.as_str()));

        return Err(GelyanError::ConflictDetail {
            code: "price_changed".to_owned(),
            message: format!(
                "cart grand total changed from {expected_str} to {recalculated_str}; review updated cart before confirming"
            ),
            extensions,
        });
    }

    // 2a. Announced reductions (P1.4i, decisions 19 and 25): never order on an unproven reference
    // price, nor on other reductions than the confirmed ones when the total happens to match.
    if let Some(message) = announcement_drift(input, &cart_view, &ctx) {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Conflict {
            code: "cart_changed".to_owned(),
            message: message.to_owned(),
        });
    }

    // 2a'. A 100 % discount can bring the total to zero, but no payment module can collect 0 € and
    // the order would hold stock and a coupon use until expiry (review CR-07). Refuse it before
    // any lock; the cart and its coupon stay untouched so the shopper can adjust them.
    if recalculated_rounded <= Decimal::ZERO {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Conflict {
            code: "order_total_zero".to_owned(),
            message: "an order with a zero grand total cannot be placed".to_owned(),
        });
    }

    // 2b. Execute registered `CheckoutHook`s before locking stock or allocating sequences.
    let mut order_extension_data = ctx.extension_data.clone();
    if !checkout_hooks.is_empty() {
        let mut hook_ctx = CheckoutHookContext {
            cart_id,
            channel_id: ctx.channel_id,
            store_id: ctx.store_id,
            customer_email: input.customer_email.trim().to_owned(),
            payment_provider_code: input.payment_provider_code.trim().to_owned(),
            grand_total: Money::rounded(
                ctx.calculation.grand_total,
                ctx.currency_code,
                ctx.currency_minor_units,
            ),
            extension_data: order_extension_data,
        };
        for hook in checkout_hooks {
            let before = hook_ctx.extension_data.clone();
            let outcome = crate::hooks::run_hook(hook.id(), hook.before_place_order(&mut hook_ctx))
                .await
                .and_then(|()| {
                    crate::hooks::ensure_namespaced(hook.id(), &before, &hook_ctx.extension_data)
                });
            if let Err(err) = outcome {
                tx.rollback().await.map_err(db_err)?;
                return Err(err);
            }
        }
        order_extension_data = hook_ctx.extension_data;
    }

    // Compute transaction-stable `eval_now` before locking coupon/counter/stock rows so
    // rule window checks, sequence numbers, and `orders.created_at` share one clock.
    let eval_now: OffsetDateTime = match clock_override {
        Some(ts) => ts,
        None => sqlx::query_scalar!(r#"SELECT now() AS "now!""#)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?,
    };

    // 3a. P1.4e Fixed Global Lock Order: lock coupon row(s) & per-subject usage counter(s)
    // STRICTLY BEFORE locking `inventory_items` (`docs/specs/cart-price-rules-and-coupons.md §6`).
    // Exhaustion returns `409 coupon_usage_exhausted` and rolls back with zero stock reserved.
    let reserved_usages = match crate::promotions::lock_and_increment_usage_counters_tx(
        &mut tx,
        &ctx.usage_targets,
        account.customer_id,
        input.customer_email.trim(),
        account.coupon_subject_key.as_ref(),
        ctx.evaluated_at,
    )
    .await
    {
        Ok(records) => records,
        Err(err) => {
            tx.rollback().await.map_err(db_err)?;
            return Err(err);
        }
    };

    // 3b. Deterministic Ascending Stock Reservation (product_id ASC, source_code ASC)
    // Using BTreeMap guarantees strict ascending lock ordering (0 deadlocks, 0 overselling).
    let mut stock_reqs: BTreeMap<(Uuid, String), (Decimal, String)> = BTreeMap::new();
    for item in &ctx.items_meta {
        let key = (item.product_id, DEFAULT_INVENTORY_SOURCE.to_owned());
        stock_reqs
            .entry(key)
            .and_modify(|(qty, _)| *qty += item.qty)
            .or_insert_with(|| (item.qty, item.sku.clone()));
    }

    for ((product_id, source_code), (qty, sku)) in &stock_reqs {
        let reserved = sqlx::query_scalar!(
            r#"
            UPDATE inventory_items
            SET reserved_qty = reserved_qty + $1, updated_at = now()
            WHERE product_id = $2
              AND source_code = $3
              AND (NOT manage_stock OR allow_backorder OR quantity - reserved_qty >= $1)
            RETURNING (
                new.manage_stock AND NOT new.allow_backorder
                AND (old.quantity > old.reserved_qty) <> (new.quantity > new.reserved_qty)
            ) AS "availability_changed!"
            "#,
            *qty,
            *product_id,
            source_code.as_str(),
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;

        let Some(availability_changed) = reserved else {
            // ROLLBACK immediately (0 sequence numbers consumed, 0 coupon uses incremented).
            tx.rollback().await.map_err(db_err)?;
            let mut extensions = BTreeMap::new();
            extensions.insert("product_id".to_owned(), json!(product_id.to_string()));
            extensions.insert("sku".to_owned(), json!(sku));
            return Err(GelyanError::ConflictDetail {
                code: "out_of_stock".to_owned(),
                message: format!("insufficient stock for product {sku}"),
                extensions,
            });
        };
        crate::pricing::enqueue_stock_search_update_tx(&mut tx, *product_id, availability_changed)
            .await?;
    }

    // 4. Jan-1-Safe Atomic Annual Sequence UPSERT in legal_entities.timezone (jiff)

    // Review Lot C `S4`: order numbers restart every CALENDAR year in the legal entity's timezone
    // (`sequences.calendar_year`), independently of its fiscal year-end (`legal_entities`).
    let calendar_year =
        calendar_year_in_timezone(eval_now, &ctx.legal_entity_timezone).map_err(|err| {
            GelyanError::Internal {
                message: format!("failed to compute calendar year in legal entity timezone: {err}"),
            }
        })?;

    let seq = sqlx::query!(
        r#"
        INSERT INTO sequences (legal_entity_id, entity_type, calendar_year, prefix, current_value)
        VALUES ($1, 'order', $2, 'ORD-', 1)
        ON CONFLICT (legal_entity_id, entity_type, calendar_year)
        DO UPDATE SET current_value = sequences.current_value + 1
        RETURNING prefix, suffix, pad_length, current_value
        "#,
        ctx.legal_entity_id,
        calendar_year,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let order_number = format_sequence_number(
        &seq.prefix,
        calendar_year,
        seq.current_value,
        seq.pad_length,
        &seq.suffix,
    );

    // 5. FK-Safe Writes in strict order:
    //    (a) INSERT INTO orders FIRST
    let (tracking_token, tracking_token_hash) = generate_opaque_token();
    let expires_at = eval_now + Duration::seconds(resolved_expiration_secs);

    let billing_snapshot =
        serde_json::to_value(&input.billing_address).map_err(|err| GelyanError::Internal {
            message: format!("failed to serialize billing_address: {err}"),
        })?;
    let shipping_snapshot = shipping_address
        .map(serde_json::to_value)
        .transpose()
        .map_err(|err| GelyanError::Internal {
            message: format!("failed to serialize shipping_address: {err}"),
        })?;
    let tax_breakdown_json =
        serde_json::to_value(&ctx.calculation.tax_breakdown).map_err(|err| {
            GelyanError::Internal {
                message: format!("failed to serialize tax_breakdown_snapshot: {err}"),
            }
        })?;

    let grand_total_money = Money::rounded(
        ctx.calculation.grand_total,
        ctx.currency_code,
        ctx.currency_minor_units,
    );
    let grand_total_canonical =
        grand_total_money.display_with_minor_units(ctx.currency_minor_units);
    let grand_total_display = grand_total_money
        .display_for_locale_with_minor_units(&ctx.store_locale, ctx.currency_minor_units);

    let buyer_company = normalize_opt_str(&input.buyer_company_name);
    let buyer_siren = normalize_opt_str(&input.buyer_siren);
    let buyer_vat = normalize_opt_str(&input.buyer_vat_number).map(|s| {
        s.chars()
            .filter(|c| !c.is_ascii_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect::<String>()
    });

    let items_contract_snapshot: Vec<serde_json::Value> = ctx
        .items_meta
        .iter()
        .zip(ctx.calculation.lines.iter())
        .map(|(meta, line)| {
            json!({
                "sku": meta.sku,
                "product_name": meta.product_name,
                "qty": meta.qty.normalize().to_string(),
                "unit_price_incl_tax": Money::new(line.unit_price_incl_tax, ctx.currency_code)
                    .display_with_minor_units(ctx.currency_minor_units),
                "row_total_incl_tax": Money::new(line.row_total_incl_tax, ctx.currency_code)
                    .display_with_minor_units(ctx.currency_minor_units),
                "tax_rate": format_rate(line.tax_rate, 4),
                "is_withdrawal_excluded": meta.is_withdrawal_excluded,
                "withdrawal_exclusion_reason": meta.withdrawal_exclusion_reason,
            })
        })
        .collect();

    // P1.3a: the terms, the contract information (L221-13) and the model withdrawal form
    // (R221-1) are frozen by reference (id, version, SHA-256 of an immutable stored text) in
    // the sale-time snapshot: a later change of the shop's texts never alters this contract.
    let contract_documents = crate::mail::freeze_contract_documents_tx(
        &mut tx,
        input.terms_version.trim(),
        locked_requires_shipping,
    )
    .await?;
    let order_pickup_snapshot_json = verified_pickup_snapshot
        .as_ref()
        .map(PickupPointSnapshot::to_json_value)
        .transpose()?;
    // Order item ids are chosen here so the frozen rule snapshot can key each rule's line shares
    // by order item (Factur-X emits one BG-27 allowance per rule share, review CR-05).
    let order_item_ids: Vec<Uuid> = ctx.items_meta.iter().map(|_| Uuid::now_v7()).collect();
    let order_item_by_cart_item: BTreeMap<Uuid, Uuid> = ctx
        .items_meta
        .iter()
        .zip(&order_item_ids)
        .map(|(meta, order_item_id)| (meta.cart_item_id, *order_item_id))
        .collect();
    let mut frozen_rules = ctx.applied_rules.clone();
    for rule in &mut frozen_rules {
        for share in &mut rule.line_shares {
            share.item_id = *order_item_by_cart_item.get(&share.item_id).ok_or_else(|| {
                GelyanError::Internal {
                    message: "applied rule line share does not match a cart line".to_owned(),
                }
            })?;
        }
    }
    // A valid code that did not apply (`not_applicable`) stays on the cart but is not frozen on the
    // order: no discount and no usage row, so it must not appear in reports or exports (CR-09).
    let frozen_coupon_code = ctx
        .coupon_code
        .clone()
        .filter(|_| frozen_rules.iter().any(|rule| rule.coupon_code.is_some()));
    let applied_rules_json =
        serde_json::to_value(&frozen_rules).map_err(|err| GelyanError::Internal {
            message: format!("failed to serialize applied_rules_snapshot: {err}"),
        })?;
    let contract_snapshot = json!({
        "terms_version": input.terms_version.trim(),
        "contract_documents": contract_documents,
        "seller": {
            "legal_name": ctx.legal_entity_name,
            "siren": ctx.legal_entity_siren,
            "siret": ctx.legal_entity_siret,
            "vat_number": ctx.legal_entity_vat_number,
            "is_vat_exempt": ctx.is_vat_exempt,
            "vat_exemption_mention": ctx.vat_exemption_mention,
        },
        "buyer": {
            "email": input.customer_email.trim(),
            "first_name": input.customer_first_name.trim(),
            "last_name": input.customer_last_name.trim(),
            "company_name": buyer_company,
            "siren": buyer_siren,
            "vat_number": buyer_vat,
        },
        "billing_address": billing_snapshot,
        "shipping_address": shipping_snapshot,
        "pickup_point": order_pickup_snapshot_json,
        "coupon_code": frozen_coupon_code,
        "applied_rules": applied_rules_json,
        "items": items_contract_snapshot,
        "tax_breakdown": tax_breakdown_json,
        "currency_code": ctx.currency_code.as_str(),
        "grand_total": grand_total_canonical,
    });

    let shipping_vat_group = ctx.shipping_vat_group.as_ref().map(sqlx::types::Json);
    // Trigger `trg_orders_stamp_retention` authoritatively stamps `created_at = now()` and
    // floors `retention_until = compute_statutory_retention_until(legal_entity_id, created_at)`.
    let insert_order_res = sqlx::query_scalar!(
        r#"
        INSERT INTO orders (
            order_number,
            legal_entity_id,
            channel_id,
            store_id,
            cart_id,
            is_guest_order,
            tracking_token_hash,
            customer_email,
            customer_first_name,
            customer_last_name,
            buyer_company_name,
            buyer_siren,
            buyer_vat_number,
            order_status,
            payment_status,
            fulfillment_status,
            expires_at,
            terms_accepted_at,
            terms_version,
            retention_until,
            contract_snapshot,
            currency_code,
            base_currency_code,
            billing_address_snapshot,
            shipping_address_snapshot,
            pickup_point_snapshot,
            shipping_carrier_code,
            shipping_method_code,
            shipping_description,
            coupon_code,
            applied_rules_snapshot,
            tax_breakdown_snapshot,
            subtotal_excl_tax,
            subtotal_incl_tax,
            discount_amount,
            shipping_excl_tax,
            shipping_incl_tax,
            tax_amount,
            grand_total,
            extension_data,
            vat_destination_country, shipping_vat_group, sale_tax_context
        )
        VALUES (
            $1, $2, $3, $4, $5,
            TRUE, $6, $7, $8, $9,
            $10, $11, $12,
            'pending', 'pending', 'unfulfilled',
            $13, now(), $14, now(), $15,
            $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26,
            $27, $28, $29, $30, $31, $32, $33, $34, $35, $36, $37
        )
        RETURNING id
        "#,
        order_number.as_str(),
        ctx.legal_entity_id,
        ctx.channel_id,
        ctx.store_id,
        cart_id,
        tracking_token_hash,
        input.customer_email.trim(),
        input.customer_first_name.trim(),
        input.customer_last_name.trim(),
        buyer_company.as_deref(),
        buyer_siren.as_deref(),
        buyer_vat.as_deref(),
        expires_at,
        input.terms_version.trim(),
        contract_snapshot,
        ctx.currency_code.as_str(),
        ctx.base_currency_code.as_str(),
        billing_snapshot,
        shipping_snapshot,
        order_pickup_snapshot_json,
        ctx.shipping_carrier_code.as_deref(),
        ctx.shipping_method_code.as_deref(),
        ctx.shipping_description.as_deref(),
        frozen_coupon_code.as_deref(),
        applied_rules_json,
        tax_breakdown_json,
        ctx.calculation.subtotal_excl_tax,
        ctx.calculation.subtotal_incl_tax,
        ctx.calculation.discount_amount,
        ctx.calculation.shipping_excl_tax,
        ctx.calculation.shipping_incl_tax,
        ctx.calculation.tax_amount,
        ctx.calculation.grand_total,
        order_extension_data,
        ctx.vat_destination_country.as_deref(),
        shipping_vat_group as _,
        ctx.sale_tax_context,
    )
    .fetch_one(&mut *tx)
    .await;

    let order_id = match insert_order_res {
        Ok(id) => id,
        Err(sqlx::Error::Database(ref db_err_info))
            if db_err_info.code().as_deref() == Some("23505")
                && db_err_info.constraint() == Some("idx_orders_cart_non_canceled") =>
        {
            return Err(GelyanError::Conflict {
                code: "cart_already_converted".to_owned(),
                message: "an active order already exists for this cart".to_owned(),
            });
        }
        Err(err) => return Err(db_err(err)),
    };

    // (a2) INSERT INTO sales_rule_usages (`reserved`, FK `order_id` is now valid).
    crate::promotions::record_reserved_usages_tx(&mut tx, order_id, &reserved_usages).await?;

    // (b) INSERT INTO order_items
    for ((meta, line), order_item_id) in ctx
        .items_meta
        .iter()
        .zip(ctx.calculation.lines.iter())
        .zip(&order_item_ids)
    {
        let mut attributes_snapshot = if let Some(variant) = &meta.variant_snapshot {
            let mut snapshot = json!({
                "parent_product_id": meta.parent_product_id,
                "parent_sku": variant.parent_sku,
                "parent_name": meta.parent_name,
                "selected_options": meta.selected_options,
                "effective_gpsr": variant.effective_gpsr,
                "effective_withdrawal_exclusion": {
                    "is_excluded": meta.is_withdrawal_excluded,
                    "reason": meta.withdrawal_exclusion_reason,
                }
            });
            if meta
                .custom_options
                .as_object()
                .is_none_or(|options| !options.is_empty())
            {
                snapshot["custom_options"] = meta.custom_options.clone();
            }
            snapshot
        } else {
            meta.custom_options.clone()
        };
        // The photo the shopper saw in the cart (`photos.rs`), whatever happens to the variant.
        if let (Some(key), Some(snapshot)) = (&meta.image_key, attributes_snapshot.as_object_mut())
        {
            snapshot.insert("image_key".to_owned(), json!(key));
        }

        sqlx::query!(
            r#"
            INSERT INTO order_items (
                id,
                order_id,
                product_id,
                product_type,
                sku,
                product_name,
                attributes_snapshot,
                qty_ordered,
                unit_price_excl_tax,
                unit_price_incl_tax,
                tax_rate,
                row_tax_amount,
                row_discount_amount,
                row_total_excl_tax,
                row_total_incl_tax, vat_group
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
            "#,
            *order_item_id,
            order_id,
            meta.product_id,
            meta.product_type.as_str(),
            meta.sku.as_str(),
            meta.product_name.as_str(),
            attributes_snapshot,
            meta.qty,
            line.unit_price_excl_tax,
            line.unit_price_incl_tax,
            line.tax_rate,
            line.row_tax_amount,
            line.row_discount_amount,
            line.row_total_excl_tax,
            line.row_total_incl_tax,
            sqlx::types::Json(&line.vat_group) as _,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // (c) INSERT INTO inventory_reservations (FK order_id is now guaranteed valid!)
    for ((product_id, source_code), (qty, _)) in &stock_reqs {
        sqlx::query!(
            r#"
            INSERT INTO inventory_reservations (product_id, source_code, order_id, qty_delta, reason)
            VALUES ($1, $2, $3, $4, 'order_placed')
            "#,
            *product_id,
            source_code.as_str(),
            order_id,
            *qty,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // (d) INSERT INTO order_payments (attempt_number = 1)
    let order_payment_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO order_payments (
            order_id, attempt_number, provider_code, method_title, currency_code, status
        )
        VALUES ($1, 1, $2, $3, $4, 'pending')
        RETURNING id
        "#,
        order_id,
        payment_provider.code(),
        resolved_payment_title.as_str(),
        ctx.currency_code.as_str(),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    // (e) INSERT INTO order_status_history
    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status, comment, actor_origin
        )
        VALUES ($1, 'pending', 'pending', 'unfulfilled', 'Order placed', 'storefront')
        "#,
        order_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // (f) UPDATE carts SET status = 'converted' — GDPR Tier 1 (review M6): `orders` is the single
    // legal source of truth, so the cart keeps NO personal data once converted
    // (`chk_carts_converted_no_pii`). `guest_token_hash` stays until `purge_housekeeping` deletes
    // the cart, so a replayed checkout still gets `409 cart_already_converted`.
    sqlx::query!(
        r#"
        UPDATE carts
        SET status = 'converted',
            customer_email = NULL,
            billing_address = NULL,
            shipping_address = NULL,
            pickup_point_snapshot = NULL,
            extension_data = '{}'::jsonb,
            updated_at = now()
        WHERE id = $1
        "#,
        cart_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // The lines are frozen in `order_items.attributes_snapshot`; `cart_items.custom_options` may
    // carry a personalisation (engraved name...), so the cart copy goes now.
    sqlx::query!("DELETE FROM cart_items WHERE cart_id = $1", cart_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    // (g) INSERT INTO async_jobs (transactional outbox)
    let outbox_payload = json!({
        "order_id": order_id,
        "order_number": order_number,
        "provider_code": payment_provider.code(),
        "grand_total": grand_total_canonical,
        "currency_code": ctx.currency_code.as_str(),
    });
    sqlx::query!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload)
        VALUES ('default', 'order.placed', $1)
        "#,
        outbox_payload,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // (g2) P1.3a: durable order-confirmation email intent, written in the SAME transaction
    // (a rollback sends nothing; the unique key makes a replayed event a no-op). No backfill
    // for pre-existing orders: only newly placed orders enqueue this intent.
    crate::mail::enqueue_order_confirmation_tx(
        &mut tx,
        order_id,
        &crate::mail::outbox::MailEventScope {
            legal_entity_id: ctx.legal_entity_id,
            channel_id: ctx.channel_id,
            store_id: ctx.store_id,
            recipient_email: input.customer_email.trim().to_owned(),
            origin: ctx.store_base_url.clone(),
        },
    )
    .await?;

    // (g3) P1.4a: a signed-in customer's order belongs to the account; a guest order gets its
    // tracking link (hash only) and the link message, in the same transaction.
    if let Some(customer_id) = account.customer_id {
        sqlx::query("UPDATE orders SET customer_id = $2, is_guest_order = FALSE WHERE id = $1")
            .bind(order_id)
            .bind(customer_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    } else if let Some(key) = &account.tracking_key {
        crate::accounts::tracking::issue_tracking_link_tx(
            &mut tx,
            key,
            &crate::accounts::StoreScope {
                store_id: ctx.store_id,
                channel_id: ctx.channel_id,
                legal_entity_id: ctx.legal_entity_id,
                origin: ctx.store_base_url.clone(),
            },
            order_id,
            input.customer_email.trim(),
        )
        .await
        .map_err(crate::accounts::AccountError::into_gelyan)?;
    }

    // A scheduled price change reached meanwhile may have moved a reference price: the total the
    // shopper confirmed must be quoted again (P1.4i, decision 17).
    if let Some(valid_until) = ctx.references_valid_until {
        let passed: bool = sqlx::query_scalar("SELECT cart_offer_clock() >= $1")
            .bind(valid_until)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
        if passed {
            tx.rollback().await.map_err(db_err)?;
            return Err(GelyanError::Conflict {
                code: "cart_changed".to_owned(),
                message: "a price changed while the order was placed; refresh the cart".to_owned(),
            });
        }
    }
    tx.commit().await.map_err(db_err)?;

    // ========================================================================
    // Phase 2 — External / Provider Initiation (STRICTLY Outside Any SQL TX)
    // ========================================================================
    let phase2_now = phase2_clock_override.unwrap_or_else(OffsetDateTime::now_utc);
    let (session_expires_at, aligned_order_expires_at) = match align_session_expiry_outside_tx(
        pool,
        order_id,
        expiry_policy,
        phase2_now,
    )
    .await
    {
        Ok(pair) => pair,
        Err(err) => {
            tracing::error!(
                order_id = %order_id,
                order_number = %order_number,
                provider_code = payment_provider.code(),
                error = %err,
                "Phase 2 session expiry alignment failed after Phase 1 commit"
            );
            let extensions = payment_retry_extensions(
                order_id,
                &order_number,
                &tracking_token,
                verified_pickup_snapshot.as_ref(),
            );
            return Err(GelyanError::PaymentInitiationRetryable {
                    code: "payment_initiation_failed".to_owned(),
                    message: "order was created but payment session window could not be aligned; retain order_number and tracking_token to retry".to_owned(),
                    extensions,
                });
        }
    };

    let init_ctx = PaymentInitiationContext {
        order_id,
        order_number: order_number.clone(),
        channel_id: ctx.channel_id,
        store_id: ctx.store_id,
        store_locale: ctx.store_locale.clone(),
        customer_email: input.customer_email.trim().to_owned(),
        attempt_number: 1,
        grand_total: grand_total_money,
        currency_minor_units: ctx.currency_minor_units,
        session_expires_at_unix: session_expires_at.map(OffsetDateTime::unix_timestamp),
        success_url: Some(default_success_url(&ctx.store_base_url, &order_number)),
        cancel_url: Some(default_cancel_url(&ctx.store_base_url, order_id)),
    };
    let init_result = match payment_provider.initiate_payment(&init_ctx).await {
        Ok(res) => res,
        Err(err) => {
            if matches!(err, GelyanError::Validation { .. }) {
                let _ = mark_payment_attempt_failed(pool, order_payment_id).await;
            }
            tracing::error!(
                order_id = %order_id,
                order_number = %order_number,
                provider_code = payment_provider.code(),
                error = %err,
                "Phase 2 payment initiation failed after Phase 1 commit"
            );
            let extensions = payment_retry_extensions(
                order_id,
                &order_number,
                &tracking_token,
                verified_pickup_snapshot.as_ref(),
            );
            return Err(GelyanError::PaymentInitiationRetryable {
                code: "payment_initiation_failed".to_owned(),
                message: "order was created but payment initiation could not be completed; retain order_number and tracking_token and contact support if payment instructions are missing".to_owned(),
                extensions,
            });
        }
    };

    // Persist provider transaction ID and/or metadata in a tiny conditional TX 3 (`M1`).
    // Guarded by `AND status = 'pending' RETURNING id` so a concurrent cancel/expiration during
    // Phase 2 is NEVER overwritten with an active session URL.
    let has_provider_tx = init_result.provider_transaction_id.is_some();
    let has_metadata = !init_result.metadata.is_null() && init_result.metadata != json!({});
    if has_provider_tx || has_metadata {
        match sqlx::query_scalar!(
            r#"
            UPDATE order_payments
            SET provider_transaction_id = COALESCE($2, provider_transaction_id),
                metadata = metadata || $3,
                updated_at = now()
            WHERE id = $1
              AND status = 'pending'
            RETURNING id
            "#,
            order_payment_id,
            init_result.provider_transaction_id.as_deref(),
            init_result.metadata,
        )
        .fetch_optional(pool)
        .await
        {
            Ok(Some(_)) => {}
            Ok(None) => {
                // Attempt was canceled/expired concurrently during Phase 2: expire the newly
                // created provider session immediately so the shopper cannot pay a canceled order.
                if let Some(session_id) = init_result.provider_transaction_id.as_deref()
                    && let Err(exp_err) = payment_provider
                        .expire_session(ctx.channel_id, ctx.store_id, session_id)
                        .await
                {
                    tracing::warn!(
                        order_id = %order_id,
                        session_id = %session_id,
                        error = %exp_err,
                        "immediate cleanup of orphan Phase 2 session failed; enqueuing async expire job"
                    );
                    let payload = json!({
                        "order_id": order_id,
                        "channel_id": ctx.channel_id,
                        "store_id": ctx.store_id,
                        "provider_transaction_id": session_id,
                    });
                    let _ = sqlx::query!(
                        r#"
                        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
                        VALUES ('default', $1, $2, 5)
                        "#,
                        JOB_TYPE_STRIPE_EXPIRE_SESSION,
                        payload,
                    )
                    .execute(pool)
                    .await;
                }
                return Err(GelyanError::Conflict {
                    code: "order_not_retryable".to_owned(),
                    message: format!(
                        "order {} was canceled or expired while initializing payment",
                        order_number
                    ),
                });
            }
            Err(err) => {
                tracing::error!(
                    order_id = %order_id,
                    order_number = %order_number,
                    error = %err,
                    "Phase 2 post-commit payment metadata persistence failed"
                );
                // For offline Bank Transfer, wire instructions depend solely on the committed order
                // and merchant config — still return them so the shopper is never blocked.
                if init_result.bank_transfer_instructions.is_none() {
                    let extensions = payment_retry_extensions(
                        order_id,
                        &order_number,
                        &tracking_token,
                        verified_pickup_snapshot.as_ref(),
                    );
                    return Err(GelyanError::PaymentInitiationRetryable {
                        code: "payment_initiation_failed".to_owned(),
                        message: "order was created but payment metadata persistence failed; retain order_number and tracking_token and contact support if needed".to_owned(),
                        extensions,
                    });
                }
            }
        }
    }

    Ok(PlaceOrderOutput {
        order_id,
        order_number,
        order_status: OrderStatus::Pending,
        payment_status: PaymentStatus::Pending,
        fulfillment_status: FulfillmentStatus::Unfulfilled,
        grand_total: grand_total_money,
        grand_total_display,
        tracking_token,
        expires_at: aligned_order_expires_at.or(Some(expires_at)),
        redirect_url: init_result.redirect_url,
        bank_transfer_instructions: init_result.bank_transfer_instructions,
        shipping_description: ctx.shipping_description,
        pickup_point_snapshot: verified_pickup_snapshot,
        coupon_code: frozen_coupon_code,
        applied_rules: frozen_rules,
    })
}

/// Clear the cart's pick-up snapshot ONLY if it is still exactly the one this PlaceOrder read
/// (`expected`) and the cart is still active, then return `rejection`.
///
/// When another request already stored a different selection, nothing is erased and the caller
/// gets `409 cart_changed` instead, so a late recheck never destroys a newer choice (P14B-004).
async fn reject_and_clear_pickup_if_unchanged(
    pool: &PgPool,
    cart_id: Uuid,
    expected: &serde_json::Value,
    rejection: GelyanError,
) -> GelyanError {
    let cleared = sqlx::query_scalar::<_, Uuid>(
        "UPDATE carts SET pickup_point_snapshot = NULL, updated_at = now()
         WHERE id = $1 AND status = 'active' AND pickup_point_snapshot = $2
         RETURNING id",
    )
    .bind(cart_id)
    .bind(expected)
    .fetch_optional(pool)
    .await;
    match cleared {
        Ok(Some(_)) => rejection,
        Ok(None) => GelyanError::Conflict {
            code: "cart_changed".to_owned(),
            message: "the pick-up point selection changed concurrently; review the cart and retry"
                .to_owned(),
        },
        Err(err) => db_err(err),
    }
}

/// Phase 3 — Manual Admin confirmation of a received Bank Transfer (`§5.2`).
///
/// Strictly rejects already-`canceled` orders with `409 urn:gelyan:error:order_already_canceled`
/// and mismatched amounts with `422 urn:gelyan:error:amount_mismatch`.
pub async fn confirm_bank_transfer(
    pool: &PgPool,
    order_id: Uuid,
    input: &ConfirmBankTransferInput,
) -> Result<AdminOrderDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_order_tx(&mut tx, crate::offers::OrderSource::Order(order_id)).await?;

    let order = sqlx::query!(
        r#"
        SELECT
            o.id,
            o.order_number,
            o.legal_entity_id,
            o.channel_id,
            o.order_status,
            o.payment_status,
            o.fulfillment_status,
            o.currency_code,
            o.grand_total,
            cur.minor_units
        FROM orders o
        JOIN currencies cur ON cur.code = o.currency_code
        WHERE o.id = $1
        FOR UPDATE OF o
        "#,
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    if order.order_status == "canceled" {
        return Err(GelyanError::Conflict {
            code: "order_already_canceled".to_owned(),
            message: format!(
                "order {} is already canceled and cannot be confirmed; use auditable refund recovery or place a new order",
                order.order_number
            ),
        });
    }

    if !matches!(order.order_status.as_str(), "pending" | "on_hold")
        || order.payment_status != "pending"
    {
        return Err(GelyanError::Conflict {
            code: "invalid_order_state".to_owned(),
            message: format!(
                "order {} (order_status={}, payment_status={}) cannot confirm a pending bank transfer",
                order.order_number, order.order_status, order.payment_status
            ),
        });
    }

    let order_currency = parse_currency(&order.currency_code)?;
    let minor_units = order.minor_units as u32;
    let expected_grand = round_currency(order.grand_total, minor_units);

    // Spec §5.2: strict exact equality against order grand_total (never pre-round received_amount).
    if input.received_amount.currency != order_currency
        || input.received_amount.amount != expected_grand
    {
        let mut fields = BTreeMap::new();
        fields.insert(
            "received_amount".to_owned(),
            vec![format!(
                "must match order grand_total ({} {}) exactly",
                Money::new(expected_grand, order_currency).display_with_minor_units(minor_units),
                order_currency
            )],
        );
        return Err(GelyanError::Validation {
            code: "amount_mismatch".to_owned(),
            message: "received bank transfer amount or currency does not match order grand_total"
                .to_owned(),
            fields,
        });
    }

    let payment_id: Uuid = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM order_payments
        WHERE order_id = $1
          AND provider_code = 'bank_transfer'
          AND status = 'pending'
          AND attempt_number = (SELECT MAX(last.attempt_number) FROM order_payments last WHERE last.order_id = $1)
        FOR UPDATE
        "#,
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::Conflict {
        code: "no_pending_bank_transfer".to_owned(),
        message: "no pending bank_transfer payment attempt found on this order".to_owned(),
    })?;

    let confirmed_at: OffsetDateTime = sqlx::query_scalar!(r#"SELECT now() AS "now!""#)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
    // Lot D `m5`: the value date of a wire cannot be in the future (it drives the dashboard's
    // collected revenue window and the OSS settlement date).
    if let Some(received_at) = input.received_at
        && received_at > confirmed_at
    {
        tx.rollback().await.map_err(db_err)?;
        let mut fields = BTreeMap::new();
        fields.insert(
            "received_at".to_owned(),
            vec!["must not be in the future".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "received_at_in_future".to_owned(),
            message: "the bank transfer value date cannot be in the future".to_owned(),
            fields,
        });
    }
    let settled_at = input.received_at.unwrap_or(confirmed_at);
    let confirmed_at_str = confirmed_at
        .format(&Rfc3339)
        .map_err(|err| GelyanError::Internal {
            message: format!("failed to format confirmed_at as RFC 3339: {err}"),
        })?;
    let received_at_str = settled_at
        .format(&Rfc3339)
        .map_err(|err| GelyanError::Internal {
            message: format!("failed to format received_at as RFC 3339: {err}"),
        })?;
    let bank_ref = normalize_opt_str(&input.bank_reference);
    let capture_meta = json!({
        "confirmed_at": confirmed_at_str,
        "received_at": received_at_str,
        "bank_reference": bank_ref,
    });

    sqlx::query!(
        r#"
        UPDATE order_payments
        SET status = 'captured',
            amount_captured = $2,
            provider_transaction_id = COALESCE($3, provider_transaction_id),
            metadata = metadata || $4,
            updated_at = now()
        WHERE id = $1
        "#,
        payment_id,
        expected_grand,
        bank_ref.as_deref(),
        capture_meta,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let next_order_status = if order.order_status == "on_hold" {
        "on_hold"
    } else {
        "confirmed"
    };

    sqlx::query!(
        r#"
        UPDATE orders
        SET order_status = $2,
            payment_status = 'paid',
            total_paid = $3,
            payment_settled_at = $4,
            expires_at = NULL,
            updated_at = now()
        WHERE id = $1
        "#,
        order_id,
        next_order_status,
        expected_grand,
        settled_at,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    // P1.4e: transition any reserved cart-rule/coupon usages for this order to `consumed`.
    crate::promotions::consume_order_usages_tx(&mut tx, order_id).await?;

    let history_comment = input
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| match &bank_ref {
            Some(r) => format!("Bank transfer confirmed (ref: {r})"),
            None => "Bank transfer confirmed by Admin".to_owned(),
        });

    let auto_delivered = crate::shipments::auto_deliver_virtual_order_tx(&mut tx, order_id).await?;
    let effective_fulfillment = if auto_delivered {
        "delivered"
    } else {
        order.fulfillment_status.as_str()
    };

    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, created_by_admin_id
        )
        VALUES ($1, $2, 'paid', $3, $4, $5)
        "#,
        order_id,
        next_order_status,
        effective_fulfillment,
        history_comment.as_str(),
        input.admin_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let outbox_payload = json!({
        "order_id": order_id,
        "order_number": order.order_number,
        "order_payment_id": payment_id,
        "provider_code": "bank_transfer",
        "amount": Money::new(expected_grand, order_currency).display_with_minor_units(minor_units),
        "currency_code": order_currency.as_str(),
    });
    sqlx::query!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload)
        VALUES ('default', 'order.paid', $1)
        "#,
        outbox_payload,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let _ = crate::invoicing::maybe_auto_invoice_on_payment_tx(
        &mut tx,
        order_id,
        order.channel_id,
        input.admin_id,
        None,
    )
    .await?;

    tx.commit().await.map_err(db_err)?;

    emit_payment_settlement_event(&PaymentSettlementEvent {
        legal_entity_id: order.legal_entity_id,
        order_id,
        order_payment_id: payment_id,
        payment_refund_id: None,
        event_kind: "bank_transfer_captured",
        amount: Money::new(expected_grand, order_currency),
        settled_at,
    });

    get_admin_order_detail(pool, order_id).await
}

/// Phase 3 — Conditional manual order cancellation with anti-double-release protection (`§4`).
///
/// Releases `inventory_items.reserved_qty` in **strict ascending `(product_id, source_code)` order**
/// ONLY if the conditional `UPDATE orders ... RETURNING id` wins the row.
pub async fn cancel_order(
    pool: &PgPool,
    order_id: Uuid,
    reason: Option<&str>,
    admin_id: Option<Uuid>,
) -> Result<AdminOrderDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_order_tx(&mut tx, crate::offers::OrderSource::Order(order_id)).await?;

    cancel_order_tx(&mut tx, order_id, reason, admin_id).await?;
    tx.commit().await.map_err(db_err)?;
    get_admin_order_detail(pool, order_id).await
}

pub(crate) async fn cancel_order_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    reason: Option<&str>,
    admin_id: Option<Uuid>,
) -> Result<(), GelyanError> {
    let won = sqlx::query!(
        r#"
        UPDATE orders
        SET order_status = 'canceled', updated_at = now()
        WHERE id = $1
          AND order_status IN ('pending', 'on_hold')
          AND payment_status IN ('unpaid', 'pending', 'failed')
          AND fulfillment_status = 'unfulfilled'
        RETURNING id, order_number, channel_id, store_id, payment_status, fulfillment_status
        "#,
        order_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let Some(row) = won else {
        let exists: bool = sqlx::query_scalar!(
            "SELECT EXISTS(SELECT 1 FROM orders WHERE id = $1) AS \"exists!\"",
            order_id
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;
        if !exists {
            return Err(GelyanError::NotFound {
                resource: format!("order {order_id}"),
            });
        }
        return Err(GelyanError::Conflict {
            code: "order_not_cancelable".to_owned(),
            message: "order is not in a cancelable unpaid pending state".to_owned(),
        });
    };

    let comment = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Order canceled by Admin");

    finalize_canceled_order_tx(
        tx,
        row.id,
        &row.order_number,
        row.channel_id,
        row.store_id,
        &row.payment_status,
        &row.fulfillment_status,
        "order_canceled",
        "order.canceled",
        comment,
        admin_id,
    )
    .await
}

/// Place a `pending` or `confirmed` order `on_hold` with an auditable Admin trail (`§1.2`).
pub async fn hold_order(
    pool: &PgPool,
    order_id: Uuid,
    reason: Option<&str>,
    admin_id: Option<Uuid>,
) -> Result<AdminOrderDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let order = sqlx::query!(
        r#"
        SELECT id, order_number, order_status, payment_status, fulfillment_status
        FROM orders
        WHERE id = $1
        FOR UPDATE
        "#,
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    let axes = OrderAxes {
        order_status: parse_order_status(&order.order_status)?,
        payment_status: parse_payment_status(&order.payment_status)?,
        fulfillment_status: parse_fulfillment_status(&order.fulfillment_status)?,
    };
    if !axes.can_hold() {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Conflict {
            code: "invalid_order_transition".to_owned(),
            message: format!(
                "order {} in status '{}' cannot be placed on_hold",
                order.order_number, order.order_status
            ),
        });
    }

    sqlx::query!(
        "UPDATE orders SET order_status = 'on_hold', updated_at = now() WHERE id = $1",
        order_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let comment = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Order placed on hold by Admin");

    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, created_by_admin_id
        )
        VALUES ($1, 'on_hold', $2, $3, $4, $5)
        "#,
        order_id,
        order.payment_status.as_str(),
        order.fulfillment_status.as_str(),
        comment,
        admin_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let outbox = json!({
        "order_id": order_id,
        "order_number": order.order_number,
        "order_status": "on_hold",
    });
    sqlx::query!(
        "INSERT INTO async_jobs (queue, job_type, payload) VALUES ('default', 'order.held', $1)",
        outbox,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;
    get_admin_order_detail(pool, order_id).await
}

/// Deterministically lift `on_hold` back to `confirmed` (if paid/authorized) or `pending` (`§1.3` Invariant 5).
pub async fn unhold_order(
    pool: &PgPool,
    order_id: Uuid,
    reason: Option<&str>,
    admin_id: Option<Uuid>,
) -> Result<AdminOrderDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let order = sqlx::query!(
        r#"
        SELECT id, order_number, order_status, payment_status, fulfillment_status
        FROM orders
        WHERE id = $1
        FOR UPDATE
        "#,
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    let axes = OrderAxes {
        order_status: parse_order_status(&order.order_status)?,
        payment_status: parse_payment_status(&order.payment_status)?,
        fulfillment_status: parse_fulfillment_status(&order.fulfillment_status)?,
    };
    let Some(target) = axes.unhold_target_status() else {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Conflict {
            code: "invalid_order_transition".to_owned(),
            message: format!(
                "order {} is in status '{}' and cannot be unheld",
                order.order_number, order.order_status
            ),
        });
    };

    sqlx::query!(
        "UPDATE orders SET order_status = $2, updated_at = now() WHERE id = $1",
        order_id,
        target.as_str(),
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let default_comment = format!("Order released from hold to {}", target.as_str());
    let comment = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_comment);

    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, created_by_admin_id
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        order_id,
        target.as_str(),
        order.payment_status.as_str(),
        order.fulfillment_status.as_str(),
        comment,
        admin_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let outbox = json!({
        "order_id": order_id,
        "order_number": order.order_number,
        "order_status": target.as_str(),
    });
    sqlx::query!(
        "INSERT INTO async_jobs (queue, job_type, payload) VALUES ('default', 'order.unheld', $1)",
        outbox,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;
    get_admin_order_detail(pool, order_id).await
}

/// Apply validated orthogonal 3-axis transitions (`order_status` and/or `fulfillment_status`)
/// with strict invariant enforcement (`§1.3`) and auditable `order_status_history`.
pub async fn transition_order_axes(
    pool: &PgPool,
    order_id: Uuid,
    input: &TransitionOrderAxesInput,
) -> Result<AdminOrderDetail, GelyanError> {
    if input.order_status.is_none() && input.fulfillment_status.is_none() {
        let mut fields = BTreeMap::new();
        fields.insert(
            "order_status".to_owned(),
            vec!["at least one of order_status or fulfillment_status must be supplied".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "empty order transition payload".to_owned(),
            fields,
        });
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    let order = sqlx::query!(
        r#"
        SELECT id, order_number, order_status, payment_status, fulfillment_status
        FROM orders
        WHERE id = $1
        FOR UPDATE
        "#,
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    let current = OrderAxes {
        order_status: parse_order_status(&order.order_status)?,
        payment_status: parse_payment_status(&order.payment_status)?,
        fulfillment_status: parse_fulfillment_status(&order.fulfillment_status)?,
    };

    // Fulfillment only moves through real shipments (P1.2: `shipments`, `order_items.qty_shipped`,
    // and the ascending-`product_id` stock release of path 4 in
    // `checkout-and-payment-state-machine.md §3.1`). Until then a manual status change would claim
    // goods left while `reserved_qty` / `quantity` stay untouched, so it is refused (review M2).
    if let Some(target_fs) = input.fulfillment_status
        && target_fs != current.fulfillment_status
    {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Conflict {
            code: "fulfillment_requires_shipments".to_owned(),
            message: format!(
                "order {}: fulfillment_status can only change through shipments, which arrive in P1.2",
                order.order_number
            ),
        });
    }

    let untracked_shipments = if input.order_status == Some(OrderStatus::Completed)
        && current.fulfillment_status == FulfillmentStatus::Shipped
    {
        sqlx::query_scalar("SELECT order_has_only_untracked_shipments($1)")
            .bind(order_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?
    } else {
        false
    };
    let next = current
        .apply_admin_transition_with_untracked_shipments(
            input.order_status,
            input.fulfillment_status,
            untracked_shipments,
        )
        .map_err(|reason| GelyanError::Conflict {
            code: "invalid_order_transition".to_owned(),
            message: format!("order {}: {reason}", order.order_number),
        })?;

    if next == current {
        tx.rollback().await.map_err(db_err)?;
        return get_admin_order_detail(pool, order_id).await;
    }

    sqlx::query!(
        r#"
        UPDATE orders
        SET order_status = $2,
            fulfillment_status = $3,
            updated_at = now()
        WHERE id = $1
        "#,
        order_id,
        next.order_status.as_str(),
        next.fulfillment_status.as_str(),
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let default_comment = format!(
        "Order axes updated: {} / {} / {}",
        next.order_status.as_str(),
        next.payment_status.as_str(),
        next.fulfillment_status.as_str()
    );
    let comment = input
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_comment);

    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, created_by_admin_id
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        order_id,
        next.order_status.as_str(),
        next.payment_status.as_str(),
        next.fulfillment_status.as_str(),
        comment,
        input.admin_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let outbox = json!({
        "order_id": order_id,
        "order_number": order.order_number,
        "order_status": next.order_status.as_str(),
        "payment_status": next.payment_status.as_str(),
        "fulfillment_status": next.fulfillment_status.as_str(),
    });
    sqlx::query!(
        "INSERT INTO async_jobs (queue, job_type, payload) VALUES ('default', 'order.status_changed', $1)",
        outbox,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;
    get_admin_order_detail(pool, order_id).await
}

/// Append an internal Admin audit comment to `order_status_history` without mutating order axes.
pub async fn add_order_comment(
    pool: &PgPool,
    order_id: Uuid,
    comment: &str,
    admin_id: Option<Uuid>,
) -> Result<AdminOrderDetail, GelyanError> {
    let trimmed = comment.trim();
    if trimmed.is_empty() || trimmed.len() > 4_000 {
        let mut fields = BTreeMap::new();
        fields.insert(
            "comment".to_owned(),
            vec!["must be between 1 and 4000 characters".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "order audit comment validation failed".to_owned(),
            fields,
        });
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    let order = sqlx::query!(
        r#"
        SELECT order_status, payment_status, fulfillment_status
        FROM orders
        WHERE id = $1
        FOR UPDATE
        "#,
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, created_by_admin_id
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        order_id,
        order.order_status.as_str(),
        order.payment_status.as_str(),
        order.fulfillment_status.as_str(),
        trimmed,
        admin_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;
    get_admin_order_detail(pool, order_id).await
}

/// Record a late bank wire received AFTER an order was already `canceled` (`§5.2.5`).
///
/// Never uncancels the order and never touches inventory; creates an audit `order_payments`
/// capture record plus a `payment_refunds` row (`credit_memo_id = NULL`, `status = 'pending'`)
/// and appends an `order_status_history` audit trail entry.
pub async fn record_late_bank_transfer_refund(
    pool: &PgPool,
    order_id: Uuid,
    input: &RecordLateWireRefundInput,
) -> Result<AdminOrderDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let order = sqlx::query!(
        r#"
        SELECT
            o.id,
            o.order_number,
            o.order_status,
            o.payment_status,
            o.fulfillment_status,
            o.currency_code,
            cur.minor_units
        FROM orders o
        JOIN currencies cur ON cur.code = o.currency_code
        WHERE o.id = $1
        FOR UPDATE OF o
        "#,
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    if order.order_status != "canceled" {
        tx.rollback().await.map_err(db_err)?;
        return Err(GelyanError::Conflict {
            code: "order_not_canceled".to_owned(),
            message: format!(
                "late wire refund recovery only applies to canceled orders (order {} is '{}')",
                order.order_number, order.order_status
            ),
        });
    }

    let order_currency = parse_currency(&order.currency_code)?;
    let minor_units = order.minor_units as u32;
    // Lot D `m4`: never round operator input silently (12.345 must not become 12.35).
    let amount = input.received_amount.amount;
    if input.received_amount.currency != order_currency
        || amount <= Decimal::ZERO
        || !fits_minor_units(amount, minor_units)
    {
        tx.rollback().await.map_err(db_err)?;
        let mut fields = BTreeMap::new();
        fields.insert(
            "received_amount".to_owned(),
            vec![format!(
                "must be a positive amount in {order_currency} with at most {minor_units} decimal places"
            )],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid late bank transfer refund amount".to_owned(),
            fields,
        });
    }

    let bank_ref = normalize_opt_str(&input.bank_reference);
    let Some(bank_ref_value) = bank_ref.clone() else {
        tx.rollback().await.map_err(db_err)?;
        let mut fields = BTreeMap::new();
        fields.insert(
            "bank_reference".to_owned(),
            vec!["bank reference is required to record a late wire idempotently".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "bank_reference is required".to_owned(),
            fields,
        });
    };
    let next_attempt: i32 = sqlx::query_scalar!(
        r#"SELECT COALESCE(MAX(attempt_number), 0) + 1 AS "next!" FROM order_payments WHERE order_id = $1"#,
        order_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let pay_meta = json!({
        "late_wire_after_cancel": true,
        "bank_reference": bank_ref,
    });
    let order_payment_id: Uuid = match sqlx::query_scalar!(
        r#"
        INSERT INTO order_payments (
            order_id, attempt_number, provider_code, method_title,
            provider_transaction_id, currency_code, amount_captured, status, metadata
        )
        VALUES ($1, $2, 'bank_transfer', 'Virement bancaire (tardif après annulation)', $3, $4, $5, 'captured', $6)
        RETURNING id
        "#,
        order_id,
        next_attempt,
        bank_ref_value.as_str(),
        order.currency_code.trim(),
        amount,
        pay_meta,
    )
    .fetch_one(&mut *tx)
    .await
    {
        Ok(id) => id,
        Err(err) => return Err(map_late_wire_unique_err(err)),
    };

    let refund_meta = json!({
        "reason": "late_wire_after_expiry",
        "order_id": order_id,
        "order_number": order.order_number,
        "bank_reference": bank_ref,
        "recorded_by_admin_id": input.admin_id,
    });
    let refund_id: Uuid = match sqlx::query_scalar!(
        r#"
        INSERT INTO payment_refunds (
            order_payment_id, credit_memo_id, provider_code, currency_code,
            amount, status, metadata
        )
        VALUES ($1, NULL, 'bank_transfer', $2, $3, 'pending', $4)
        RETURNING id
        "#,
        order_payment_id,
        order.currency_code.trim(),
        amount,
        refund_meta,
    )
    .fetch_one(&mut *tx)
    .await
    {
        Ok(id) => id,
        Err(err) => return Err(map_late_wire_unique_err(err)),
    };

    let amount_str = Money::new(amount, order_currency).display_with_minor_units(minor_units);
    let comment = input
        .comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "Late bank transfer recorded on canceled order ({amount_str} {order_currency}); refund {refund_id} queued (order remains canceled, stock untouched)"
            )
        });

    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, created_by_admin_id
        )
        VALUES ($1, 'canceled', $2, $3, $4, $5)
        "#,
        order_id,
        order.payment_status.as_str(),
        order.fulfillment_status.as_str(),
        comment,
        input.admin_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;
    get_admin_order_detail(pool, order_id).await
}

/// Mark a `payment_refunds` row as `'succeeded'` from Admin (e.g. after manual return wire)
/// and record an auditable history entry on the owning order.
pub async fn complete_admin_payment_refund(
    pool: &PgPool,
    payment_refund_id: Uuid,
    provider_refund_id: Option<&str>,
    comment: Option<&str>,
    admin_id: Option<Uuid>,
) -> Result<AdminOrderDetail, GelyanError> {
    let trimmed_ref = provider_refund_id.map(str::trim).filter(|s| !s.is_empty());

    if let Some((_, order_id)) = crate::invoicing::confirm_credit_refund(
        pool,
        payment_refund_id,
        &crate::invoicing::ConfirmPaymentRefundInput {
            bank_reference: trimmed_ref.map(str::to_owned),
            comment: comment.map(str::to_owned),
            actor_admin_id: admin_id,
            actor_name: None,
        },
        trimmed_ref,
        true,
    )
    .await?
    {
        return get_admin_order_detail(pool, order_id).await;
    }

    // `M12`: single atomic TX with a conditional transition (`pending`/`failed` -> `succeeded`)
    // so concurrent double-clicks emit exactly ONE settlement event and ONE audit entry.
    // Lot D `m3`: a PSP refund still `pending` belongs to the worker (see
    // `refund_can_be_settled_manually`, mirrored by the `provider_code`/`status` predicate below).
    let mut tx = pool.begin().await.map_err(db_err)?;
    sqlx::query(
        "SELECT id FROM orders WHERE id = (
            SELECT op.order_id FROM payment_refunds pr JOIN order_payments op ON op.id = pr.order_payment_id
            WHERE pr.id = $1 AND pr.credit_memo_id IS NULL
         ) FOR UPDATE",
    )
    .bind(payment_refund_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    let transitioned = sqlx::query!(
        r#"
        UPDATE payment_refunds pr
        SET provider_refund_id = COALESCE($2, pr.provider_refund_id),
            status = 'succeeded',
            metadata = pr.metadata || jsonb_build_object('settled_manually_by_admin_id', $3::uuid),
            updated_at = now()
        FROM order_payments op
        JOIN orders o ON o.id = op.order_id,
        currencies cur
        WHERE pr.id = $1
          AND (pr.status = 'failed' OR (pr.status = 'pending' AND pr.provider_code = 'bank_transfer'))
          AND pr.credit_memo_id IS NULL
          AND pr.order_payment_id = op.id
          AND cur.code = pr.currency_code
        RETURNING
            o.id AS order_id,
            o.legal_entity_id,
            o.order_status,
            o.payment_status,
            o.fulfillment_status,
            pr.order_payment_id,
            pr.amount,
            pr.currency_code,
            cur.minor_units
        "#,
        payment_refund_id,
        trimmed_ref,
        admin_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_late_wire_unique_err)?;

    let Some(row) = transitioned else {
        tx.rollback().await.map_err(db_err)?;
        let existing = sqlx::query!(
            r#"
            SELECT pr.status, pr.provider_code, op.order_id
            FROM payment_refunds pr
            JOIN order_payments op ON op.id = pr.order_payment_id
            WHERE pr.id = $1
            "#,
            payment_refund_id,
        )
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("payment_refund {payment_refund_id}"),
        })?;
        if existing.status == "pending" {
            return Err(GelyanError::Conflict {
                code: "refund_in_progress_at_provider".to_owned(),
                message: format!(
                    "payment refund {payment_refund_id} is being executed by {} and cannot be settled by hand; wait for its outcome",
                    existing.provider_code
                ),
            });
        }
        // Idempotent replay: an already-succeeded refund simply returns the current detail.
        return get_admin_order_detail(pool, existing.order_id).await;
    };

    let history_comment = comment
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| match trimmed_ref {
            Some(r) => format!("Payment refund {payment_refund_id} marked succeeded (ref: {r})"),
            None => format!("Payment refund {payment_refund_id} marked succeeded by Admin"),
        });

    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, created_by_admin_id
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        row.order_id,
        row.order_status.as_str(),
        row.payment_status.as_str(),
        row.fulfillment_status.as_str(),
        history_comment,
        admin_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;

    let currency = parse_currency(&row.currency_code)?;
    emit_payment_settlement_event(&PaymentSettlementEvent {
        legal_entity_id: row.legal_entity_id,
        order_id: row.order_id,
        order_payment_id: row.order_payment_id,
        payment_refund_id: Some(payment_refund_id),
        event_kind: "refund_succeeded",
        amount: Money::rounded(row.amount, currency, row.minor_units as u32),
        settled_at: OffsetDateTime::now_utc(),
    });

    get_admin_order_detail(pool, row.order_id).await
}

/// Map unique violations on late-wire / provider refund identifiers to an idempotent `409` (`C4`).
fn map_late_wire_unique_err(err: sqlx::Error) -> GelyanError {
    if let sqlx::Error::Database(ref db) = err
        && db.code().as_deref() == Some("23505")
    {
        return GelyanError::Conflict {
            code: "late_wire_already_recorded".to_owned(),
            message: "this bank reference / provider refund reference is already recorded"
                .to_owned(),
        };
    }
    db_err(err)
}

/// Phase 3 — Reusable unpaid-order expiration helper (called by Sprint 2 `SKIP LOCKED` worker & Sprint 1 concurrency tests `T6`).
///
/// Executes the conditional `UPDATE orders ... WHERE ... expires_at <= now() RETURNING id` gate
/// and releases `inventory_items.reserved_qty` in **strict ascending `(product_id, source_code)` order**
/// ONLY if it wins the single row transition.
pub async fn expire_unpaid_order(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<ExpireOrderOutcome, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_order_tx(&mut tx, crate::offers::OrderSource::Order(order_id)).await?;
    crate::privacy::begin_archive_work(&mut tx, order_id, "order", "open_payment", None).await?;

    let won = sqlx::query!(
        r#"
        UPDATE orders
        SET order_status = 'canceled', updated_at = now()
        WHERE id = $1
          AND order_status = 'pending'
          AND payment_status IN ('unpaid', 'pending', 'failed')
          AND expires_at IS NOT NULL
          AND expires_at <= now()
        RETURNING id, order_number, channel_id, store_id, payment_status, fulfillment_status
        "#,
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let Some(row) = won else {
        // Loser MUST perform zero stock or item updates (§4.2).
        tx.commit().await.map_err(db_err)?;
        return Ok(ExpireOrderOutcome::AlreadyHandled);
    };

    finalize_canceled_order_tx(
        &mut tx,
        row.id,
        &row.order_number,
        row.channel_id,
        row.store_id,
        &row.payment_status,
        &row.fulfillment_status,
        "order_expired",
        "order.expired",
        "Order automatically expired after unpaid window",
        None,
    )
    .await?;

    tx.commit().await.map_err(db_err)?;
    Ok(ExpireOrderOutcome::Expired)
}

#[allow(clippy::too_many_arguments)]
async fn finalize_canceled_order_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    order_number: &str,
    channel_id: Uuid,
    store_id: Uuid,
    payment_status: &str,
    fulfillment_status: &str,
    reservation_reason: &str,
    job_type: &str,
    comment: &str,
    admin_id: Option<Uuid>,
) -> Result<(), GelyanError> {
    // 1. Mark all uninvoiced/unshipped order_items canceled.
    sqlx::query!(
        r#"
        UPDATE order_items
        SET qty_canceled = qty_ordered - qty_invoiced - qty_shipped
        WHERE order_id = $1
        "#,
        order_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    // 1b. P1.4e: release reserved coupon/rule usages and decrement counters in strict global lock
    // order (1. coupons ASC, 2. counters ASC) STRICTLY BEFORE step 2 stock release (`§6`, P3).
    crate::promotions::release_order_usages_tx(tx, order_id).await?;

    // Match canceled units to the order journal before releasing stock in (product, source) order.
    let mut reserved = crate::order_stock::order_stock_reservations(tx, order_id).await?;
    let canceled = sqlx::query_as::<_, (Uuid, Decimal)>(
        "SELECT product_id, SUM(qty_canceled) FROM order_items
         WHERE order_id = $1 AND product_id IS NOT NULL AND qty_canceled > 0
           AND product_type NOT IN ('virtual', 'downloadable')
         GROUP BY product_id",
    )
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    let mut releases = BTreeMap::new();
    for (product_id, qty) in canceled {
        crate::order_stock::allocate_stock_release(&mut reserved, &mut releases, product_id, qty)?;
    }
    if reserved.values().any(|qty| !qty.is_zero()) {
        return Err(GelyanError::Internal {
            message: format!("unmatched stock reservations for canceled order {order_id}"),
        });
    }
    for ((product_id, source_code), qty) in releases {
        crate::order_stock::update_order_stock(tx, product_id, &source_code, -qty, Decimal::ZERO)
            .await?;
        crate::order_stock::log_stock_movement(
            tx,
            order_id,
            product_id,
            &source_code,
            -qty,
            reservation_reason,
            None,
        )
        .await?;
    }

    // 3. Void any pending (or open failed Stripe) payment attempts and enqueue async session expiration (`§4.2`).
    let voided_payments = sqlx::query!(
        r#"
        UPDATE order_payments
        SET status = 'voided',
            metadata = metadata || '{"session_expired": true}'::jsonb,
            updated_at = now()
        WHERE order_id = $1
          AND (
              status = 'pending'
              OR (
                  provider_code = 'stripe'
                  AND status = 'failed'
                  AND provider_transaction_id IS NOT NULL
                  AND NOT COALESCE((metadata->>'session_expired')::boolean, false)
              )
          )
        RETURNING provider_code, provider_transaction_id
        "#,
        order_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    for vp in voided_payments {
        if vp.provider_code == "stripe"
            && let Some(session_id) = vp.provider_transaction_id
        {
            let expire_payload = json!({
                "order_id": order_id,
                "order_number": order_number,
                "channel_id": channel_id,
                "store_id": store_id,
                "provider_transaction_id": session_id,
            });
            sqlx::query!(
                r#"
                INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
                VALUES ('default', $1, $2, 5)
                "#,
                JOB_TYPE_STRIPE_EXPIRE_SESSION,
                expire_payload,
            )
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
        }
    }

    // 4. Append audit trail row.
    sqlx::query!(
        r#"
        INSERT INTO order_status_history (
            order_id, order_status, payment_status, fulfillment_status,
            comment, created_by_admin_id
        )
        VALUES ($1, 'canceled', $2, $3, $4, $5)
        "#,
        order_id,
        payment_status,
        fulfillment_status,
        comment,
        admin_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    // 5. Enqueue transactional outbox event.
    let payload = json!({
        "order_id": order_id,
        "order_number": order_number,
        "reason": reservation_reason,
    });
    sqlx::query!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload)
        VALUES ('default', $1, $2)
        "#,
        job_type,
        payload,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    Ok(())
}

/// Single authoritative SQL expression computing `next_action` for an `orders o` row
/// (`docs/design/gelyan-admin/README.md §5.2`, precedence order preserved).
///
/// Shared across the Admin dashboard, order list, view counts, CSV export, and order detail.
pub const ORDER_NEXT_ACTION_SQL: &str = r#"
CASE
    WHEN o.order_status = 'draft' THEN 'none'
    WHEN EXISTS (
        SELECT 1
        FROM payment_alerts pa
        WHERE pa.order_id = o.id AND pa.acknowledged_at IS NULL
    ) OR EXISTS (
        SELECT 1
        FROM payment_refunds pr
        JOIN order_payments op ON op.id = pr.order_payment_id
        WHERE op.order_id = o.id AND pr.status IN ('pending', 'failed')
    ) THEN 'review_refund'
    WHEN o.order_status IN ('pending', 'on_hold')
      AND o.payment_status = 'pending'
      AND lp.status = 'pending'
      AND lp.provider_code = 'bank_transfer' THEN 'confirm_bank_transfer'
    WHEN o.order_status = 'on_hold' THEN 'resume_on_hold'
    WHEN o.order_status = 'confirmed'
      AND o.payment_status = 'paid'
      AND EXISTS (
          SELECT 1
          FROM order_items oi
          WHERE oi.order_id = o.id
            AND oi.qty_invoiced < (oi.qty_ordered - oi.qty_canceled)
      ) THEN 'issue_invoice'
    WHEN o.order_status = 'confirmed'
      AND o.payment_status IN ('paid', 'partially_refunded')
      AND o.fulfillment_status IN ('unfulfilled', 'partially_shipped')
      AND EXISTS (
          SELECT 1
          FROM order_items oi
          WHERE oi.order_id = o.id
            AND oi.product_type NOT IN ('virtual', 'downloadable')
            AND oi.qty_shipped < (oi.qty_ordered - oi.qty_canceled - oi.qty_released_by_credit)
      ) THEN 'prepare_shipment'
    WHEN o.order_status = 'confirmed'
      AND o.payment_status IN ('paid', 'partially_refunded', 'refunded')
      AND (o.fulfillment_status IN ('delivered', 'returned')
        OR (o.fulfillment_status = 'shipped' AND order_has_only_untracked_shipments(o.id))) THEN 'complete'
    ELSE 'none'
END
"#;

pub(crate) const LATEST_ORDER_PAYMENT_LATERAL_SQL: &str = r#"
LEFT JOIN LATERAL (
    SELECT op.method_title, op.provider_code, op.status, op.created_at,
           op.provider_transaction_id, op.metadata
    FROM order_payments op
    WHERE op.order_id = o.id
    ORDER BY op.attempt_number DESC
    LIMIT 1
) lp ON TRUE
"#;

const ORDER_AWAITING_PAYMENT_SQL: &str =
    "order_status IN ('pending', 'on_hold') AND payment_status IN ('unpaid', 'pending', 'failed')";
const ORDER_TO_SHIP_SQL: &str = "order_status = 'confirmed' AND payment_status = 'paid' AND fulfillment_status IN ('unfulfilled', 'partially_shipped')";
const ORDER_ON_HOLD_SQL: &str = "order_status = 'on_hold'";
const ORDER_CANCELED_SQL: &str = "order_status = 'canceled'";

// Broad candidate set before joins and per-order lookups. The shared action predicate still
// decides membership, including refunds on terminal orders and older unsuccessful attempts.
const ORDER_ACTION_CANDIDATES_SQL: &str = r#"
    AND o.id IN (
        SELECT id FROM orders WHERE order_status IN ('pending', 'on_hold', 'confirmed')
        UNION
        SELECT op.order_id FROM payment_refunds pr
        JOIN order_payments op ON op.id = pr.order_payment_id
        UNION
        SELECT pa.order_id FROM payment_alerts pa
        WHERE pa.acknowledged_at IS NULL AND pa.order_id IS NOT NULL
    )
"#;

/// Single shared SQL predicate matching `OrderNextAction::needs_action()` (`docs/design/gelyan-admin/README.md §5.2`).
pub const ORDER_NEEDS_ACTION_PREDICATE_SQL: &str = "next_action IN ('review_refund', 'confirm_bank_transfer', 'resume_on_hold', 'issue_invoice', 'prepare_shipment', 'complete')";

/// Maximum accepted length (in Unicode scalar values) of free-text order search `q`.
pub const MAX_ADMIN_ORDER_SEARCH_LEN: usize = 100;

/// Escape PostgreSQL `ILIKE` wildcard characters (`\`, `%`, `_`) using backslash as `ESCAPE '\'`.
#[must_use]
pub fn escape_ilike_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

/// Guard a single CSV cell against spreadsheet formula injection (`=`, `+`, `-`, `@`, `\t`, `\r`)
/// and RFC 4180 quote escaping for `;`-delimited exports.
#[must_use]
pub fn sanitize_csv_cell(raw: &str) -> String {
    let significant =
        raw.trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || c == '\u{FEFF}');
    let guarded = if raw.starts_with(['\t', '\r', '\n'])
        || significant.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
    {
        format!("'{raw}")
    } else {
        raw.to_owned()
    };
    if guarded.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

/// Format a `;`-separated CSV row terminated with `\r\n`, sanitizing every cell.
#[must_use]
pub fn format_csv_row(cells: &[&str]) -> String {
    let mut out = String::new();
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            out.push(';');
        }
        out.push_str(&sanitize_csv_cell(cell));
    }
    out.push_str("\r\n");
    out
}

/// Named Admin order list view tab (`docs/design/gelyan-admin/README.md §6.2 & §10.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminOrderView {
    #[default]
    All,
    NeedsAction,
    AwaitingPayment,
    ToShip,
    OnHold,
    Canceled,
}

impl AdminOrderView {
    const fn sql_predicate(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::NeedsAction => Some(ORDER_NEEDS_ACTION_PREDICATE_SQL),
            Self::AwaitingPayment => Some(ORDER_AWAITING_PAYMENT_SQL),
            Self::ToShip => Some(ORDER_TO_SHIP_SQL),
            Self::OnHold => Some(ORDER_ON_HOLD_SQL),
            Self::Canceled => Some(ORDER_CANCELED_SQL),
        }
    }
}

/// Sort order for Admin order list and CSV export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminOrderSort {
    Newest,
    Oldest,
    TotalDesc,
    TotalAsc,
}

/// Per-view order counts returned by `GET /api/admin/v1/orders/view-counts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AdminOrderViewCounts {
    pub all: i64,
    pub needs_action: i64,
    pub awaiting_payment: i64,
    pub to_ship: i64,
    pub on_hold: i64,
    pub canceled: i64,
}

/// Filter parameters for `GET /api/admin/v1/orders`, `/orders/view-counts`, and `/orders/export.csv`.
#[derive(Debug, Clone, Default)]
pub struct AdminOrderListFilter {
    pub order_status: Option<OrderStatus>,
    pub payment_status: Option<PaymentStatus>,
    pub fulfillment_status: Option<FulfillmentStatus>,
    /// Trimmed free-text query (order number prefix, email, customer name, company, SIREN; max 100 chars).
    pub q: Option<String>,
    /// Inclusive lower bound on `orders.created_at`.
    pub created_from: Option<OffsetDateTime>,
    /// Exclusive upper bound on `orders.created_at` (half-open `[created_from, created_to)`).
    pub created_to: Option<OffsetDateTime>,
    /// Named view tab (`all | needs_action | awaiting_payment | to_ship | on_hold | canceled`).
    pub view: Option<AdminOrderView>,
    /// Explicit sort order (defaults to `Oldest` for `needs_action`, `Newest` otherwise).
    pub sort: Option<AdminOrderSort>,
    /// Optional explicit list of order UUIDs (used by bulk CSV export).
    pub ids: Option<Vec<Uuid>>,
    /// Hide drafts on surfaces intended for submitted orders.
    pub exclude_drafts: bool,
    pub limit: i64,
    pub offset: i64,
}

fn validate_order_filter(filter: &AdminOrderListFilter) -> Result<Option<String>, GelyanError> {
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let cleaned_q = filter
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if cleaned_q.as_deref().is_some_and(|q| q.contains('\0')) {
        fields.insert(
            "q".to_owned(),
            vec!["must not contain a NUL character".to_owned()],
        );
    } else if let Some(ref q) = cleaned_q
        && q.chars().count() > MAX_ADMIN_ORDER_SEARCH_LEN
    {
        fields.insert(
            "q".to_owned(),
            vec![format!(
                "must be at most {MAX_ADMIN_ORDER_SEARCH_LEN} characters"
            )],
        );
    }
    if let (Some(from), Some(to)) = (filter.created_from, filter.created_to)
        && to <= from
    {
        fields.insert(
            "created_to".to_owned(),
            vec!["must be strictly after created_from".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid order list filter parameters".to_owned(),
            fields,
        });
    }
    Ok(cleaned_q)
}

/// Push the single shared `WITH scoped_orders AS (...)` CTE computing `next_action`, payment method
/// title, anomaly flag, and base filter predicates (`q`, dates, orthogonal axes, optional `ids`).
fn push_orders_base_cte(
    qb: &mut QueryBuilder<Postgres>,
    filter: &AdminOrderListFilter,
    cleaned_q: Option<&str>,
    view: AdminOrderView,
) {
    qb.push(
        r#"
        WITH scoped_orders AS (
            SELECT
                o.id,
                o.order_number,
                o.customer_email,
                o.customer_first_name,
                o.customer_last_name,
                o.buyer_company_name,
                o.buyer_siren,
                o.order_status,
                o.payment_status,
                o.fulfillment_status,
                o.currency_code,
                cur.minor_units,
                s.locale AS store_locale,
                o.grand_total,
                o.total_paid,
                lp.method_title AS payment_method_title,
                EXISTS(
                    SELECT 1
                    FROM payment_refunds pr
                    JOIN order_payments op ON op.id = pr.order_payment_id
                    WHERE op.order_id = o.id
                ) AS has_payment_anomaly,
                "#,
    );
    qb.push(ORDER_NEXT_ACTION_SQL);
    qb.push(
        r#" AS next_action,
                o.expires_at,
                o.created_at,
                lp.created_at AS payment_attempt_at
            FROM orders o
            JOIN currencies cur ON cur.code = o.currency_code
            JOIN stores s ON s.id = o.store_id
        "#,
    );
    qb.push(LATEST_ORDER_PAYMENT_LATERAL_SQL)
        .push(" WHERE TRUE ");
    if view == AdminOrderView::NeedsAction {
        qb.push(ORDER_ACTION_CANDIDATES_SQL);
    }
    if filter.exclude_drafts {
        qb.push(" AND o.order_status <> 'draft'");
    }

    if let Some(os) = filter.order_status {
        qb.push(" AND o.order_status = ");
        qb.push_bind(os.as_str());
    }
    if let Some(ps) = filter.payment_status {
        qb.push(" AND o.payment_status = ");
        qb.push_bind(ps.as_str());
    }
    if let Some(fs) = filter.fulfillment_status {
        qb.push(" AND o.fulfillment_status = ");
        qb.push_bind(fs.as_str());
    }
    if let Some(from) = filter.created_from {
        qb.push(" AND o.created_at >= ");
        qb.push_bind(from);
    }
    if let Some(to) = filter.created_to {
        qb.push(" AND o.created_at < ");
        qb.push_bind(to);
    }
    if let Some(ref ids) = filter.ids {
        qb.push(" AND o.id = ANY(");
        qb.push_bind(ids.clone());
        qb.push(")");
    }
    if let Some(q) = cleaned_q {
        let escaped = escape_ilike_pattern(q);
        let prefix = format!("{escaped}%");
        let substr = format!("%{escaped}%");
        qb.push(" AND (o.order_number ILIKE ");
        qb.push_bind(prefix);
        qb.push(r#" ESCAPE '\' OR o.customer_email ILIKE "#);
        qb.push_bind(substr.clone());
        qb.push(r#" ESCAPE '\' OR o.customer_last_name ILIKE "#);
        qb.push_bind(substr.clone());
        qb.push(r#" ESCAPE '\' OR (o.customer_first_name || ' ' || o.customer_last_name) ILIKE "#);
        qb.push_bind(substr.clone());
        qb.push(r#" ESCAPE '\' OR COALESCE(o.buyer_company_name, '') ILIKE "#);
        qb.push_bind(substr.clone());
        qb.push(r#" ESCAPE '\' OR COALESCE(o.buyer_siren, '') ILIKE "#);
        qb.push_bind(substr);
        qb.push(r#" ESCAPE '\')"#);
    }

    qb.push(") ");
}

fn push_order_sort(
    qb: &mut QueryBuilder<Postgres>,
    view: AdminOrderView,
    sort: Option<AdminOrderSort>,
) {
    let effective = sort.unwrap_or(match view {
        AdminOrderView::NeedsAction => AdminOrderSort::Oldest,
        _ => AdminOrderSort::Newest,
    });
    match effective {
        AdminOrderSort::Oldest if view == AdminOrderView::NeedsAction => qb.push(
            r#" ORDER BY COALESCE(CASE next_action
                WHEN 'review_refund' THEN (
                    SELECT MIN(pr.created_at)
                    FROM payment_refunds pr JOIN order_payments op ON op.id = pr.order_payment_id
                    WHERE op.order_id = scoped_orders.id AND pr.status IN ('pending', 'failed')
                )
                WHEN 'confirm_bank_transfer' THEN payment_attempt_at
                ELSE (
                    SELECT MAX(transitions.created_at)
                    FROM (
                        SELECT h.created_at, h.order_status, h.payment_status, h.fulfillment_status,
                               LAG(h.order_status) OVER history AS previous_order_status,
                               LAG(h.payment_status) OVER history AS previous_payment_status,
                               LAG(h.fulfillment_status) OVER history AS previous_fulfillment_status
                        FROM order_status_history h
                        WHERE h.order_id = scoped_orders.id
                        WINDOW history AS (ORDER BY h.created_at, h.id)
                    ) transitions
                    WHERE (next_action = 'resume_on_hold'
                           AND transitions.order_status = 'on_hold'
                           AND transitions.previous_order_status IS DISTINCT FROM 'on_hold')
                       OR (next_action = 'prepare_shipment'
                           AND (transitions.order_status, transitions.payment_status, transitions.fulfillment_status)
                               = ('confirmed', 'paid', 'unfulfilled')
                           AND (transitions.previous_order_status, transitions.previous_payment_status, transitions.previous_fulfillment_status)
                               IS DISTINCT FROM ('confirmed', 'paid', 'unfulfilled'))
                )
            END, created_at), created_at, id "#,
        ),
        AdminOrderSort::Newest => qb.push(" ORDER BY created_at DESC, id DESC "),
        AdminOrderSort::Oldest => qb.push(" ORDER BY created_at ASC, id ASC "),
        AdminOrderSort::TotalDesc => {
            qb.push(" ORDER BY grand_total DESC, created_at DESC, id DESC ")
        }
        AdminOrderSort::TotalAsc => qb.push(" ORDER BY grand_total ASC, created_at DESC, id DESC "),
    };
}

fn map_summary_row(row: &sqlx::postgres::PgRow) -> Result<AdminOrderSummary, GelyanError> {
    let currency_str: String = row.try_get("currency_code").map_err(db_err)?;
    let currency = parse_currency(&currency_str)?;
    let minor_units_i16: i16 = row.try_get("minor_units").map_err(db_err)?;
    let minor_units = minor_units_i16 as u32;
    let store_locale: String = row.try_get("store_locale").map_err(db_err)?;
    let grand_total_dec: Decimal = row.try_get("grand_total").map_err(db_err)?;
    let total_paid_dec: Decimal = row.try_get("total_paid").map_err(db_err)?;
    let grand_total = Money::rounded(grand_total_dec, currency, minor_units);
    let grand_total_display =
        grand_total.display_for_locale_with_minor_units(&store_locale, minor_units);
    let total_paid = Money::rounded(total_paid_dec, currency, minor_units);
    let total_paid_display =
        total_paid.display_for_locale_with_minor_units(&store_locale, minor_units);

    let os_raw: String = row.try_get("order_status").map_err(db_err)?;
    let ps_raw: String = row.try_get("payment_status").map_err(db_err)?;
    let fs_raw: String = row.try_get("fulfillment_status").map_err(db_err)?;
    let na_raw: String = row.try_get("next_action").map_err(db_err)?;

    Ok(AdminOrderSummary {
        id: row.try_get("id").map_err(db_err)?,
        order_number: row.try_get("order_number").map_err(db_err)?,
        customer_email: row.try_get("customer_email").map_err(db_err)?,
        customer_first_name: row.try_get("customer_first_name").map_err(db_err)?,
        customer_last_name: row.try_get("customer_last_name").map_err(db_err)?,
        buyer_company_name: row.try_get("buyer_company_name").map_err(db_err)?,
        buyer_siren: row.try_get("buyer_siren").map_err(db_err)?,
        payment_method_title: row.try_get("payment_method_title").map_err(db_err)?,
        order_status: parse_order_status(&os_raw)?,
        payment_status: parse_payment_status(&ps_raw)?,
        fulfillment_status: parse_fulfillment_status(&fs_raw)?,
        next_action: parse_next_action(&na_raw)?,
        grand_total,
        grand_total_display,
        total_paid,
        total_paid_display,
        has_payment_anomaly: row.try_get("has_payment_anomaly").map_err(db_err)?,
        expires_at: row.try_get("expires_at").map_err(db_err)?,
        created_at: row.try_get("created_at").map_err(db_err)?,
    })
}

pub(crate) async fn begin_admin_read(
    pool: &PgPool,
) -> Result<Transaction<'static, Postgres>, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    Ok(tx)
}

/// List orders and their total using the same read snapshot.
pub async fn list_admin_orders(
    pool: &PgPool,
    filter: &AdminOrderListFilter,
) -> Result<(Vec<AdminOrderSummary>, i64), GelyanError> {
    let mut tx = begin_admin_read(pool).await?;
    let result = read_admin_order_page(&mut tx, filter, true).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(result)
}

pub(crate) async fn read_admin_order_page(
    tx: &mut Transaction<'_, Postgres>,
    filter: &AdminOrderListFilter,
    include_total: bool,
) -> Result<(Vec<AdminOrderSummary>, i64), GelyanError> {
    let cleaned_q = validate_order_filter(filter)?;
    let limit = if filter.limit <= 0 {
        50
    } else {
        filter.limit.min(200)
    };
    let view = filter.view.unwrap_or_default();

    let total = if include_total {
        let mut count_qb: QueryBuilder<Postgres> = QueryBuilder::new("");
        push_orders_base_cte(&mut count_qb, filter, cleaned_q.as_deref(), view);
        count_qb.push("SELECT COUNT(*)::bigint FROM scoped_orders");
        push_order_view(&mut count_qb, view);
        count_qb
            .build_query_scalar()
            .fetch_one(&mut **tx)
            .await
            .map_err(db_err)?
    } else {
        0
    };

    let mut list_qb: QueryBuilder<Postgres> = QueryBuilder::new("");
    push_orders_base_cte(&mut list_qb, filter, cleaned_q.as_deref(), view);
    list_qb.push("SELECT * FROM scoped_orders");
    push_order_view(&mut list_qb, view);
    push_order_sort(&mut list_qb, view, filter.sort);
    list_qb.push(" LIMIT ").push_bind(limit);
    list_qb.push(" OFFSET ").push_bind(filter.offset.max(0));
    let rows = list_qb.build().fetch_all(&mut **tx).await.map_err(db_err)?;
    Ok((
        rows.iter().map(map_summary_row).collect::<Result<_, _>>()?,
        total,
    ))
}

fn push_order_view(qb: &mut QueryBuilder<Postgres>, view: AdminOrderView) {
    if let Some(predicate) = view.sql_predicate() {
        qb.push(" WHERE ").push(predicate);
    }
}

/// Compute per-view counts (`all`, `needs_action`, `awaiting_payment`, `to_ship`, `on_hold`,
/// `canceled`) using the exact same shared `next_action` & `needs_action` predicate.
pub async fn count_admin_order_views(
    pool: &PgPool,
    filter: &AdminOrderListFilter,
) -> Result<AdminOrderViewCounts, GelyanError> {
    let cleaned_q = validate_order_filter(filter)?;
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new("");
    push_orders_base_cte(&mut qb, filter, cleaned_q.as_deref(), AdminOrderView::All);
    qb.push(
        r#"
        SELECT
            COUNT(*)::bigint AS all_count,
            COUNT(*) FILTER (WHERE "#,
    );
    qb.push(ORDER_NEEDS_ACTION_PREDICATE_SQL)
        .push(")::bigint AS needs_action_count, COUNT(*) FILTER (WHERE ")
        .push(ORDER_AWAITING_PAYMENT_SQL)
        .push(")::bigint AS awaiting_payment_count, COUNT(*) FILTER (WHERE ")
        .push(ORDER_TO_SHIP_SQL)
        .push(")::bigint AS to_ship_count, COUNT(*) FILTER (WHERE ")
        .push(ORDER_ON_HOLD_SQL)
        .push(")::bigint AS on_hold_count, COUNT(*) FILTER (WHERE ")
        .push(ORDER_CANCELED_SQL)
        .push(")::bigint AS canceled_count FROM scoped_orders");

    let row = qb.build().fetch_one(pool).await.map_err(db_err)?;
    Ok(AdminOrderViewCounts {
        all: row.try_get("all_count").map_err(db_err)?,
        needs_action: row.try_get("needs_action_count").map_err(db_err)?,
        awaiting_payment: row.try_get("awaiting_payment_count").map_err(db_err)?,
        to_ship: row.try_get("to_ship_count").map_err(db_err)?,
        on_hold: row.try_get("on_hold_count").map_err(db_err)?,
        canceled: row.try_get("canceled_count").map_err(db_err)?,
    })
}

/// Maximum number of orders accepted in a synchronous CSV download.
pub const ADMIN_ORDER_EXPORT_ROW_LIMIT: i64 = 10_000;

/// Prepared CSV export with a repeatable-read snapshot shared by preflight and row streaming.
pub struct AdminOrderExport {
    tx: Transaction<'static, Postgres>,
    query: QueryBuilder<Postgres>,
}

impl AdminOrderExport {
    pub async fn prepare(
        pool: &PgPool,
        filter: &AdminOrderListFilter,
    ) -> Result<Self, GelyanError> {
        let q = validate_order_filter(filter)?;
        let view = filter.view.unwrap_or_default();
        let mut tx = begin_admin_read(pool).await?;
        sqlx::query("SET LOCAL statement_timeout = '30s'")
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        let mut preflight = QueryBuilder::new("");
        push_orders_base_cte(&mut preflight, filter, q.as_deref(), view);
        preflight.push("SELECT COUNT(*)::bigint FROM (SELECT id FROM scoped_orders");
        push_order_view(&mut preflight, view);
        preflight
            .push(" LIMIT ")
            .push_bind(ADMIN_ORDER_EXPORT_ROW_LIMIT + 1);
        preflight.push(") matching");
        let count: i64 = preflight
            .build_query_scalar()
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
        if count > ADMIN_ORDER_EXPORT_ROW_LIMIT {
            return Err(GelyanError::Validation {
                code: "export_row_limit".to_owned(),
                message: format!(
                    "filter the export to at most {ADMIN_ORDER_EXPORT_ROW_LIMIT} orders"
                ),
                fields: BTreeMap::new(),
            });
        }

        let mut query = QueryBuilder::new("");
        push_orders_base_cte(&mut query, filter, q.as_deref(), view);
        query.push("SELECT * FROM scoped_orders");
        push_order_view(&mut query, view);
        push_order_sort(&mut query, view, filter.sort);
        Ok(Self { tx, query })
    }

    pub async fn stream(
        mut self,
        sender: &tokio::sync::mpsc::Sender<Result<AdminOrderSummary, GelyanError>>,
    ) -> Result<(), GelyanError> {
        use tokio_stream::StreamExt;

        {
            let mut rows = self.query.build().fetch(&mut *self.tx);
            loop {
                let row = tokio::select! {
                    () = sender.closed() => return Ok(()),
                    row = rows.next() => row,
                };
                let Some(row) = row else { break };
                let order = map_summary_row(&row.map_err(db_err)?)?;
                if sender.send(Ok(order)).await.is_err() {
                    return Ok(());
                }
            }
        }
        self.tx.commit().await.map_err(db_err)
    }
}

fn parse_snapshot_selected_options(snapshot: &serde_json::Value) -> Vec<SelectedVariantOption> {
    let Some(items) = snapshot.get("selected_options").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        match serde_json::from_value::<SelectedVariantOption>(item.clone()) {
            Ok(option) => out.push(option),
            Err(err) => {
                tracing::warn!(
                    index = idx,
                    error = %err,
                    "ignoring malformed selected_options entry in order_items.attributes_snapshot"
                );
            }
        }
    }
    out
}

/// Fetch full Admin order detail (header, items, payment attempts, status history, snapshots).
pub async fn get_admin_order_detail(
    pool: &PgPool,
    order_id: Uuid,
) -> Result<AdminOrderDetail, GelyanError> {
    let mut tx = begin_admin_read(pool).await?;
    let row = sqlx::query!(
        r#"
        SELECT
            o.id,
            o.order_number,
            o.is_guest_order,
            o.customer_email,
            o.customer_first_name,
            o.customer_last_name,
            o.buyer_company_name,
            o.buyer_siren,
            o.buyer_vat_number,
            o.order_status,
            o.payment_status,
            o.fulfillment_status,
            o.expires_at,
            o.terms_accepted_at,
            o.terms_version,
            o.retention_until,
            o.currency_code,
            cur.minor_units,
            s.name AS store_name,
            s.locale AS store_locale,
            o.billing_address_snapshot,
            o.shipping_address_snapshot,
            o.pickup_point_snapshot,
            o.shipping_carrier_code,
            o.shipping_method_code,
            o.shipping_description,
            o.coupon_code,
            o.applied_rules_snapshot,
            o.contract_snapshot,
            o.tax_breakdown_snapshot,
            o.subtotal_excl_tax,
            o.subtotal_incl_tax,
            o.discount_amount,
            o.shipping_excl_tax,
            o.shipping_incl_tax,
            o.tax_amount,
            o.grand_total,
            o.total_paid,
            o.total_refunded,
            o.extension_data,
            o.created_at,
            o.updated_at
        FROM orders o
        JOIN currencies cur ON cur.code = o.currency_code
        JOIN stores s ON s.id = o.store_id
        WHERE o.id = $1
        "#,
        order_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("order {order_id}"),
    })?;

    let currency = parse_currency(&row.currency_code)?;
    let minor_units = row.minor_units as u32;
    let locale = row.store_locale.clone();
    let fmt = |m: Money| m.display_for_locale_with_minor_units(&locale, minor_units);

    let item_rows = sqlx::query!(
        r#"
        SELECT
            id, product_id, product_type, sku, product_name,
            qty_ordered, qty_invoiced, qty_shipped, qty_refunded, qty_canceled,
            CASE WHEN product_type = 'virtual' THEN 0
                 ELSE qty_ordered - qty_canceled - qty_shipped - qty_released_by_credit
            END AS "qty_shippable!",
            unit_price_excl_tax, unit_price_incl_tax, tax_rate,
            row_discount_amount, row_tax_amount, row_total_excl_tax, row_total_incl_tax,
            attributes_snapshot,
            (SELECT m.storage_key FROM product_media m
              WHERE m.storage_key = attributes_snapshot ->> 'image_key' LIMIT 1) AS "image_key?"
        FROM order_items
        WHERE order_id = $1
        ORDER BY id ASC
        "#,
        order_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let applied_rules: Vec<crate::promotions::AppliedRuleSnapshot> =
        serde_json::from_value(row.applied_rules_snapshot).unwrap_or_default();
    let items = item_rows
        .into_iter()
        .map(|it| {
            let cart_reductions =
                crate::promotions::line_reductions(&applied_rules, it.id, &locale, minor_units);
            let unit_incl = Money::rounded(it.unit_price_incl_tax, currency, minor_units);
            let row_incl = Money::rounded(it.row_total_incl_tax, currency, minor_units);
            let selected_options = parse_snapshot_selected_options(&it.attributes_snapshot);
            AdminOrderItemView {
                id: it.id,
                product_id: it.product_id,
                product_type: it.product_type,
                sku: it.sku,
                product_name: it.product_name,
                qty_ordered: it.qty_ordered.normalize().to_string(),
                qty_invoiced: it.qty_invoiced.normalize().to_string(),
                qty_shipped: it.qty_shipped.normalize().to_string(),
                qty_refunded: it.qty_refunded.normalize().to_string(),
                qty_canceled: it.qty_canceled.normalize().to_string(),
                qty_shippable: it.qty_shippable.normalize().to_string(),
                unit_price_excl_tax: Money::rounded(it.unit_price_excl_tax, currency, minor_units),
                unit_price_incl_tax: unit_incl,
                unit_price_incl_tax_display: fmt(unit_incl),
                tax_rate_percent: format_rate(it.tax_rate, 2),
                rate_display: gelyan_types::format_rate_display_for_locale(it.tax_rate, &locale),
                row_discount_amount: Money::rounded(it.row_discount_amount, currency, minor_units),
                row_tax_amount: Money::rounded(it.row_tax_amount, currency, minor_units),
                row_total_excl_tax: Money::rounded(it.row_total_excl_tax, currency, minor_units),
                row_total_incl_tax: row_incl,
                row_total_incl_tax_display: fmt(row_incl),
                selected_options,
                cart_reductions,
                image_url: it.image_key.map(|key| format!("/media/{key}")),
            }
        })
        .collect();

    let payment_rows = sqlx::query!(
        r#"
        SELECT
            op.id, op.attempt_number, op.provider_code, op.method_title, op.provider_transaction_id,
            op.currency_code, cur.minor_units AS pay_minor_units,
            op.amount_authorized, op.amount_captured, op.amount_refunded, op.status, op.created_at
        FROM order_payments op
        JOIN currencies cur ON cur.code = op.currency_code
        WHERE op.order_id = $1
        ORDER BY op.attempt_number ASC
        "#,
        order_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let mut payments = Vec::with_capacity(payment_rows.len());
    for pay in payment_rows {
        let pay_cur = parse_currency(&pay.currency_code)?;
        let pay_minor = pay.pay_minor_units as u32;
        let captured = Money::rounded(pay.amount_captured, pay_cur, pay_minor);
        payments.push(AdminOrderPaymentView {
            id: pay.id,
            attempt_number: pay.attempt_number,
            provider_code: pay.provider_code,
            method_title: pay.method_title,
            provider_transaction_id: pay.provider_transaction_id,
            currency_code: pay_cur,
            amount_authorized: Money::rounded(pay.amount_authorized, pay_cur, pay_minor),
            amount_captured: captured,
            amount_captured_display: captured
                .display_for_locale_with_minor_units(&row.store_locale, pay_minor),
            amount_refunded: Money::rounded(pay.amount_refunded, pay_cur, pay_minor),
            status: OrderPaymentStatus::from_str(&pay.status).map_err(|msg| {
                GelyanError::Internal {
                    message: format!("invalid order_payments.status: {msg}"),
                }
            })?,
            created_at: pay.created_at,
        });
    }

    let refund_rows = sqlx::query!(
        r#"
        SELECT
            pr.id,
            pr.order_payment_id,
            pr.credit_memo_id,
            pr.provider_code,
            pr.provider_refund_id,
            pr.currency_code,
            cur.minor_units,
            pr.amount,
            pr.status,
            pr.metadata,
            pr.psp_terminal,
            pr.created_at,
            pr.updated_at
        FROM payment_refunds pr
        JOIN order_payments op ON op.id = pr.order_payment_id
        JOIN currencies cur ON cur.code = pr.currency_code
        WHERE op.order_id = $1
        ORDER BY pr.created_at ASC, pr.id ASC
        "#,
        order_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let mut refunds = Vec::with_capacity(refund_rows.len());
    for rf in refund_rows {
        let rf_cur = parse_currency(&rf.currency_code)?;
        let rf_minor = rf.minor_units as u32;
        let rf_money = Money::rounded(rf.amount, rf_cur, rf_minor);
        let rf_display = rf_money.display_for_locale_with_minor_units(&row.store_locale, rf_minor);
        let can_mark_succeeded = if rf.credit_memo_id.is_some() {
            (rf.status == "failed" && rf.psp_terminal)
                || (rf.status == "pending" && rf.metadata["refund_mode"] == "offline")
        } else {
            refund_can_be_settled_manually(&rf.provider_code, &rf.status)
        };
        refunds.push(AdminPaymentRefundView {
            id: rf.id,
            order_payment_id: rf.order_payment_id,
            credit_memo_id: rf.credit_memo_id,
            provider_code: rf.provider_code,
            provider_refund_id: rf.provider_refund_id,
            currency_code: rf_cur,
            amount: rf_money,
            amount_display: rf_display,
            can_mark_succeeded,
            status: PaymentRefundStatus::parse(&rf.status)?,
            metadata: rf.metadata,
            created_at: rf.created_at,
            updated_at: rf.updated_at,
        });
    }
    let has_payment_anomaly = !refunds.is_empty();

    let mut na_qb: QueryBuilder<Postgres> = QueryBuilder::new("SELECT ");
    na_qb.push(ORDER_NEXT_ACTION_SQL);
    na_qb
        .push(" FROM orders o ")
        .push(LATEST_ORDER_PAYMENT_LATERAL_SQL)
        .push(" WHERE o.id = ");
    na_qb.push_bind(order_id);
    let next_action_raw: String = na_qb
        .build_query_scalar()
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
    let next_action = parse_next_action(&next_action_raw)?;

    let history_rows = sqlx::query!(
        r#"
        SELECT
            h.id, h.order_status, h.payment_status, h.fulfillment_status,
            h.comment, h.created_by_admin_id, h.created_at, h.actor_origin, h.actor_name
        FROM order_status_history h
        WHERE h.order_id = $1
        ORDER BY h.created_at ASC, h.id ASC
        "#,
        order_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let mut history = Vec::with_capacity(history_rows.len());
    for h in history_rows {
        let actor_display = match h.actor_origin.as_str() {
            "admin" => h.actor_name.unwrap_or_else(|| "Administrateur".to_owned()),
            "storefront" => "Boutique".to_owned(),
            _ => "Système".to_owned(),
        };
        history.push(AdminOrderStatusHistoryView {
            id: h.id,
            order_status: parse_order_status(&h.order_status)?,
            payment_status: parse_payment_status(&h.payment_status)?,
            fulfillment_status: parse_fulfillment_status(&h.fulfillment_status)?,
            comment: h.comment,
            created_by_admin_id: h.created_by_admin_id,
            actor_display,
            created_at: h.created_at,
        });
    }

    let tax_breakdown_snapshot: Vec<TaxBreakdownEntry> =
        serde_json::from_value(row.tax_breakdown_snapshot).map_err(|err| {
            GelyanError::Internal {
                message: format!(
                    "failed to deserialize tax_breakdown_snapshot for order {order_id}: {err}"
                ),
            }
        })?;
    let snapshot_decimal = |value: &str| {
        Decimal::from_str_exact(value).map_err(|err| GelyanError::Internal {
            message: format!(
                "invalid decimal in tax_breakdown_snapshot for order {order_id}: {err}"
            ),
        })
    };
    let tax_breakdown_snapshot = tax_breakdown_snapshot
        .into_iter()
        .map(|snapshot| {
            Ok(AdminOrderTaxBreakdownEntry {
                rate_display: gelyan_types::format_rate_display_for_locale(
                    snapshot_decimal(&snapshot.rate)?,
                    &locale,
                ),
                taxable_amount_display: fmt(Money::new(
                    snapshot_decimal(&snapshot.taxable_amount)?,
                    currency,
                )),
                vat_amount_display: fmt(Money::new(
                    snapshot_decimal(&snapshot.vat_amount)?,
                    currency,
                )),
                snapshot,
            })
        })
        .collect::<Result<Vec<_>, GelyanError>>()?;

    let grand_total = Money::rounded(row.grand_total, currency, minor_units);
    let grand_total_display = fmt(grand_total);
    let subtotal_excl_tax = Money::rounded(row.subtotal_excl_tax, currency, minor_units);
    let subtotal_incl_tax = Money::rounded(row.subtotal_incl_tax, currency, minor_units);
    let discount_amount = Money::rounded(row.discount_amount, currency, minor_units);
    let shipping_excl_tax = Money::rounded(row.shipping_excl_tax, currency, minor_units);
    let shipping_incl_tax = Money::rounded(row.shipping_incl_tax, currency, minor_units);
    let tax_amount = Money::rounded(row.tax_amount, currency, minor_units);
    let total_paid = Money::rounded(row.total_paid, currency, minor_units);
    let total_refunded = Money::rounded(row.total_refunded, currency, minor_units);

    let amount_due = Money::rounded(
        (row.grand_total - row.total_paid).max(Decimal::ZERO),
        currency,
        minor_units,
    );
    tx.commit().await.map_err(db_err)?;

    Ok(AdminOrderDetail {
        id: row.id,
        order_number: row.order_number,
        store_name: row.store_name,
        is_guest_order: row.is_guest_order,
        customer_email: row.customer_email,
        customer_first_name: row.customer_first_name,
        customer_last_name: row.customer_last_name,
        buyer_company_name: row.buyer_company_name,
        buyer_siren: row.buyer_siren,
        buyer_vat_number: row.buyer_vat_number,
        order_status: parse_order_status(&row.order_status)?,
        payment_status: parse_payment_status(&row.payment_status)?,
        fulfillment_status: parse_fulfillment_status(&row.fulfillment_status)?,
        next_action,
        expires_at: row.expires_at,
        terms_accepted_at: row.terms_accepted_at,
        terms_version: row.terms_version,
        retention_until: row.retention_until,
        currency_code: currency,
        billing_address_snapshot: row.billing_address_snapshot,
        shipping_address_snapshot: row.shipping_address_snapshot,
        shipping_carrier_code: row.shipping_carrier_code,
        shipping_method_code: row.shipping_method_code,
        shipping_description: row.shipping_description,
        pickup_point_snapshot: row
            .pickup_point_snapshot
            .as_ref()
            .and_then(|v| PickupPointSnapshot::from_json_value(v).ok()),
        coupon_code: row.coupon_code,
        applied_rules,
        contract_snapshot: row.contract_snapshot,
        tax_breakdown_snapshot,
        subtotal_excl_tax,
        subtotal_excl_tax_display: fmt(subtotal_excl_tax),
        subtotal_incl_tax,
        subtotal_incl_tax_display: fmt(subtotal_incl_tax),
        discount_amount,
        discount_amount_display: fmt(discount_amount),
        shipping_excl_tax,
        shipping_excl_tax_display: fmt(shipping_excl_tax),
        shipping_incl_tax,
        shipping_incl_tax_display: fmt(shipping_incl_tax),
        tax_amount,
        tax_amount_display: fmt(tax_amount),
        grand_total,
        grand_total_display,
        total_paid,
        total_paid_display: fmt(total_paid),
        amount_due_display: fmt(amount_due),
        total_refunded,
        total_refunded_display: fmt(total_refunded),
        has_payment_anomaly,
        extension_data: row.extension_data,
        items,
        payments,
        refunds,
        history,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn normalize_opt_str(input: &Option<String>) -> Option<String> {
    input
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_order_status(raw: &str) -> Result<OrderStatus, GelyanError> {
    OrderStatus::from_str(raw).map_err(|msg| GelyanError::Internal { message: msg })
}

fn parse_payment_status(raw: &str) -> Result<PaymentStatus, GelyanError> {
    PaymentStatus::from_str(raw).map_err(|msg| GelyanError::Internal { message: msg })
}

fn parse_fulfillment_status(raw: &str) -> Result<FulfillmentStatus, GelyanError> {
    FulfillmentStatus::from_str(raw).map_err(|msg| GelyanError::Internal { message: msg })
}

fn parse_next_action(raw: &str) -> Result<OrderNextAction, GelyanError> {
    OrderNextAction::from_str(raw).map_err(|msg| GelyanError::Internal { message: msg })
}

fn db_err(err: sqlx::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("order database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m7_address(country: &str, region: Option<&str>, postcode: &str) -> Address {
        Address {
            first_name: "Camille".to_owned(),
            last_name: "Laurent".to_owned(),
            company: None,
            street_line1: "1 rue de test".to_owned(),
            street_line2: None,
            city: "Ville".to_owned(),
            region: region.map(str::to_owned),
            postcode: postcode.to_owned(),
            country_code: country.to_owned(),
            phone: None,
        }
    }

    fn m7_input(billing: Address, shipping: Option<Address>) -> PlaceOrderInput {
        PlaceOrderInput {
            pricing_revision: None,
            cart_token: "token".to_owned(),
            customer_email: "camille@example.invalid".to_owned(),
            customer_first_name: "Camille".to_owned(),
            customer_last_name: "Laurent".to_owned(),
            billing_address: billing,
            shipping_address: shipping,
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: Money::new(Decimal::ONE, CurrencyCode::EUR),
        }
    }

    #[test]
    fn m7_tax_destination_never_mixes_billing_region_with_shipping_country() {
        let billing = m7_address("FR", Some("IDF"), "75009");
        let input = m7_input(billing.clone(), Some(m7_address("ES", None, "28001")));
        assert_eq!(tax_destination(&input, true), ("ES", None, "28001"));

        let input = m7_input(billing.clone(), Some(m7_address("ES", Some("MD"), "28001")));
        assert_eq!(tax_destination(&input, true), ("ES", Some("MD"), "28001"));

        // No shipping address: the billing address is the single destination.
        let input = m7_input(billing, None);
        assert_eq!(tax_destination(&input, true), ("FR", Some("IDF"), "75009"));
    }

    #[test]
    fn sequence_number_formats_with_zero_padding() {
        assert_eq!(
            format_sequence_number("ORD-", 2026, 1, 6, ""),
            "ORD-2026-000001"
        );
        assert_eq!(
            format_sequence_number("ORD-", 2027, 42, 6, ""),
            "ORD-2027-000042"
        );
        assert_eq!(
            format_sequence_number("INV-", 2026, 1_234_567, 6, ""),
            "INV-2026-1234567"
        );
    }

    #[test]
    fn orthogonal_axes_enforce_shipment_and_cancel_invariants() {
        let pending_unpaid = OrderAxes {
            order_status: OrderStatus::Pending,
            payment_status: PaymentStatus::Pending,
            fulfillment_status: FulfillmentStatus::Unfulfilled,
        };
        assert!(!pending_unpaid.can_create_shipment());
        assert!(pending_unpaid.can_cancel_pre_invoice());

        let confirmed_paid = OrderAxes {
            order_status: OrderStatus::Confirmed,
            payment_status: PaymentStatus::Paid,
            fulfillment_status: FulfillmentStatus::Unfulfilled,
        };
        assert!(confirmed_paid.can_create_shipment());
        assert!(!confirmed_paid.can_cancel_pre_invoice());

        let canceled = OrderAxes {
            order_status: OrderStatus::Canceled,
            payment_status: PaymentStatus::Pending,
            fulfillment_status: FulfillmentStatus::Unfulfilled,
        };
        assert!(!canceled.can_create_shipment());
        assert!(!canceled.can_cancel_pre_invoice());
    }

    /// T5: Jan 1st Timezone Rollover (`Europe/Paris`, `jiff`) AND persisted single-clock `retention_until` check.
    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn t5_jan_first_paris_rollover_and_persisted_retention_until(pool: PgPool) {
        use gelyan_payment_bank_transfer::BankTransferProvider;
        use sqlx::postgres::PgPoolOptions;
        use time::macros::datetime;

        let report = crate::test_catalog::install_test_catalog(&pool)
            .await
            .expect("install demo data");
        let connect_options = (*pool.connect_options()).clone();
        let app_pool = PgPoolOptions::new()
            .max_connections(8)
            .after_connect(|conn, _meta| {
                Box::pin(async move {
                    sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                    Ok(())
                })
            })
            .connect_with(connect_options)
            .await
            .expect("gelyan_app pool");

        let provider = BankTransferProvider::demo();
        let addr = Address {
            first_name: "Camille".to_owned(),
            last_name: "Laurent".to_owned(),
            company: None,
            street_line1: "24 rue des Martyrs".to_owned(),
            street_line2: None,
            city: "Paris".to_owned(),
            region: None,
            postcode: "75009".to_owned(),
            country_code: "FR".to_owned(),
            phone: None,
        };

        let make_input = |token: String| PlaceOrderInput {
            pricing_revision: None,
            cart_token: token,
            customer_email: "camille@example.invalid".to_owned(),
            customer_first_name: "Camille".to_owned(),
            customer_last_name: "Laurent".to_owned(),
            billing_address: addr.clone(),
            shipping_address: Some(addr.clone()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: Money::new(
                Decimal::from_str("89.90").expect("valid decimal"),
                CurrencyCode::EUR,
            ),
        };

        // 1. Deterministic Jan 1st timezone rollover via private `#[cfg(test)] place_order_at`
        let cart1 = crate::cart::add_cart_item(
            &app_pool,
            None,
            None,
            report.demo_product_id,
            Decimal::ONE,
            json!({}),
        )
        .await
        .expect("cart 1");
        let order1 = place_order_at(
            &app_pool,
            &make_input(cart1.cart_token.expect("token 1")),
            &provider,
            datetime!(2026-12-31 22:59:59 UTC), // 23:59:59+01:00 Europe/Paris -> 2026
        )
        .await
        .expect("order 1");
        assert_eq!(order1.order_number, "ORD-2026-000001");

        let cart2 = crate::cart::add_cart_item(
            &app_pool,
            None,
            None,
            report.demo_product_id,
            Decimal::ONE,
            json!({}),
        )
        .await
        .expect("cart 2");
        let order2 = place_order_at(
            &app_pool,
            &make_input(cart2.cart_token.expect("token 2")),
            &provider,
            datetime!(2026-12-31 23:00:01 UTC), // 00:00:01+01:00 Europe/Paris -> 2027
        )
        .await
        .expect("order 2");
        assert_eq!(order2.order_number, "ORD-2027-000001");

        // 2. Production `place_order`: verify single PostgreSQL `now()` clock drives BOTH
        //    `orders.order_number` fiscal year AND persisted `orders.retention_until`.
        let cart3 = crate::cart::add_cart_item(
            &app_pool,
            None,
            None,
            report.demo_product_id,
            Decimal::ONE,
            json!({}),
        )
        .await
        .expect("cart 3");
        let order3 = place_order(
            &app_pool,
            &make_input(cart3.cart_token.expect("token 3")),
            &provider,
        )
        .await
        .expect("order 3");

        let persisted: (Uuid, OffsetDateTime, OffsetDateTime, OffsetDateTime) = sqlx::query_as(
            r#"
            SELECT
                legal_entity_id,
                created_at,
                retention_until,
                compute_statutory_retention_until(legal_entity_id, created_at)
            FROM orders
            WHERE id = $1
            "#,
        )
        .bind(order3.order_id)
        .fetch_one(&app_pool)
        .await
        .expect("persisted order 3 row");

        let expected_year =
            calendar_year_in_timezone(persisted.1, "Europe/Paris").expect("paris year");
        assert!(
            order3
                .order_number
                .starts_with(&format!("ORD-{expected_year}-")),
            "order_number {} must match DB created_at fiscal year {expected_year}",
            order3.order_number
        );
        assert_eq!(
            persisted.2, persisted.3,
            "persisted orders.retention_until must match compute_statutory_retention_until(legal_entity_id, created_at)"
        );

        // Verify fiscal-year-end boundary helper on exact rollover timestamps as well.
        let ret_2026: OffsetDateTime =
            sqlx::query_scalar("SELECT compute_statutory_retention_until($1, $2)")
                .bind(persisted.0)
                .bind(datetime!(2026-12-31 22:59:59 UTC))
                .fetch_one(&app_pool)
                .await
                .expect("ret 2026");
        let ret_2027: OffsetDateTime =
            sqlx::query_scalar("SELECT compute_statutory_retention_until($1, $2)")
                .bind(persisted.0)
                .bind(datetime!(2026-12-31 23:00:01 UTC))
                .fetch_one(&app_pool)
                .await
                .expect("ret 2027");
        assert_eq!(ret_2026, datetime!(2036-12-31 23:00:00 UTC));
        assert_eq!(ret_2027, datetime!(2037-12-31 23:00:00 UTC));
    }

    #[derive(Debug, Clone, Copy)]
    enum OrderAction {
        ConfirmPayment,
        FailPayment,
        Hold,
        Unhold,
        CancelPreInvoice,
        ShipPartial,
        ShipFull,
        Deliver,
        Return,
        Complete,
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(2_000))]

        #[test]
        fn prop_orthogonal_order_axes_invariants_hold_across_random_action_sequences(
            actions in proptest::collection::vec(0u8..10u8, 1..30)
        ) {
            let mut axes = OrderAxes {
                order_status: OrderStatus::Pending,
                payment_status: PaymentStatus::Pending,
                fulfillment_status: FulfillmentStatus::Unfulfilled,
            };

            for code in actions {
                let action = match code {
                    0 => OrderAction::ConfirmPayment,
                    1 => OrderAction::FailPayment,
                    2 => OrderAction::Hold,
                    3 => OrderAction::Unhold,
                    4 => OrderAction::CancelPreInvoice,
                    5 => OrderAction::ShipPartial,
                    6 => OrderAction::ShipFull,
                    7 => OrderAction::Deliver,
                    8 => OrderAction::Return,
                    _ => OrderAction::Complete,
                };

                let prev = axes;
                match action {
                    OrderAction::ConfirmPayment => {
                        if matches!(axes.order_status, OrderStatus::Pending | OrderStatus::OnHold)
                            && matches!(axes.payment_status, PaymentStatus::Pending | PaymentStatus::Failed)
                        {
                            axes.payment_status = PaymentStatus::Paid;
                            if axes.order_status == OrderStatus::Pending {
                                axes.order_status = OrderStatus::Confirmed;
                            }
                        }
                    }
                    OrderAction::FailPayment => {
                        if axes.order_status == OrderStatus::Pending
                            && matches!(axes.payment_status, PaymentStatus::Pending | PaymentStatus::Failed)
                        {
                            axes.payment_status = PaymentStatus::Failed;
                        }
                    }
                    OrderAction::Hold => {
                        if let Ok(next) = axes.apply_admin_transition(Some(OrderStatus::OnHold), None) {
                            axes = next;
                        }
                    }
                    OrderAction::Unhold => {
                        if let Some(target) = axes.unhold_target_status() {
                            let next = axes
                                .apply_admin_transition(Some(target), None)
                                .expect("unhold_target_status must always be accepted");
                            // Invariant 5: deterministic restoration
                            if matches!(
                                axes.payment_status,
                                PaymentStatus::Authorized
                                    | PaymentStatus::Paid
                                    | PaymentStatus::PartiallyRefunded
                                    | PaymentStatus::Refunded
                            ) {
                                proptest::prop_assert_eq!(next.order_status, OrderStatus::Confirmed);
                            } else {
                                proptest::prop_assert_eq!(next.order_status, OrderStatus::Pending);
                            }
                            axes = next;
                        }
                    }
                    OrderAction::CancelPreInvoice => {
                        if axes.can_cancel_pre_invoice() {
                            axes.order_status = OrderStatus::Canceled;
                        }
                    }
                    OrderAction::ShipPartial => {
                        if let Ok(next) = axes.apply_admin_transition(None, Some(FulfillmentStatus::PartiallyShipped)) {
                            axes = next;
                        }
                    }
                    OrderAction::ShipFull => {
                        if let Ok(next) = axes.apply_admin_transition(None, Some(FulfillmentStatus::Shipped)) {
                            axes = next;
                        }
                    }
                    OrderAction::Deliver => {
                        if let Ok(next) = axes.apply_admin_transition(None, Some(FulfillmentStatus::Delivered)) {
                            axes = next;
                        }
                    }
                    OrderAction::Return => {
                        if let Ok(next) = axes.apply_admin_transition(None, Some(FulfillmentStatus::Returned)) {
                            axes = next;
                        }
                    }
                    OrderAction::Complete => {
                        if let Ok(next) = axes.apply_admin_transition(Some(OrderStatus::Completed), None) {
                            axes = next;
                        }
                    }
                }

                // Global Invariants verified after EVERY step:
                // 1. A pending or canceled order MUST NEVER be shipped / delivered / returned.
                if matches!(axes.order_status, OrderStatus::Pending | OrderStatus::Canceled) {
                    proptest::prop_assert_eq!(axes.fulfillment_status, FulfillmentStatus::Unfulfilled);
                    proptest::prop_assert!(!axes.can_create_shipment());
                }
                // 2. Canceled is strictly terminal.
                if prev.order_status == OrderStatus::Canceled {
                    proptest::prop_assert_eq!(axes.order_status, OrderStatus::Canceled);
                }
                // 3. Completed is strictly terminal on order_status and requires paid + shipped/delivered/returned.
                if axes.order_status == OrderStatus::Completed {
                    proptest::prop_assert_eq!(axes.payment_status, PaymentStatus::Paid);
                    proptest::prop_assert!(matches!(
                        axes.fulfillment_status,
                        FulfillmentStatus::Shipped
                            | FulfillmentStatus::Delivered
                            | FulfillmentStatus::Returned
                    ));
                }
                // 4. An unpaid order can never be fulfilled beyond unfulfilled.
                if matches!(
                    axes.payment_status,
                    PaymentStatus::Unpaid | PaymentStatus::Pending | PaymentStatus::Failed
                ) {
                    proptest::prop_assert_eq!(axes.fulfillment_status, FulfillmentStatus::Unfulfilled);
                }
            }
        }
    }
}

/// Property-based fuzzing of the orthogonal 3-axis model (`OrderAxes`) against the
/// cross-axis invariants of `docs/specs/checkout-and-payment-state-machine.md` §1.2–§1.3.
///
/// Two families of properties:
/// - **Arbitrary states**: every `(OrderStatus, PaymentStatus, FulfillmentStatus)` triple, valid or
///   not, must satisfy invariants 1–5 on the pure predicates.
/// - **Random walks**: from any spec-consistent state, 1–25 random business operations driven by
///   a small reference model of the service workflows (payment events, refunds, hold/unhold,
///   cancel, shipments, complete) must never reach an unreachable or contradictory state.
#[cfg(test)]
mod order_axes_proptest {
    use gelyan_types::{FulfillmentStatus, OrderStatus, PaymentStatus};
    use proptest::prelude::*;
    use proptest::sample::select;

    use super::OrderAxes;

    const ORDER_STATUSES: [OrderStatus; 6] = [
        OrderStatus::Draft,
        OrderStatus::Pending,
        OrderStatus::Confirmed,
        OrderStatus::OnHold,
        OrderStatus::Completed,
        OrderStatus::Canceled,
    ];
    const PAYMENT_STATUSES: [PaymentStatus; 7] = [
        PaymentStatus::Unpaid,
        PaymentStatus::Pending,
        PaymentStatus::Authorized,
        PaymentStatus::Paid,
        PaymentStatus::PartiallyRefunded,
        PaymentStatus::Refunded,
        PaymentStatus::Failed,
    ];
    const FULFILLMENT_STATUSES: [FulfillmentStatus; 5] = [
        FulfillmentStatus::Unfulfilled,
        FulfillmentStatus::PartiallyShipped,
        FulfillmentStatus::Shipped,
        FulfillmentStatus::Delivered,
        FulfillmentStatus::Returned,
    ];

    fn any_axes() -> impl Strategy<Value = OrderAxes> {
        (
            select(ORDER_STATUSES.to_vec()),
            select(PAYMENT_STATUSES.to_vec()),
            select(FULFILLMENT_STATUSES.to_vec()),
        )
            .prop_map(
                |(order_status, payment_status, fulfillment_status)| OrderAxes {
                    order_status,
                    payment_status,
                    fulfillment_status,
                },
            )
    }

    fn consistent_axes() -> impl Strategy<Value = OrderAxes> {
        any_axes().prop_filter("spec-consistent starting state", |a| is_consistent(*a))
    }

    /// `authorized | paid | partially_refunded | refunded` (§1.3 invariants 1 and 5).
    const fn is_settled_or_authorized(p: PaymentStatus) -> bool {
        matches!(
            p,
            PaymentStatus::Authorized
                | PaymentStatus::Paid
                | PaymentStatus::PartiallyRefunded
                | PaymentStatus::Refunded
        )
    }

    /// `unpaid | pending | failed`: no payment obligation satisfied yet.
    const fn is_unsettled(p: PaymentStatus) -> bool {
        matches!(
            p,
            PaymentStatus::Unpaid | PaymentStatus::Pending | PaymentStatus::Failed
        )
    }

    /// Strict logistics order of §1.2 (`returned` may follow `shipped` for a refused parcel).
    const fn fulfillment_rank(f: FulfillmentStatus) -> u8 {
        match f {
            FulfillmentStatus::Unfulfilled => 0,
            FulfillmentStatus::PartiallyShipped => 1,
            FulfillmentStatus::Shipped => 2,
            FulfillmentStatus::Delivered => 3,
            FulfillmentStatus::Returned => 4,
        }
    }

    /// States reachable under §1.1–§1.3 (the "valid" universe of the random walk).
    fn is_consistent(a: OrderAxes) -> bool {
        let unfulfilled = a.fulfillment_status == FulfillmentStatus::Unfulfilled;
        match a.order_status {
            OrderStatus::Draft => a.payment_status == PaymentStatus::Unpaid && unfulfilled,
            OrderStatus::Pending | OrderStatus::Canceled => {
                is_unsettled(a.payment_status) && unfulfilled
            }
            OrderStatus::Confirmed => is_settled_or_authorized(a.payment_status),
            OrderStatus::OnHold => is_settled_or_authorized(a.payment_status) || unfulfilled,
            OrderStatus::Completed => {
                matches!(
                    a.payment_status,
                    PaymentStatus::Paid
                        | PaymentStatus::PartiallyRefunded
                        | PaymentStatus::Refunded
                ) && matches!(
                    a.fulfillment_status,
                    FulfillmentStatus::Delivered | FulfillmentStatus::Returned
                )
            }
        }
    }

    /// `payment_status` transition matrix of §1.2.
    const fn payment_transition_allowed(from: PaymentStatus, to: PaymentStatus) -> bool {
        use PaymentStatus as P;
        matches!(
            (from, to),
            (P::Unpaid, P::Pending | P::Authorized | P::Paid | P::Failed)
                | (P::Pending, P::Authorized | P::Paid | P::Failed)
                | (P::Authorized, P::Paid | P::Failed)
                | (P::Paid, P::PartiallyRefunded | P::Refunded)
                | (P::PartiallyRefunded, P::PartiallyRefunded | P::Refunded)
                | (P::Failed, P::Pending | P::Authorized | P::Paid)
        )
    }

    #[derive(Debug, Clone, Copy)]
    enum Op {
        /// A payment attempt opens / is retried (`unpaid|failed -> pending`).
        OpenPaymentAttempt,
        /// PSP authorization (`-> authorized`).
        Authorize,
        /// Capture / bank transfer receipt (`-> paid`).
        Settle,
        /// Declined attempt (`-> failed`), only before the order is confirmed.
        Fail,
        PartialRefund,
        FullRefund,
        Hold,
        Unhold,
        Cancel,
        Fulfill(FulfillmentStatus),
        Complete,
    }

    fn any_op() -> impl Strategy<Value = Op> {
        prop_oneof![
            Just(Op::OpenPaymentAttempt),
            Just(Op::Authorize),
            Just(Op::Settle),
            Just(Op::Fail),
            Just(Op::PartialRefund),
            Just(Op::FullRefund),
            Just(Op::Hold),
            Just(Op::Unhold),
            Just(Op::Cancel),
            select(FULFILLMENT_STATUSES.to_vec()).prop_map(Op::Fulfill),
            Just(Op::Complete),
        ]
    }

    /// Reference model of the service workflows built on the `OrderAxes` predicates. Returns
    /// `None` when the operation is rejected (state unchanged).
    fn apply_op(a: OrderAxes, op: Op) -> Option<OrderAxes> {
        let open_for_payment = matches!(a.order_status, OrderStatus::Pending | OrderStatus::OnHold);
        let payment_event = |to: PaymentStatus| -> Option<OrderAxes> {
            if !open_for_payment || !payment_transition_allowed(a.payment_status, to) {
                return None;
            }
            let mut next = a;
            next.payment_status = to;
            // §1.1: a pending order becomes `confirmed` once paid/authorized; an `on_hold` order
            // keeps its hold and is restored to `confirmed` by unhold (invariant 5).
            if a.order_status == OrderStatus::Pending && is_settled_or_authorized(to) {
                next.order_status = OrderStatus::Confirmed;
            }
            Some(next)
        };
        let refund = |to: PaymentStatus| -> Option<OrderAxes> {
            let refundable = matches!(
                a.order_status,
                OrderStatus::Confirmed | OrderStatus::OnHold | OrderStatus::Completed
            );
            if !refundable || !payment_transition_allowed(a.payment_status, to) {
                return None;
            }
            Some(OrderAxes {
                payment_status: to,
                ..a
            })
        };
        match op {
            Op::OpenPaymentAttempt => payment_event(PaymentStatus::Pending),
            Op::Authorize => payment_event(PaymentStatus::Authorized),
            Op::Settle => payment_event(PaymentStatus::Paid),
            Op::Fail => {
                if is_settled_or_authorized(a.payment_status) {
                    return None;
                }
                payment_event(PaymentStatus::Failed)
            }
            Op::PartialRefund => refund(PaymentStatus::PartiallyRefunded),
            Op::FullRefund => refund(PaymentStatus::Refunded),
            Op::Hold => a
                .apply_admin_transition(Some(OrderStatus::OnHold), None)
                .ok(),
            Op::Unhold => {
                let target = a.unhold_target_status()?;
                a.apply_admin_transition(Some(target), None).ok()
            }
            Op::Cancel => a.can_cancel_pre_invoice().then_some(OrderAxes {
                order_status: OrderStatus::Canceled,
                ..a
            }),
            Op::Fulfill(target) => {
                if target == a.fulfillment_status {
                    return None;
                }
                a.apply_admin_transition(None, Some(target)).ok()
            }
            Op::Complete => a
                .apply_admin_transition(Some(OrderStatus::Completed), None)
                .ok(),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4_096))]

        /// Invariant 1 (§1.3): no shipment and no fulfillment move while the order is
        /// `draft | pending | canceled` or the payment is `unpaid | pending | failed`.
        #[test]
        fn prop_invariant_1_no_unpaid_or_unconfirmed_fulfillment(a in any_axes()) {
            if matches!(
                a.order_status,
                OrderStatus::Draft | OrderStatus::Pending | OrderStatus::Canceled
            ) || is_unsettled(a.payment_status)
            {
                prop_assert!(!a.can_create_shipment(), "{a:?}");
                for target in FULFILLMENT_STATUSES {
                    prop_assert!(!a.can_transition_fulfillment(target), "{a:?} -> {target:?}");
                }
            }
        }

        /// Invariant 2 (§1.3): pre-invoice cancellation is closed once the payment is
        /// authorized/settled/refunded, once fulfillment started, or for
        /// `confirmed | completed | canceled` orders.
        #[test]
        fn prop_invariant_2_pre_invoice_cancellation_boundary(a in any_axes()) {
            if is_settled_or_authorized(a.payment_status)
                || a.fulfillment_status != FulfillmentStatus::Unfulfilled
                || matches!(
                    a.order_status,
                    OrderStatus::Confirmed | OrderStatus::Completed | OrderStatus::Canceled
                )
            {
                prop_assert!(!a.can_cancel_pre_invoice(), "{a:?}");
            }
        }

        /// Invariant 3 (§1.2): fulfillment is strictly monotonic (no self-loop, no regression,
        /// no cycle) and every allowed move implies `can_create_shipment()`.
        #[test]
        fn prop_invariant_3_fulfillment_is_strictly_monotonic(
            a in any_axes(),
            target in select(FULFILLMENT_STATUSES.to_vec()),
        ) {
            if a.can_transition_fulfillment(target) {
                prop_assert_ne!(target, a.fulfillment_status);
                prop_assert!(
                    fulfillment_rank(target) > fulfillment_rank(a.fulfillment_status),
                    "{a:?} -> {target:?} regresses"
                );
                prop_assert!(a.can_create_shipment(), "{a:?} -> {target:?}");
                let edge_in_spec = matches!(
                    (a.fulfillment_status, target),
                    (
                        FulfillmentStatus::Unfulfilled,
                        FulfillmentStatus::PartiallyShipped | FulfillmentStatus::Shipped
                    ) | (FulfillmentStatus::PartiallyShipped, FulfillmentStatus::Shipped)
                        | (
                            FulfillmentStatus::Shipped,
                            FulfillmentStatus::Delivered | FulfillmentStatus::Returned
                        )
                        | (FulfillmentStatus::Delivered, FulfillmentStatus::Returned)
                );
                prop_assert!(edge_in_spec, "{a:?} -> {target:?} is not in the §1.2 matrix");
            }
            // No cycle: following allowed moves always terminates within 4 steps.
            let mut cur = a;
            for _ in 0..FULFILLMENT_STATUSES.len() {
                let Some(next) = FULFILLMENT_STATUSES
                    .into_iter()
                    .find(|t| cur.can_transition_fulfillment(*t))
                else {
                    break;
                };
                cur.fulfillment_status = next;
            }
            prop_assert!(
                FULFILLMENT_STATUSES.iter().all(|t| !cur.can_transition_fulfillment(*t)),
                "fulfillment chain from {a:?} did not terminate"
            );
        }

        /// Invariant 4 (§1.3): `completed` only from `confirmed` with a settled payment and
        /// delivered/returned goods — never from `pending | canceled | on_hold`, never unpaid.
        #[test]
        fn prop_invariant_4_completion_gate(a in any_axes()) {
            if a.can_complete() {
                prop_assert_eq!(a.order_status, OrderStatus::Confirmed);
                prop_assert!(matches!(
                    a.payment_status,
                    PaymentStatus::Paid | PaymentStatus::PartiallyRefunded | PaymentStatus::Refunded
                ));
                prop_assert!(matches!(
                    a.fulfillment_status,
                    FulfillmentStatus::Delivered | FulfillmentStatus::Returned
                ));
            }
            if matches!(
                a.order_status,
                OrderStatus::Pending | OrderStatus::Canceled | OrderStatus::OnHold
            ) || is_unsettled(a.payment_status)
            {
                prop_assert!(!a.can_complete(), "{a:?}");
            }
        }

        /// Invariant 5 (§1.3): hold only from `pending | confirmed`; deterministic unhold target;
        /// and `hold` then `unhold` is an exact involution on every consistent holdable state.
        #[test]
        fn prop_invariant_5_hold_unhold_determinism_and_involution(a in any_axes()) {
            prop_assert_eq!(
                a.can_hold(),
                matches!(a.order_status, OrderStatus::Pending | OrderStatus::Confirmed)
            );
            let expected_unhold = match a.order_status {
                OrderStatus::OnHold if is_settled_or_authorized(a.payment_status) => {
                    Some(OrderStatus::Confirmed)
                }
                OrderStatus::OnHold => Some(OrderStatus::Pending),
                _ => None,
            };
            prop_assert_eq!(a.unhold_target_status(), expected_unhold);

            if a.can_hold() && is_consistent(a) {
                let held = a
                    .apply_admin_transition(Some(OrderStatus::OnHold), None)
                    .map_err(|e| TestCaseError::fail(format!("hold {a:?}: {e}")))?;
                prop_assert_eq!(held.order_status, OrderStatus::OnHold);
                prop_assert_eq!(held.payment_status, a.payment_status);
                prop_assert_eq!(held.fulfillment_status, a.fulfillment_status);
                let target = held
                    .unhold_target_status()
                    .ok_or_else(|| TestCaseError::fail("on_hold must have an unhold target"))?;
                let restored = held
                    .apply_admin_transition(Some(target), None)
                    .map_err(|e| TestCaseError::fail(format!("unhold {held:?}: {e}")))?;
                prop_assert_eq!(restored, a);
            }
        }

        /// `apply_admin_transition` never touches `payment_status`, never cancels or drafts, and
        /// only ever lands in states allowed by the pure predicates.
        #[test]
        fn prop_admin_transition_respects_predicates(
            a in any_axes(),
            target_os in proptest::option::of(select(ORDER_STATUSES.to_vec())),
            target_fs in proptest::option::of(select(FULFILLMENT_STATUSES.to_vec())),
        ) {
            if let Ok(next) = a.apply_admin_transition(target_os, target_fs) {
                prop_assert_eq!(next.payment_status, a.payment_status);
                if next.fulfillment_status != a.fulfillment_status {
                    prop_assert!(a.can_transition_fulfillment(next.fulfillment_status));
                }
                if next.order_status != a.order_status {
                    prop_assert!(!matches!(
                        next.order_status,
                        OrderStatus::Canceled | OrderStatus::Draft
                    ));
                }
            }
        }

        /// Random state-machine walk: from any consistent state, 1–25 operations never reach an
        /// unreachable or contradictory state (e.g. `canceled` + `shipped`, `pending` +
        /// `delivered`), terminal states stay terminal and fulfillment never regresses.
        #[test]
        fn prop_random_walk_never_reaches_contradictory_states(
            start in consistent_axes(),
            ops in proptest::collection::vec(any_op(), 1..=25),
        ) {
            let mut cur = start;
            for op in ops {
                let prev = cur;
                if let Some(next) = apply_op(cur, op) {
                    cur = next;
                }
                prop_assert!(is_consistent(cur), "{prev:?} --{op:?}--> {cur:?} is inconsistent");
                if matches!(
                    cur.order_status,
                    OrderStatus::Draft | OrderStatus::Pending | OrderStatus::Canceled
                ) {
                    prop_assert_eq!(cur.fulfillment_status, FulfillmentStatus::Unfulfilled);
                }
                if is_unsettled(cur.payment_status) {
                    prop_assert_eq!(cur.fulfillment_status, FulfillmentStatus::Unfulfilled);
                }
                for terminal in [OrderStatus::Canceled, OrderStatus::Completed] {
                    if prev.order_status == terminal {
                        prop_assert_eq!(cur.order_status, terminal, "{:?} --{:?}--> {:?}", prev, op, cur);
                    }
                }
                if prev.payment_status == PaymentStatus::Refunded {
                    prop_assert_eq!(cur.payment_status, PaymentStatus::Refunded);
                }
                prop_assert!(
                    fulfillment_rank(cur.fulfillment_status) >= fulfillment_rank(prev.fulfillment_status),
                    "{prev:?} --{op:?}--> {cur:?} regressed fulfillment"
                );
            }
        }
    }
}

#[cfg(test)]
mod snapshot_option_tests {
    use super::parse_snapshot_selected_options;

    #[test]
    fn parse_snapshot_selected_options_reads_valid_entries_and_skips_malformed() {
        let variant_snapshot = serde_json::json!({
            "parent_product_id": "01900000-0000-7000-8000-000000000001",
            "parent_sku": "KPG-HOODIE-CFG",
            "parent_name": "Hoodie Essentiel Kopang",
            "selected_options": [
                {
                    "attribute_code": "color",
                    "attribute_label": "Couleur",
                    "option_code": "noir",
                    "option_label": "Noir",
                    "swatch_type": "color",
                    "swatch_value": "#111111"
                },
                {"malformed": true},
                {
                    "attribute_code": "size",
                    "attribute_label": "Taille",
                    "option_code": "l",
                    "option_label": "L",
                    "swatch_type": "text",
                    "swatch_value": "L"
                }
            ]
        });
        let parsed = parse_snapshot_selected_options(&variant_snapshot);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].attribute_label, "Couleur");
        assert_eq!(parsed[0].option_label, "Noir");
        assert_eq!(parsed[1].attribute_label, "Taille");
        assert_eq!(parsed[1].option_label, "L");

        assert!(parse_snapshot_selected_options(&serde_json::json!({})).is_empty());
        assert!(
            parse_snapshot_selected_options(&serde_json::json!({"selected_options": "invalid"}))
                .is_empty()
        );
    }
}
