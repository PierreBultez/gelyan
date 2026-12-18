//! OpenAPI DTOs (`utoipa`) for the P1.3a transactional mail queue (Admin monitoring).

use gelyan_core::mail::EmailContext;
use gelyan_core::mail::kulamail::delivery::DecisionBasis;
use gelyan_core::{EmailOutboxDetail, EmailOutboxListItem, EmailOutboxListResponse, MailHealth};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::dto::format_rfc3339;

/// Query parameters of `GET /api/admin/v1/mail/outbox`.
///
/// There is deliberately no free-text parameter: a search term may be a customer address, so
/// it is only accepted in the body of `POST /api/admin/v1/mail/outbox/search` (never in a URL,
/// a log line or the browser history).
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(default, deny_unknown_fields)]
pub struct AdminMailOutboxQuery {
    /// Filter by delivery status (`pending`, `in_progress`, `sending`, `sent`, `failed`,
    /// `uncertain`).
    pub status: Option<String>,
    /// Filter by template id (`order_confirmation`, `invoice`, `shipment_tracking`, …).
    pub template: Option<String>,
    /// Filter by store.
    pub store_id: Option<Uuid>,
    /// Filter by order.
    pub order_id: Option<Uuid>,
    /// Filter by the state shown to the operator (`waiting`, `accepted`, `delivered`, …).
    pub state: Option<String>,
    /// Only the messages that wait for an operator decision.
    pub attention: bool,
    /// Page size (1–100, default 25).
    pub limit: Option<i64>,
    /// Rows to skip (≥ 0).
    pub offset: Option<i64>,
}

/// Body of `POST /api/admin/v1/mail/outbox/search`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AdminMailOutboxSearchRequest {
    pub status: Option<String>,
    pub template: Option<String>,
    pub store_id: Option<Uuid>,
    pub order_id: Option<Uuid>,
    pub state: Option<String>,
    pub attention: bool,
    /// Recipient address, message id or order/invoice/shipment number (≤ 100 characters).
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// Body of `POST /api/admin/v1/mail/outbox/{id}/retry`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AdminMailRetryRequest {
    /// Required (`true`) when the intent is « à vérifier » and the effective relay changed
    /// since the uncertain attempt: the operator explicitly accepts that the new relay may
    /// deliver a duplicate (no transport-side deduplication across relays).
    pub accept_relay_change: bool,
    /// Confirmation listed in `actions.required_basis`, when one is required.
    pub basis: Option<AdminMailDecisionBasisDto>,
}

/// Fact an operator established before deciding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdminMailDecisionBasisDto {
    /// The earlier request was never received by the provider.
    NotReceivedByProvider,
    /// The provider shows that the message was sent.
    ConfirmedAtProvider,
    /// The customer was informed another way.
    HandledOtherwise,
}

impl From<AdminMailDecisionBasisDto> for DecisionBasis {
    fn from(v: AdminMailDecisionBasisDto) -> Self {
        match v {
            AdminMailDecisionBasisDto::NotReceivedByProvider => Self::NotReceivedByProvider,
            AdminMailDecisionBasisDto::ConfirmedAtProvider => Self::ConfirmedAtProvider,
            AdminMailDecisionBasisDto::HandledOtherwise => Self::HandledOtherwise,
        }
    }
}

impl From<DecisionBasis> for AdminMailDecisionBasisDto {
    fn from(v: DecisionBasis) -> Self {
        match v {
            DecisionBasis::NotReceivedByProvider => Self::NotReceivedByProvider,
            DecisionBasis::ConfirmedAtProvider => Self::ConfirmedAtProvider,
            DecisionBasis::HandledOtherwise => Self::HandledOtherwise,
        }
    }
}

/// One dated fact about a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AdminMailFactDto {
    /// `gelyan` | `provider` | `operator`.
    pub source: String,
    pub code: String,
    /// Fixed reason, failure code, decision basis or handoff channel.
    pub detail: Option<String>,
    pub actor_name: Option<String>,
    #[schema(value_type = String, format = DateTime)]
    pub at: String,
}

