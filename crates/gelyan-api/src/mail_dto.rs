//! OpenAPI DTOs (`utoipa`) for the P1.3a transactional mail queue (Admin monitoring).

use gelyan_core::{EmailOutboxDetail, EmailOutboxListItem, EmailOutboxListResponse};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::dto::format_rfc3339;

/// Query parameters of `GET /api/admin/v1/mail/outbox`.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(default)]
pub struct AdminMailOutboxQuery {
    /// Filter by delivery status (`pending`, `in_progress`, `sent`, `failed`, `uncertain`).
    pub status: Option<String>,
    /// Filter by template id (`order_confirmation`, `invoice`, `shipment_tracking`, …).
    pub template: Option<String>,
    /// Free-text search on recipient email and message id.
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// One delivery-intent row as shown in the Admin queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AdminMailOutboxItemDto {
    pub id: Uuid,
    pub template_id: String,
    pub template_version: String,
    pub recipient_role: String,
    pub recipient_email: String,
    /// Delivery status: `pending` | `in_progress` | `sent` | `failed` | `uncertain`.
    pub status: String,
    pub attempts: i32,
    pub max_attempts: i32,
    pub failure_category: Option<String>,
    /// `capture` means the message was captured in-process (demo/dev): labelled simulated,
    /// never marked as externally sent.
    pub transport_code: Option<String>,
    pub message_id: String,
    /// Scrubbed short failure detail (no recipient, no credential).
    pub last_error: Option<String>,
    pub context_label: Option<String>,
    #[schema(value_type = String, format = DateTime)]
    pub handed_off_at: Option<String>,
    #[schema(value_type = String, format = DateTime)]
    pub run_at: String,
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
    pub payload: serde_json::Value,
    pub provider_message_id: Option<String>,
    pub last_error: Option<String>,
    #[schema(value_type = String, format = DateTime)]
    pub updated_at: String,
}

impl From<EmailOutboxListItem> for AdminMailOutboxItemDto {
    fn from(v: EmailOutboxListItem) -> Self {
        Self {
            id: v.id,
            template_id: v.template_id,
            template_version: v.template_version,
            recipient_role: v.recipient_role,
            recipient_email: v.recipient_email,
            status: v.status,
            attempts: v.attempts,
            max_attempts: v.max_attempts,
            failure_category: v.failure_category,
            transport_code: v.transport_code,
            message_id: v.message_id,
            last_error: v.last_error,
            context_label: v.context_label,
            handed_off_at: v.handed_off_at.map(|t: OffsetDateTime| format_rfc3339(t)),
            run_at: format_rfc3339(v.run_at),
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
            payload: v.payload,
            provider_message_id: v.provider_message_id,
            last_error: v.last_error,
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}
