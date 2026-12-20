//! OpenAPI DTOs (`utoipa`) for Admin Shipments, Invoices, Credit Memos & Refunds (P1.2a).
//!
//! Monetary amounts are ALWAYS serialized as exact decimal strings paired with server-formatted
//! `*_display` strings (`Money::display_for_locale_with_minor_units`).

use gelyan_core::{
    CreditMemoDetail, CreditMemoItemDetail, CreditMemoRefundSummary, CreditMemoSummary,
    InvoiceDetail, InvoiceItemDetail, InvoiceSummary, PaginatedCreditMemos, PaginatedInvoices,
    RefundMode, ShipmentDetail, ShipmentItemDetail, ShipmentStatus, ShipmentTrackDetail,
};
use gelyan_types::{CurrencyCode, Money, PaymentRefundStatus};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::dto::format_rfc3339;
use crate::labels_dto::{AdminLabelCapabilityDto, AdminLabelRecipientDto, AdminShipmentLabelDto};

const ADMIN_LOCALE: &str = "fr-FR";

fn fmt_money(amount: Decimal, currency: CurrencyCode, minor_units: u32) -> (String, String) {
    let m = Money::rounded(amount, currency, minor_units);
    (
        m.display_with_minor_units(minor_units),
        m.display_for_locale_with_minor_units(ADMIN_LOCALE, minor_units),
    )
}

// ============================================================================
// Shipments DTOs
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShipmentStatusDto {
    Created,
    Shipped,
    InTransit,
    Delivered,
    Returned,
    Canceled,
}

impl From<ShipmentStatus> for ShipmentStatusDto {
    fn from(s: ShipmentStatus) -> Self {
        match s {
            ShipmentStatus::Created => Self::Created,
            ShipmentStatus::Shipped => Self::Shipped,
            ShipmentStatus::InTransit => Self::InTransit,
            ShipmentStatus::Delivered => Self::Delivered,
            ShipmentStatus::Returned => Self::Returned,
            ShipmentStatus::Canceled => Self::Canceled,
        }
    }
}