/// What an operator may do now with a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AdminMailActionsDto {
    pub can_retry: bool,
    pub required_basis: Option<AdminMailDecisionBasisDto>,
    /// Reasons accepted by the close operation. Empty when there is nothing to close.
    pub close_bases: Vec<AdminMailDecisionBasisDto>,
    /// A status lookup is possible from Gelyan.
    pub can_check: bool,
    /// No full-access key: check this message in the KulaMail interface.
    pub check_at_provider: bool,
}

/// Business record an intent belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AdminMailContextDto {
    /// `order` | `invoice` | `shipment` | `withdrawal` | `contact`.
    pub kind: String,
    /// Order, invoice or shipment number.
    pub reference: Option<String>,
    pub order_id: Option<Uuid>,
    pub withdrawal_id: Option<Uuid>,
}

/// One delivery-intent row as shown in the Admin queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AdminMailOutboxItemDto {
    pub id: Uuid,
    pub store_id: Uuid,
    pub template_id: String,
    pub template_version: String,
    /// `order_contact` | `declared_guest` | `account_holder`.
    pub recipient_role: String,
    /// Absent once the private copy is erased or the order anonymized.
    pub recipient_email: Option<String>,
    /// `pending` | `in_progress` | `sending` | `sent` | `failed` | `uncertain`.
    pub status: String,
    /// Real handoff attempts in the current budget.
    pub attempts: i32,
    pub max_attempts: i32,
    /// `transient` | `permanent` | `uncertain`.
    pub failure_category: Option<String>,
    /// Bounded failure code (`smtp_rejected`, `entitlement_revoked`, …): never free text.
    pub failure_code: Option<String>,
    pub smtp_reply_code: Option<i32>,
    /// `capture` = captured in-process (demo/dev), shown as « simulé ».
    pub transport_code: Option<String>,
    pub message_id: String,
    pub context: AdminMailContextDto,
    /// Start of the last handoff attempt.
    #[schema(value_type = Option<String>, format = DateTime)]
    pub last_attempt_at: Option<String>,
    /// Transport acceptance (status `sent` only).
    #[schema(value_type = Option<String>, format = DateTime)]
    pub accepted_at: Option<String>,
    /// Next scheduled try (status `pending` only).
    #[schema(value_type = Option<String>, format = DateTime)]
    pub next_attempt_at: Option<String>,
    /// A retry requires `accept_relay_change: true`.
    pub requires_relay_decision: bool,
    /// Combined state: `waiting` | `sending` | `relayed` | `captured` | `accepted` | `sent` |
    /// `delayed` | `delivered` | `bounced` | `complained` | `blocked` | `cancelled` | `failed` |
    /// `to_check`. `relayed` is all an SMTP relay can prove.
    pub state: String,
    /// `transient` | `permanent` | `blocked`, for a message refused after acceptance.
    pub state_reason: Option<String>,
    #[schema(value_type = String, format = DateTime)]
    pub state_at: String,
    /// Accepted by the provider over an hour ago, with no outcome since.
    pub unconfirmed: bool,
    /// Sent through a KulaMail test space: the outcome is simulated.
    pub simulated: bool,
    /// Waits for an operator decision.
    pub needs_attention: bool,
    #[schema(value_type = String, format = DateTime)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AdminMailOutboxListResponseDto {
    pub items: Vec<AdminMailOutboxItemDto>,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AdminMailOutboxDetailDto {
    pub item: AdminMailOutboxItemDto,
    pub idempotency_key: String,
    pub provider_message_id: Option<String>,
    /// Non-secret identity of the relay used by the last attempt.
    pub relay_id: Option<String>,
    /// KulaMail space of the last request.
    pub provider_space: Option<String>,
    pub provider_test_mode: bool,
    #[schema(value_type = Option<String>, format = DateTime)]
    pub last_checked_at: Option<String>,
    /// `found`, `no_match`, `several_matches` or a fixed failure code.
    pub last_check_code: Option<String>,
    pub timeline: Vec<AdminMailFactDto>,
    pub actions: AdminMailActionsDto,
    /// Opaque version of the displayed state, to send back with a close decision.
    pub revision: String,
    #[schema(value_type = String, format = DateTime)]
    pub updated_at: String,
}

