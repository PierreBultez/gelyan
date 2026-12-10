use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Orthogonal Axis A — Commercial / administrative order lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    Draft,
    Pending,
    Confirmed,
    OnHold,
    Completed,
    Canceled,
}

impl OrderStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Pending => "pending",
            Self::Confirmed => "confirmed",
            Self::OnHold => "on_hold",
            Self::Completed => "completed",
            Self::Canceled => "canceled",
        }
    }
}

impl fmt::Display for OrderStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OrderStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "draft" => Ok(Self::Draft),
            "pending" => Ok(Self::Pending),
            "confirmed" => Ok(Self::Confirmed),
            "on_hold" => Ok(Self::OnHold),
            "completed" => Ok(Self::Completed),
            "canceled" => Ok(Self::Canceled),
            other => Err(format!("unknown order_status '{other}'")),
        }
    }
}

/// Orthogonal Axis B — Financial settlement lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaymentStatus {
    Unpaid,
    Pending,
    Authorized,
    Paid,
    PartiallyRefunded,
    Refunded,
    Failed,
}

impl PaymentStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unpaid => "unpaid",
            Self::Pending => "pending",
            Self::Authorized => "authorized",
            Self::Paid => "paid",
            Self::PartiallyRefunded => "partially_refunded",
            Self::Refunded => "refunded",
            Self::Failed => "failed",
        }
    }
}

impl fmt::Display for PaymentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PaymentStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "unpaid" => Ok(Self::Unpaid),
            "pending" => Ok(Self::Pending),
            "authorized" => Ok(Self::Authorized),
            "paid" => Ok(Self::Paid),
            "partially_refunded" => Ok(Self::PartiallyRefunded),
            "refunded" => Ok(Self::Refunded),
            "failed" => Ok(Self::Failed),
            other => Err(format!("unknown payment_status '{other}'")),
        }
    }
}

/// Orthogonal Axis C — Physical fulfillment lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FulfillmentStatus {
    Unfulfilled,
    PartiallyShipped,
    Shipped,
    Delivered,
    Returned,
}

impl FulfillmentStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unfulfilled => "unfulfilled",
            Self::PartiallyShipped => "partially_shipped",
            Self::Shipped => "shipped",
            Self::Delivered => "delivered",
            Self::Returned => "returned",
        }
    }
}

impl fmt::Display for FulfillmentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for FulfillmentStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "unfulfilled" => Ok(Self::Unfulfilled),
            "partially_shipped" => Ok(Self::PartiallyShipped),
            "shipped" => Ok(Self::Shipped),
            "delivered" => Ok(Self::Delivered),
            "returned" => Ok(Self::Returned),
            other => Err(format!("unknown fulfillment_status '{other}'")),
        }
    }
}

/// Settlement status of a row in `payment_refunds`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaymentRefundStatus {
    Pending,
    Succeeded,
    Failed,
}

impl PaymentRefundStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, crate::GelyanError> {
        match raw {
            "pending" => Ok(Self::Pending),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            _ => Err(crate::GelyanError::Internal {
                message: format!("unknown payment_refunds status '{raw}'"),
            }),
        }
    }
}

/// Individual payment attempt status in `order_payments`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrderPaymentStatus {
    Pending,
    Authorized,
    Captured,
    PartiallyRefunded,
    Refunded,
    Failed,
    Voided,
}

impl OrderPaymentStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Authorized => "authorized",
            Self::Captured => "captured",
            Self::PartiallyRefunded => "partially_refunded",
            Self::Refunded => "refunded",
            Self::Failed => "failed",
            Self::Voided => "voided",
        }
    }
}

impl FromStr for OrderPaymentStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "authorized" => Ok(Self::Authorized),
            "captured" => Ok(Self::Captured),
            "partially_refunded" => Ok(Self::PartiallyRefunded),
            "refunded" => Ok(Self::Refunded),
            "failed" => Ok(Self::Failed),
            "voided" => Ok(Self::Voided),
            other => Err(format!("unknown order_payment status '{other}'")),
        }
    }
}

/// Server-computed next merchant action derived from order, payment, refund, and fulfillment state
/// (`docs/design/gelyan-admin/README.md §5.2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrderNextAction {
    /// Open payment anomaly alert or `payment_refunds` entry in `pending`/`failed` (highest priority).
    ReviewRefund,
    /// Unpaid non-canceled order whose open payment attempt is a Bank Transfer awaiting confirmation.
    ConfirmBankTransfer,
    /// Order is administratively `on_hold` and awaits review / release.
    ResumeOnHold,
    /// Order is confirmed & paid but still has uninvoiced quantities (manual or partial invoicing).
    IssueInvoice,
    /// Order is paid and still has unshipped physical quantities.
    PrepareShipment,
    /// Order satisfies completion transitions (`confirmed` + paid/refunded + shipped/delivered/returned).
    Complete,
    /// No merchant decision is currently required.
    None,
}

impl OrderNextAction {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReviewRefund => "review_refund",
            Self::ConfirmBankTransfer => "confirm_bank_transfer",
            Self::ResumeOnHold => "resume_on_hold",
            Self::IssueInvoice => "issue_invoice",
            Self::PrepareShipment => "prepare_shipment",
            Self::Complete => "complete",
            Self::None => "none",
        }
    }

    /// Returns `true` when this action belongs to the shared `needs_action` merchant queue
    /// (dashboard « À traiter », `/orders?view=needs_action`, and sidebar badge).
    #[must_use]
    pub const fn needs_action(self) -> bool {
        matches!(
            self,
            Self::ReviewRefund
                | Self::ConfirmBankTransfer
                | Self::ResumeOnHold
                | Self::IssueInvoice
                | Self::PrepareShipment
                | Self::Complete
        )
    }
}

impl fmt::Display for OrderNextAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for OrderNextAction {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "review_refund" => Ok(Self::ReviewRefund),
            "confirm_bank_transfer" => Ok(Self::ConfirmBankTransfer),
            "resume_on_hold" => Ok(Self::ResumeOnHold),
            "issue_invoice" => Ok(Self::IssueInvoice),
            "prepare_shipment" => Ok(Self::PrepareShipment),
            "complete" => Ok(Self::Complete),
            "none" => Ok(Self::None),
            other => Err(format!("unknown order next_action '{other}'")),
        }
    }
}

/// EN 16931 / UNCL5305 VAT category codes used by Gelyan.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
pub enum VatCategoryCode {
    /// Exempt from tax (e.g. French Art. 293 B CGI or Art. 261 CGI).
    E,
    /// Free export item, tax not charged (DOM, COM, non-EU exports, excluded postal zones).
    G,
    /// Intra-community supply of goods (validated intra-EU B2B reverse charge).
    K,
    /// Standard, intermediate, reduced, or super-reduced taxable rate.
    S,
    /// Zero-rated taxable goods (non-exempt, input VAT deductible).
    Z,
}

impl VatCategoryCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::E => "E",
            Self::G => "G",
            Self::K => "K",
            Self::S => "S",
            Self::Z => "Z",
        }
    }
}

impl fmt::Display for VatCategoryCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured postal address used for billing and shipping snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Address {
    pub first_name: String,
    pub last_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    pub street_line1: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street_line2: Option<String>,
    pub city: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    pub postcode: String,
    /// ISO 3166-1 alpha-2 country code (e.g. `FR`, `BE`, `DE`, `GP`).
    #[schema(example = "FR", min_length = 2, max_length = 2)]
    pub country_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
}