impl From<ShipmentStatusDto> for ShipmentStatus {
    fn from(s: ShipmentStatusDto) -> Self {
        match s {
            ShipmentStatusDto::Created => Self::Created,
            ShipmentStatusDto::Shipped => Self::Shipped,
            ShipmentStatusDto::InTransit => Self::InTransit,
            ShipmentStatusDto::Delivered => Self::Delivered,
            ShipmentStatusDto::Returned => Self::Returned,
            ShipmentStatusDto::Canceled => Self::Canceled,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ShipmentItemInputDto {
    pub order_item_id: Uuid,
    /// Exact positive decimal quantity as string (e.g. `"2"`).
    pub qty: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ShipmentTrackInputDto {
    pub carrier_code: String,
    pub tracking_number: String,
    pub tracking_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminShipmentRequestDto {
    /// Omit to ship all remaining physical quantities on the order.
    pub items: Option<Vec<ShipmentItemInputDto>>,
    pub source_code: Option<String>,
    pub carrier_code: Option<String>,
    pub method_code: Option<String>,
    #[serde(default)]
    pub mark_as_shipped: bool,
    #[serde(default)]
    pub tracks: Vec<ShipmentTrackInputDto>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TransitionAdminShipmentRequestDto {
    pub status: ShipmentStatusDto,
    /// Optional RFC 3339 delivery timestamp (must not be in the future).
    pub delivered_at: Option<String>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminShipmentItemDto {
    pub id: Uuid,
    pub shipment_id: Uuid,
    pub order_item_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub qty: String,
}

impl From<ShipmentItemDetail> for AdminShipmentItemDto {
    fn from(i: ShipmentItemDetail) -> Self {
        Self {
            id: i.id,
            shipment_id: i.shipment_id,
            order_item_id: i.order_item_id,
            sku: i.sku,
            product_name: i.product_name,
            qty: i.qty.normalize().to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminShipmentTrackDto {
    pub id: Uuid,
    pub shipment_id: Uuid,
    pub carrier_code: String,
    pub tracking_number: String,
    pub tracking_url: Option<String>,
    /// Label that added this tracking row (P1.4h); `null` for a manually entered number.
    /// A label-generated row is removed only by voiding the label (P14H-014, P14H-022).
    pub source_label_id: Option<Uuid>,
    pub created_at: String,
}

impl From<ShipmentTrackDetail> for AdminShipmentTrackDto {
    fn from(t: ShipmentTrackDetail) -> Self {
        Self {
            id: t.id,
            shipment_id: t.shipment_id,
            carrier_code: t.carrier_code,
            tracking_number: t.tracking_number,
            tracking_url: t.tracking_url,
            source_label_id: t.source_label_id,
            created_at: format_rfc3339(t.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminShipmentDetailDto {
    pub id: Uuid,
    pub shipment_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub source_code: String,
    pub carrier_code: String,
    pub method_code: String,
    /// Frozen pick-up point, with the same typed projection as the order detail (P14B-029).
    /// `null` for home delivery and for historical shipments without a point.
    pub pickup_point_snapshot: Option<crate::dto::PickupPointSnapshotDto>,
    pub shipping_address_snapshot: JsonValue,
    pub status: ShipmentStatusDto,
    pub shipped_at: Option<String>,
    pub delivered_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub items: Vec<AdminShipmentItemDto>,
    pub tracks: Vec<AdminShipmentTrackDto>,
    /// Carrier labels of this shipment, newest first (P1.4h).
    pub labels: Vec<AdminShipmentLabelDto>,
    /// Label readiness and current-Admin permission for this shipment's carrier.
    pub label_capability: AdminLabelCapabilityDto,
    /// Recipient preview for the label dialog; masked server-side for roles without the
    /// customer-data permission.
    pub label_recipient: Option<AdminLabelRecipientDto>,
    /// Parcel weight suggested from the shipment items (0 when unknown).
    pub suggested_label_weight_grams: i64,
}

impl From<ShipmentDetail> for AdminShipmentDetailDto {
    fn from(s: ShipmentDetail) -> Self {
        Self {
            id: s.id,
            shipment_number: s.shipment_number,
            legal_entity_id: s.legal_entity_id,
            order_id: s.order_id,
            source_code: s.source_code,
            carrier_code: s.carrier_code,
            method_code: s.method_code,
            pickup_point_snapshot: s
                .pickup_point_snapshot
                .as_ref()
                .and_then(|v| gelyan_core::PickupPointSnapshot::from_json_value(v).ok())
                .map(Into::into),
            shipping_address_snapshot: s.shipping_address_snapshot,
            status: s.status.into(),
            shipped_at: s.shipped_at.map(format_rfc3339),
            delivered_at: s.delivered_at.map(format_rfc3339),
            created_at: format_rfc3339(s.created_at),
            updated_at: format_rfc3339(s.updated_at),
            items: s.items.into_iter().map(Into::into).collect(),
            tracks: s.tracks.into_iter().map(Into::into).collect(),
            labels: Vec::new(),
            label_capability: AdminLabelCapabilityDto {
                supported: false,
                ready: false,
                status: "not_supported".to_owned(),
                message: "Ce transporteur ne prend pas en charge les étiquettes.".to_owned(),
                format: None,
                credentials_present: false,
                sender_configured: false,
                product_code_configured: false,
                demo: false,
                supports_cancellation: false,
                can_generate: false,
                generate_blocked_reason: None,
            },
            label_recipient: None,
            suggested_label_weight_grams: 0,
        }
    }
}

impl AdminShipmentDetailDto {
    /// Enrich a shipment projection with its labels, label capability and recipient preview
    /// (`GET /orders/{id}/shipments`, P1.4h).
    #[must_use]
    pub fn with_labels(
        self,
        labels: Vec<AdminShipmentLabelDto>,
        label_capability: AdminLabelCapabilityDto,
        label_recipient: Option<AdminLabelRecipientDto>,
        suggested_label_weight_grams: i64,
    ) -> Self {
        Self {
            labels,
            label_capability,
            label_recipient,
            suggested_label_weight_grams,
            ..self
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderShipmentsResponseDto {
    pub items: Vec<AdminShipmentDetailDto>,
}

// ============================================================================
// Invoices DTOs
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct InvoiceItemInputDto {
    pub order_item_id: Uuid,
    pub qty: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CancelAdminOrderItemsRequestDto {
    pub items: Vec<InvoiceItemInputDto>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct IssueAdminInvoiceRequestDto {
    /// Omit to invoice all remaining uninvoiced quantities on the order.
    pub items: Option<Vec<InvoiceItemInputDto>>,
    pub include_shipping: Option<bool>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminInvoiceSummaryDto {
    pub id: Uuid,
    pub invoice_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub customer_name: String,
    pub customer_email: String,
    pub currency_code: String,
    pub grand_total: String,
    pub grand_total_display: String,
    pub pdf_ready: bool,
    pub e_invoice_status: String,
    pub issued_at: String,
}

impl From<InvoiceSummary> for AdminInvoiceSummaryDto {
    fn from(s: InvoiceSummary) -> Self {
        let (grand_total, grand_total_display) =
            fmt_money(s.grand_total, s.currency_code, s.currency_minor_units);
        Self {
            id: s.id,
            invoice_number: s.invoice_number,
            legal_entity_id: s.legal_entity_id,
            order_id: s.order_id,
            order_number: s.order_number,
            customer_name: s.customer_name,
            customer_email: s.customer_email,
            currency_code: s.currency_code.as_str().to_owned(),
            grand_total,
            grand_total_display,
            pdf_ready: s.pdf_ready,
            e_invoice_status: s.e_invoice_status,
            issued_at: format_rfc3339(s.issued_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminInvoiceListResponseDto {
    pub items: Vec<AdminInvoiceSummaryDto>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

impl From<PaginatedInvoices> for AdminInvoiceListResponseDto {
    fn from(p: PaginatedInvoices) -> Self {
        Self {
            items: p.items.into_iter().map(Into::into).collect(),
            total: p.total,
            page: p.page,
            per_page: p.per_page,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminInvoiceItemDto {
    pub id: Uuid,
    pub invoice_id: Uuid,
    pub order_item_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub qty: String,
    /// Quantity still eligible for a credit memo against this invoice line.
    pub qty_creditable: String,
    pub unit_price_excl_tax: String,
    pub unit_price_excl_tax_display: String,
    pub tax_rate: String,
    pub vat_category_code: String,
    pub row_tax_amount: String,
    pub row_tax_amount_display: String,
    pub row_discount_amount: String,
    pub row_discount_amount_display: String,
    pub row_total_excl_tax: String,
    pub row_total_excl_tax_display: String,
    pub row_total_incl_tax: String,
    pub row_total_incl_tax_display: String,
}

impl AdminInvoiceItemDto {
    fn from_detail(i: InvoiceItemDetail, currency: CurrencyCode, minor_units: u32) -> Self {
        let (unit_excl, unit_excl_d) = fmt_money(i.unit_price_excl_tax, currency, minor_units);
        let (tax, tax_d) = fmt_money(i.row_tax_amount, currency, minor_units);
        let (disc, disc_d) = fmt_money(i.row_discount_amount, currency, minor_units);
        let (tot_excl, tot_excl_d) = fmt_money(i.row_total_excl_tax, currency, minor_units);
        let (tot_incl, tot_incl_d) = fmt_money(i.row_total_incl_tax, currency, minor_units);
        Self {
            id: i.id,
            invoice_id: i.invoice_id,
            order_item_id: i.order_item_id,
            sku: i.sku,
            product_name: i.product_name,
            qty: i.qty.normalize().to_string(),
            qty_creditable: i.qty_creditable.normalize().to_string(),
            unit_price_excl_tax: unit_excl,
            unit_price_excl_tax_display: unit_excl_d,
            tax_rate: i.tax_rate.normalize().to_string(),
            vat_category_code: i.vat_category_code,
            row_tax_amount: tax,
            row_tax_amount_display: tax_d,
            row_discount_amount: disc,
            row_discount_amount_display: disc_d,
            row_total_excl_tax: tot_excl,
            row_total_excl_tax_display: tot_excl_d,
            row_total_incl_tax: tot_incl,
            row_total_incl_tax_display: tot_incl_d,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminInvoiceDetailDto {
    pub id: Uuid,
    pub invoice_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub currency_code: String,
    pub seller_snapshot: JsonValue,
    pub buyer_snapshot: JsonValue,
    pub tax_breakdown_snapshot: JsonValue,
    pub subtotal_excl_tax: String,
    pub subtotal_excl_tax_display: String,
    pub discount_amount: String,
    pub discount_amount_display: String,
    pub shipping_excl_tax: String,
    pub shipping_excl_tax_display: String,
    pub shipping_tax_amount: String,
    pub shipping_tax_amount_display: String,
    pub tax_amount: String,
    pub tax_amount_display: String,
    pub rounding_amount: String,
    pub rounding_amount_display: String,
    pub grand_total: String,
    pub grand_total_display: String,
    pub notes: Option<String>,
    pub pdf_ready: bool,
    pub pdf_sha256: Option<String>,
    pub e_invoice_status: String,
    pub e_invoice_external_id: Option<String>,
    pub retention_until: String,
    pub issued_at: String,
    pub items: Vec<AdminInvoiceItemDto>,
}

impl From<InvoiceDetail> for AdminInvoiceDetailDto {
    fn from(d: InvoiceDetail) -> Self {
        let cur = d.currency_code;
        let mu = d.currency_minor_units;
        let (sub, sub_d) = fmt_money(d.subtotal_excl_tax, cur, mu);
        let (disc, disc_d) = fmt_money(d.discount_amount, cur, mu);
        let (ship, ship_d) = fmt_money(d.shipping_excl_tax, cur, mu);
        let (ship_tax, ship_tax_d) = fmt_money(d.shipping_tax_amount, cur, mu);
        let (tax, tax_d) = fmt_money(d.tax_amount, cur, mu);
        let (rnd, rnd_d) = fmt_money(d.rounding_amount, cur, mu);
        let (grand, grand_d) = fmt_money(d.grand_total, cur, mu);
        Self {
            id: d.id,
            invoice_number: d.invoice_number,
            legal_entity_id: d.legal_entity_id,
            order_id: d.order_id,
            order_number: d.order_number,
            currency_code: cur.as_str().to_owned(),
            seller_snapshot: d.seller_snapshot,
            buyer_snapshot: d.buyer_snapshot,
            tax_breakdown_snapshot: d.tax_breakdown_snapshot,
            subtotal_excl_tax: sub,
            subtotal_excl_tax_display: sub_d,
            discount_amount: disc,
            discount_amount_display: disc_d,
            shipping_excl_tax: ship,
            shipping_excl_tax_display: ship_d,
            shipping_tax_amount: ship_tax,
            shipping_tax_amount_display: ship_tax_d,
            tax_amount: tax,
            tax_amount_display: tax_d,
            rounding_amount: rnd,
            rounding_amount_display: rnd_d,
            grand_total: grand,
            grand_total_display: grand_d,
            notes: d.notes,
            pdf_ready: d.pdf_ready,
            pdf_sha256: d.pdf_sha256,
            e_invoice_status: d.e_invoice_status,
            e_invoice_external_id: d.e_invoice_external_id,
            retention_until: format_rfc3339(d.retention_until),
            issued_at: format_rfc3339(d.issued_at),
            items: d
                .items
                .into_iter()
                .map(|i| AdminInvoiceItemDto::from_detail(i, cur, mu))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderInvoicesResponseDto {
    pub items: Vec<AdminInvoiceDetailDto>,
}

// ============================================================================
// Credit Memos & Refunds DTOs
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefundModeDto {
    Online,
    Offline,
}

impl From<RefundModeDto> for RefundMode {
    fn from(m: RefundModeDto) -> Self {
        match m {
            RefundModeDto::Online => Self::Online,
            RefundModeDto::Offline => Self::Offline,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreditMemoItemInputDto {
    pub order_item_id: Uuid,
    pub qty: String,
    #[serde(default)]
    pub return_to_stock: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreditMemoAdjustmentInputDto {
    /// Positive (goodwill) or negative (retained fee) excl-tax amount as decimal string.
    pub amount_excl_tax: String,
    pub label: String,
    pub tax_class_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminCreditMemoRequestDto {
    /// Approved withdrawal case this credit settles, if applicable.
    pub withdrawal_id: Option<Uuid>,
    pub invoice_id: Uuid,
    #[serde(default)]
    pub items: Vec<CreditMemoItemInputDto>,
    /// Shipping refund excl. tax as decimal string (default `"0"`).
    pub shipping_refund_excl_tax: Option<String>,
    pub adjustment: Option<CreditMemoAdjustmentInputDto>,
    pub refund_mode: RefundModeDto,
    #[serde(default)]
    pub mark_offline_settled: bool,
    pub bank_reference: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ConfirmPaymentRefundRequestDto {
    pub bank_reference: Option<String>,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCreditMemoRefundDto {
    pub id: Uuid,
    pub order_payment_id: Uuid,
    pub provider_code: String,
    pub provider_refund_id: Option<String>,
    pub refund_mode: String,
    pub status: PaymentRefundStatus,
    pub amount: String,
    pub amount_display: String,
    pub currency_code: String,
    pub created_at: String,
    pub updated_at: String,
}

impl AdminCreditMemoRefundDto {
    pub(crate) fn from_summary(s: CreditMemoRefundSummary, minor_units: u32) -> Self {
        let (amount, amount_display) = fmt_money(s.amount, s.currency_code, minor_units);
        Self {
            id: s.id,
            order_payment_id: s.order_payment_id,
            provider_code: s.provider_code,
            provider_refund_id: s.provider_refund_id,
            refund_mode: s.refund_mode,
            status: s.status,
            amount,
            amount_display,
            currency_code: s.currency_code.as_str().to_owned(),
            created_at: format_rfc3339(s.created_at),
            updated_at: format_rfc3339(s.updated_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCreditMemoItemDto {
    pub id: Uuid,
    pub credit_memo_id: Uuid,
    pub order_item_id: Uuid,
    pub sku: String,
    pub product_name: String,
    pub qty: String,
    pub unit_price_excl_tax: String,
    pub unit_price_excl_tax_display: String,
    pub tax_rate: String,
    pub vat_category_code: String,
    pub row_tax_amount: String,
    pub row_tax_amount_display: String,
    pub row_discount_amount: String,
    pub row_discount_amount_display: String,
    pub row_total_excl_tax: String,
    pub row_total_excl_tax_display: String,
    pub row_total_incl_tax: String,
    pub row_total_incl_tax_display: String,
    pub returned_to_stock: bool,
}

impl AdminCreditMemoItemDto {
    fn from_detail(i: CreditMemoItemDetail, currency: CurrencyCode, minor_units: u32) -> Self {
        let (unit_excl, unit_excl_d) = fmt_money(i.unit_price_excl_tax, currency, minor_units);
        let (tax, tax_d) = fmt_money(i.row_tax_amount, currency, minor_units);
        let (disc, disc_d) = fmt_money(i.row_discount_amount, currency, minor_units);
        let (tot_excl, tot_excl_d) = fmt_money(i.row_total_excl_tax, currency, minor_units);
        let (tot_incl, tot_incl_d) = fmt_money(i.row_total_incl_tax, currency, minor_units);
        Self {
            id: i.id,
            credit_memo_id: i.credit_memo_id,
            order_item_id: i.order_item_id,
            sku: i.sku,
            product_name: i.product_name,
            qty: i.qty.normalize().to_string(),
            unit_price_excl_tax: unit_excl,
            unit_price_excl_tax_display: unit_excl_d,
            tax_rate: i.tax_rate.normalize().to_string(),
            vat_category_code: i.vat_category_code,
            row_tax_amount: tax,
            row_tax_amount_display: tax_d,
            row_discount_amount: disc,
            row_discount_amount_display: disc_d,
            row_total_excl_tax: tot_excl,
            row_total_excl_tax_display: tot_excl_d,
            row_total_incl_tax: tot_incl,
            row_total_incl_tax_display: tot_incl_d,
            returned_to_stock: i.returned_to_stock,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCreditMemoSummaryDto {
    pub id: Uuid,
    pub credit_memo_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub invoice_id: Uuid,
    pub invoice_number: String,
    pub customer_name: String,
    pub customer_email: String,
    pub currency_code: String,
    pub grand_total: String,
    pub grand_total_display: String,
    pub pdf_ready: bool,
    pub refund_status: Option<PaymentRefundStatus>,
    pub issued_at: String,
}

impl From<CreditMemoSummary> for AdminCreditMemoSummaryDto {
    fn from(s: CreditMemoSummary) -> Self {
        let (grand, grand_d) = fmt_money(s.grand_total, s.currency_code, s.currency_minor_units);
        Self {
            id: s.id,
            credit_memo_number: s.credit_memo_number,
            legal_entity_id: s.legal_entity_id,
            order_id: s.order_id,
            order_number: s.order_number,
            invoice_id: s.invoice_id,
            invoice_number: s.invoice_number,
            customer_name: s.customer_name,
            customer_email: s.customer_email,
            currency_code: s.currency_code.as_str().to_owned(),
            grand_total: grand,
            grand_total_display: grand_d,
            pdf_ready: s.pdf_ready,
            refund_status: s.refund_status,
            issued_at: format_rfc3339(s.issued_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCreditMemoListResponseDto {
    pub items: Vec<AdminCreditMemoSummaryDto>,
    pub total: i64,
    pub page: i64,
    pub per_page: i64,
}

impl From<PaginatedCreditMemos> for AdminCreditMemoListResponseDto {
    fn from(p: PaginatedCreditMemos) -> Self {
        Self {
            items: p.items.into_iter().map(Into::into).collect(),
            total: p.total,
            page: p.page,
            per_page: p.per_page,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCreditMemoDetailDto {
    pub id: Uuid,
    pub credit_memo_number: String,
    pub legal_entity_id: Uuid,
    pub order_id: Uuid,
    pub order_number: String,
    pub invoice_id: Uuid,
    pub invoice_number: String,
    pub currency_code: String,
    pub seller_snapshot: JsonValue,
    pub buyer_snapshot: JsonValue,
    pub tax_breakdown_snapshot: JsonValue,
    pub subtotal_excl_tax: String,
    pub subtotal_excl_tax_display: String,
    pub discount_amount: String,
    pub discount_amount_display: String,
    pub shipping_excl_tax: String,
    pub shipping_excl_tax_display: String,
    pub shipping_tax_amount: String,
    pub shipping_tax_amount_display: String,
    pub adjustment_amount: String,
    pub adjustment_amount_display: String,
    pub adjustment_tax_amount: String,
    pub adjustment_tax_amount_display: String,
    pub adjustment_tax_rate: String,
    pub adjustment_vat_category_code: String,
    pub adjustment_label: Option<String>,
    pub reason: Option<String>,
    pub tax_amount: String,
    pub tax_amount_display: String,
    pub grand_total: String,
    pub grand_total_display: String,
    pub pdf_ready: bool,
    pub pdf_sha256: Option<String>,
    pub e_invoice_status: String,
    pub e_invoice_external_id: Option<String>,
    pub retention_until: String,
    pub issued_at: String,
    pub items: Vec<AdminCreditMemoItemDto>,
    pub refund: Option<AdminCreditMemoRefundDto>,
}

impl From<CreditMemoDetail> for AdminCreditMemoDetailDto {
    fn from(d: CreditMemoDetail) -> Self {
        let cur = d.currency_code;
        let mu = d.currency_minor_units;
        let (sub, sub_d) = fmt_money(d.subtotal_excl_tax, cur, mu);
        let (disc, disc_d) = fmt_money(d.discount_amount, cur, mu);
        let (ship, ship_d) = fmt_money(d.shipping_excl_tax, cur, mu);
        let (ship_tax, ship_tax_d) = fmt_money(d.shipping_tax_amount, cur, mu);
        let (adj, adj_d) = fmt_money(d.adjustment_amount, cur, mu);
        let (adj_tax, adj_tax_d) = fmt_money(d.adjustment_tax_amount, cur, mu);
        let (tax, tax_d) = fmt_money(d.tax_amount, cur, mu);
        let (grand, grand_d) = fmt_money(d.grand_total, cur, mu);
        Self {
            id: d.id,
            credit_memo_number: d.credit_memo_number,
            legal_entity_id: d.legal_entity_id,
            order_id: d.order_id,
            order_number: d.order_number,
            invoice_id: d.invoice_id,
            invoice_number: d.invoice_number,
            currency_code: cur.as_str().to_owned(),
            seller_snapshot: d.seller_snapshot,
            buyer_snapshot: d.buyer_snapshot,
            tax_breakdown_snapshot: d.tax_breakdown_snapshot,
            subtotal_excl_tax: sub,
            subtotal_excl_tax_display: sub_d,
            discount_amount: disc,
            discount_amount_display: disc_d,
            shipping_excl_tax: ship,
            shipping_excl_tax_display: ship_d,
            shipping_tax_amount: ship_tax,
            shipping_tax_amount_display: ship_tax_d,
            adjustment_amount: adj,
            adjustment_amount_display: adj_d,
            adjustment_tax_amount: adj_tax,
            adjustment_tax_amount_display: adj_tax_d,
            adjustment_tax_rate: d.adjustment_tax_rate.normalize().to_string(),
            adjustment_vat_category_code: d.adjustment_vat_category_code,
            adjustment_label: d.adjustment_label,
            reason: d.reason,
            tax_amount: tax,
            tax_amount_display: tax_d,
            grand_total: grand,
            grand_total_display: grand_d,
            pdf_ready: d.pdf_ready,
            pdf_sha256: d.pdf_sha256,
            e_invoice_status: d.e_invoice_status,
            e_invoice_external_id: d.e_invoice_external_id,
            retention_until: format_rfc3339(d.retention_until),
            issued_at: format_rfc3339(d.issued_at),
            items: d
                .items
                .into_iter()
                .map(|i| AdminCreditMemoItemDto::from_detail(i, cur, mu))
                .collect(),
            refund: d
                .refund
                .map(|r| AdminCreditMemoRefundDto::from_summary(r, mu)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderCreditMemosResponseDto {
    pub items: Vec<AdminCreditMemoDetailDto>,
}