/// Operator indicator of transactional mail delivery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AdminMailHealthDto {
    /// `ok` | `degraded` | `outage`.
    pub status: String,
    /// Same values for the sending alone, whatever decisions are waiting.
    pub sending: String,
    pub failed_count: i64,
    pub uncertain_count: i64,
    pub due_count: i64,
    pub outstanding_receipts: i64,
    pub oldest_receipt_seconds: Option<i64>,
    pub oldest_due_seconds: Option<i64>,
    pub recent_transport_failures: i64,
    /// Accepted by the provider, then refused, blocked or reported as unwanted.
    pub rejected_count: i64,
    /// Withdrawal receipts without a confirmed outcome more than an hour after acceptance.
    pub unconfirmed_receipts: i64,
    #[schema(value_type = String, format = DateTime)]
    pub checked_at: String,
}

impl From<EmailContext> for AdminMailContextDto {
    fn from(v: EmailContext) -> Self {
        Self {
            kind: v.kind,
            reference: v.reference,
            order_id: v.order_id,
            withdrawal_id: v.withdrawal_id,
        }
    }
}

impl From<EmailOutboxListItem> for AdminMailOutboxItemDto {
    fn from(v: EmailOutboxListItem) -> Self {
        Self {
            id: v.id,
            store_id: v.store_id,
            template_id: v.template_id,
            template_version: v.template_version,
            recipient_role: v.recipient_role,
            recipient_email: v.recipient_email,
            status: v.status,
            attempts: v.attempts,
            max_attempts: v.max_attempts,
            failure_category: v.failure_category,
            failure_code: v.failure_code,
            smtp_reply_code: v.smtp_reply_code,
            transport_code: v.transport_code,
            message_id: v.message_id,
            context: v.context.into(),
            last_attempt_at: v.last_attempt_at.map(format_rfc3339),
            accepted_at: v.accepted_at.map(format_rfc3339),
            next_attempt_at: v.next_attempt_at.map(format_rfc3339),
            requires_relay_decision: v.requires_relay_decision,
            state: v.state,
            state_reason: v.state_reason,
            state_at: format_rfc3339(v.state_at),
            unconfirmed: v.unconfirmed,
            simulated: v.simulated,
            needs_attention: v.needs_attention,
            created_at: format_rfc3339(v.created_at),
        }
    }
}

impl From<EmailOutboxListResponse> for AdminMailOutboxListResponseDto {
    fn from(v: EmailOutboxListResponse) -> Self {
        Self {
            items: v.items.into_iter().map(Into::into).collect(),
            total: v.total,
        }
    }
}

impl From<EmailOutboxDetail> for AdminMailOutboxDetailDto {
    fn from(v: EmailOutboxDetail) -> Self {
        Self {
            item: v.item.into(),
            idempotency_key: v.idempotency_key,
            provider_message_id: v.provider_message_id,
            relay_id: v.relay_id,
            provider_space: v.provider_space,
            provider_test_mode: v.provider_test_mode,
            last_checked_at: v.last_checked_at.map(format_rfc3339),
            last_check_code: v.last_check_code,
            timeline: v
                .timeline
                .into_iter()
                .map(|fact| AdminMailFactDto {
                    source: fact.source,
                    code: fact.code,
                    detail: fact.detail,
                    actor_name: fact.actor_name,
                    at: format_rfc3339(fact.at),
                })
                .collect(),
            actions: AdminMailActionsDto {
                can_retry: v.actions.can_retry,
                required_basis: v.actions.required_basis.map(Into::into),
                close_bases: v.actions.close_bases.into_iter().map(Into::into).collect(),
                can_check: v.actions.can_check,
                check_at_provider: v.actions.check_at_provider,
            },
            revision: v.revision,
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

impl From<MailHealth> for AdminMailHealthDto {
    fn from(v: MailHealth) -> Self {
        Self {
            status: v.status.as_str().to_owned(),
            sending: v.sending.as_str().to_owned(),
            failed_count: v.failed_count,
            uncertain_count: v.uncertain_count,
            due_count: v.due_count,
            outstanding_receipts: v.outstanding_receipts,
            oldest_receipt_seconds: v.oldest_receipt_seconds,
            oldest_due_seconds: v.oldest_due_seconds,
            recent_transport_failures: v.recent_transport_failures,
            rejected_count: v.rejected_count,
            unconfirmed_receipts: v.unconfirmed_receipts,
            checked_at: format_rfc3339(v.checked_at),
        }
    }
}
