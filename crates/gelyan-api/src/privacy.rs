//! P1.3c data subject rights: storefront filing, capability links and the privacy handler
//! console (`/api/admin/v1/privacy/*`).
//!
//! Capability tokens travel in request BODIES (never in a URL), every response is
//! `Cache-Control: no-store` with `Referrer-Policy: no-referrer`, and Admin actions require a
//! dedicated privacy grant checked in SQL for the request's channel.

use axum::{
    Json,
    extract::State,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use gelyan_core::privacy::{
    self, Acknowledgement, PrivacyRequestInput, disposal, export,
    handling::{self, Handler},
};
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    ApiError, AppState,
    admin_invoicing::FacturxPdfBody,
    error::{AdminJson, AdminPath, AdminQuery},
    security::AuthenticatedAdmin,
};

// ---------------------------------------------------------------------------
// Storefront
// ---------------------------------------------------------------------------

/// A data subject right (GDPR Arts. 15, 20 and 17).
#[derive(Clone, Copy, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyRightDto {
    Access,
    Portability,
    Erasure,
}

impl From<PrivacyRightDto> for privacy::PrivacyRight {
    fn from(r: PrivacyRightDto) -> Self {
        match r {
            PrivacyRightDto::Access => Self::Access,
            PrivacyRightDto::Portability => Self::Portability,
            PrivacyRightDto::Erasure => Self::Erasure,
        }
    }
}

#[derive(Clone, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyRequestDto {
    #[schema(min_items = 1, max_items = 3)]
    pub rights: Vec<PrivacyRightDto>,
    #[schema(max_length = 100)]
    pub given_name: String,
    #[schema(max_length = 100)]
    pub family_name: String,
    /// The address that receives the verification link and the answer.
    #[schema(format = Email, max_length = 254)]
    pub reply_email: String,
    /// Optional order numbers that help identify guest orders.
    #[schema(max_length = 500)]
    pub order_references: Option<String>,
    #[schema(max_length = 2000)]
    pub details: Option<String>,
}

impl From<PrivacyRequestDto> for PrivacyRequestInput {
    fn from(dto: PrivacyRequestDto) -> Self {
        Self {
            rights: dto.rights.into_iter().map(Into::into).collect(),
            given_name: dto.given_name,
            family_name: dto.family_name,
            reply_email: dto.reply_email,
            order_references: dto.order_references,
            details: dto.details,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyAcknowledgementDto {
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub received_at: OffsetDateTime,
    pub received_at_display: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub response_due_at: OffsetDateTime,
    pub response_due_display: String,
    pub verification_minutes: i64,
}

impl From<Acknowledgement> for PrivacyAcknowledgementDto {
    fn from(a: Acknowledgement) -> Self {
        Self {
            received_at: a.received_at,
            received_at_display: a.received_at_display,
            response_due_at: a.response_due_at,
            response_due_display: a.response_due_display,
            verification_minutes: a.verification_minutes,
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyCapabilityDto {
    /// The token from the link's fragment (never sent in a URL).
    #[schema(max_length = 200)]
    pub token: String,
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyVerificationResultDto {
    /// `verified`.
    pub status: String,
}

fn token_of(dto: &PrivacyCapabilityDto) -> Result<&str, ApiError> {
    let token = dto.token.trim();
    if token.is_empty() || token.len() > 200 {
        return Err(ApiError::from(GelyanError::Conflict {
            code: "privacy_link_unavailable".to_owned(),
            message: "this link is no longer valid; file a new request or ask for a new link"
                .to_owned(),
        }));
    }
    Ok(token)
}

#[utoipa::path(
    post, path = "/api/store/v1/privacy/requests", operation_id = "submitPrivacyRequest", tag = "storefront",
    request_body = PrivacyRequestDto,
    responses(
        (status = 202, description = "Request received; the same answer whatever exists", body = PrivacyAcknowledgementDto),
        (status = 400, description = "Malformed JSON", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 413, description = "Body exceeds the request limit", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 415, description = "Expected JSON", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid field", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Submission rate exceeded", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Intake unavailable", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_privacy_request(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    AdminJson(body): AdminJson<PrivacyRequestDto>,
) -> Result<Response, ApiError> {
    let result = if let Some(origin) = headers.get(header::ORIGIN) {
        let origin = origin.to_str().map_err(|_| {
            ApiError::from(GelyanError::ServiceUnavailable {
                message: "privacy request intake is unavailable".to_owned(),
            })
        })?;
        let store = privacy::intake_store_for_origin(&state.privacy_db, origin).await?;
        privacy::submit_request_for_store(&state.privacy_db, body.into(), store).await
    } else {
        privacy::submit_request(&state.privacy_db, body.into()).await
    };
    let ack =
        result.map_err(|e| ApiError::from(e).with_instance("/api/store/v1/privacy/requests"))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(PrivacyAcknowledgementDto::from(ack)),
    )
        .into_response())
}

#[utoipa::path(
    post, path = "/api/store/v1/privacy/verifications", operation_id = "confirmPrivacyVerification", tag = "storefront",
    request_body = PrivacyCapabilityDto,
    responses(
        (status = 200, description = "The request is verified", body = PrivacyVerificationResultDto),
        (status = 400, description = "Malformed JSON", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 413, description = "Body exceeds the request limit", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 415, description = "Expected JSON", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid field", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Link unknown, used, superseded or expired", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Rate exceeded", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_privacy_verification(
    State(state): State<AppState>,
    AdminJson(body): AdminJson<PrivacyCapabilityDto>,
) -> Result<Json<PrivacyVerificationResultDto>, ApiError> {
    let key = state.config_service.privacy_capability_key();
    let outcome = privacy::confirm_verification(&state.privacy_db, &key, token_of(&body)?)
        .await
        .map_err(|e| ApiError::from(e).with_instance("/api/store/v1/privacy/verifications"))?;
    Ok(Json(PrivacyVerificationResultDto {
        status: outcome.status.to_owned(),
    }))
}

#[derive(ToSchema)]
#[allow(dead_code)]
pub struct PrivacyExportDataDto {
    #[schema(value_type = Vec<Object>)]
    accounts: Vec<Value>,
    #[schema(value_type = Vec<Object>)]
    orders: Vec<Value>,
    #[schema(value_type = Option<Vec<Object>>)]
    carts: Option<Vec<Value>>,
    #[schema(value_type = Option<Vec<Object>>)]
    documents: Option<Vec<Value>>,
    #[schema(value_type = Option<Vec<Object>>)]
    withdrawals: Option<Vec<Value>>,
    #[schema(value_type = Option<Object>)]
    request_submission: Option<Value>,
}

#[derive(ToSchema)]
#[allow(dead_code)]
pub struct PrivacyExportDocumentDto {
    format: String,
    format_version: String,
    #[schema(format = DateTime)]
    generated_at: String,
    scope: String,
    #[schema(value_type = Object)]
    controller: Value,
    #[schema(value_type = Object)]
    request: Value,
    notice: String,
    #[schema(value_type = Option<Object>)]
    context: Option<Value>,
    access: Option<PrivacyExportDataDto>,
    portability: Option<PrivacyExportDataDto>,
}

#[utoipa::path(
    post, path = "/api/store/v1/privacy/exports/download", operation_id = "downloadPrivacyExport", tag = "storefront",
    request_body = PrivacyCapabilityDto,
    responses(
        (status = 200, description = "The versioned JSON export (attachment, no-store)", content_type = "application/json", body = PrivacyExportDocumentDto),
        (status = 400, description = "Malformed JSON", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 413, description = "Body exceeds the request limit", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 415, description = "Expected JSON", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid field", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Link unknown or export expired", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Rate exceeded", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Private storage is unavailable", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_privacy_export_download(
    State(state): State<AppState>,
    AdminJson(body): AdminJson<PrivacyCapabilityDto>,
) -> Result<Response, ApiError> {
    let instance = "/api/store/v1/privacy/exports/download";
    let key = state.config_service.privacy_capability_key();
    let token = token_of(&body)?;
    // An unknown or forged link gets the same answer whatever the deployment's state.
    if key
        .open(privacy::CapabilityPurpose::Download, token)
        .is_none()
    {
        return Err(ApiError::from(GelyanError::Conflict {
            code: "privacy_link_unavailable".to_owned(),
            message: "this link is no longer valid; file a new request or ask for a new link"
                .to_owned(),
        })
        .with_instance(instance));
    }
    let storage = state.registry.media_storage().ok_or_else(|| {
        ApiError::from(GelyanError::ServiceUnavailable {
            message: "private storage is unavailable".to_owned(),
        })
        .with_instance(instance)
    })?;
    let file = export::download_export(&state.privacy_db, storage.as_ref(), &key, token)
        .await
        .map_err(|e| ApiError::from(e).with_instance(instance))?;
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", file.filename))
        .unwrap_or_else(|_| HeaderValue::from_static("attachment"));
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json; charset=utf-8"),
            ),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        file.bytes,
    )
        .into_response())
}

// ---------------------------------------------------------------------------
// Admin: queue and request handling
// ---------------------------------------------------------------------------

fn handler(auth: &AuthenticatedAdmin) -> Handler {
    Handler {
        admin_id: auth.session.admin.id,
    }
}

fn require_owner(auth: &AuthenticatedAdmin) -> Result<(), ApiError> {
    if auth.session.admin.role_code == "super_admin" {
        Ok(())
    } else {
        Err(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: "privacy grants are managed by the deployment owner".to_owned(),
        }
        .into())
    }
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyAccessDto {
    /// Holds an active privacy grant (queue, archive, holds, policies).
    pub handler: bool,
    /// May manage privacy grants (deployment owner).
    pub can_manage_grants: bool,
}

#[utoipa::path(
    get, path = "/api/admin/v1/privacy/access", operation_id = "getPrivacyAccess", tag = "admin",
    responses((status = 200, description = "What the current administrator may do", body = PrivacyAccessDto),
              (status = 401, description = "Authentication required", body = ProblemDetails))
)]
pub async fn get_privacy_access(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
) -> Result<Json<PrivacyAccessDto>, ApiError> {
    Ok(Json(PrivacyAccessDto {
        handler: handling::is_privacy_handler(&state.privacy_db, auth.session.admin.id).await?,
        can_manage_grants: auth.session.admin.role_code == "super_admin",
    }))
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyRequestSummaryDto {
    pub id: Uuid,
    pub rights: Vec<String>,
    pub origin: String,
    pub status: String,
    pub identity_status: String,
    pub masked_email: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub received_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub due_at: OffsetDateTime,
    pub extended: bool,
    pub overdue: bool,
    pub erasure_executed: bool,
    pub disposed: bool,
}

impl From<handling::RequestSummary> for PrivacyRequestSummaryDto {
    fn from(s: handling::RequestSummary) -> Self {
        Self {
            id: s.id,
            rights: s.rights,
            origin: s.origin,
            status: s.status,
            identity_status: s.identity_status,
            masked_email: s.masked_email,
            received_at: s.received_at,
            due_at: s.due_at,
            extended: s.extended,
            overdue: s.overdue,
            erasure_executed: s.erasure_executed,
            disposed: s.disposed,
        }
    }
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct PrivacyQuery {
    pub status: Option<String>,
    pub open_only: Option<bool>,
    pub offset: Option<i64>,
}

#[utoipa::path(
    get, path = "/api/admin/v1/privacy/requests", operation_id = "listPrivacyRequests", tag = "admin",
    params(PrivacyQuery),
    responses(
        (status = 200, description = "Requests in the handler's channels, masked addresses", body = [PrivacyRequestSummaryDto]),
        (status = 401, description = "Authentication required", body = ProblemDetails),
        (status = 422, description = "Invalid filter", body = ProblemDetails),
    )
)]
pub async fn list_privacy_requests(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminQuery(q): AdminQuery<PrivacyQuery>,
) -> Result<Json<Vec<PrivacyRequestSummaryDto>>, ApiError> {
    let filter = handling::QueueFilter {
        status: q.status,
        open_only: q.open_only.unwrap_or_default(),
        offset: q.offset.unwrap_or_default(),
    };
    Ok(Json(
        handling::list_requests(&state.privacy_db, handler(&auth), &filter)
            .await?
            .into_iter()
            .map(Into::into)
            .collect(),
    ))
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/requests", operation_id = "fileAssistedPrivacyRequest", tag = "admin",
    request_body = PrivacyRequestDto,
    params(PrivacyIntakeScope),
    responses(
        (status = 201, description = "Request filed for the person. No notification is sent at intake.", body = PrivacyCreatedDto),
        (status = 404, description = "No privacy grant for this channel", body = ProblemDetails),
        (status = 422, description = "Invalid field", body = ProblemDetails),
    )
)]
pub async fn post_assisted_privacy_request(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminQuery(scope): AdminQuery<PrivacyIntakeScope>,
    AdminJson(body): AdminJson<PrivacyRequestDto>,
) -> Result<Response, ApiError> {
    let store = if let Some(store) = scope.store_id {
        store
    } else {
        let stores = handling::intake_stores(&state.privacy_db, handler(&auth)).await?;
        let [(store, _)] = stores.as_slice() else {
            return Err(ApiError::from(GelyanError::Validation {
                code: "privacy_intake_store_required".to_owned(),
                message: "select an authorized store".to_owned(),
                fields: Default::default(),
            }));
        };
        *store
    };
    let id = handling::file_assisted(&state.privacy_db, handler(&auth), body.into(), store).await?;
    Ok((StatusCode::CREATED, Json(PrivacyCreatedDto { id })).into_response())
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct PrivacyIntakeScope {
    pub store_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyIntakeStoreDto {
    pub id: Uuid,
    pub name: String,
}

#[utoipa::path(
    get, path = "/api/admin/v1/privacy/intake-stores", operation_id = "listPrivacyIntakeStores", tag = "admin",
    responses((status = 200, description = "Active stores within the handler's grants", body = [PrivacyIntakeStoreDto]))
)]
pub async fn list_privacy_intake_stores(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
) -> Result<Json<Vec<PrivacyIntakeStoreDto>>, ApiError> {
    Ok(Json(
        handling::intake_stores(&state.privacy_db, handler(&auth))
            .await?
            .into_iter()
            .map(|(id, name)| PrivacyIntakeStoreDto { id, name })
            .collect(),
    ))
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyCreatedDto {
    pub id: Uuid,
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyRecordDto {
    pub record_type: String,
    pub record_id: Uuid,
    pub basis: String,
    pub decision: String,
    pub note: Option<String>,
    pub label: Option<String>,
    pub holder_name: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub occurred_at: Option<OffsetDateTime>,
    pub archived: bool,
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyExportDto {
    pub id: Uuid,
    pub scope: String,
    pub format_version: String,
    pub byte_size: i64,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub expires_at: OffsetDateTime,
    pub download_count: i32,
    pub available: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub deleted_at: Option<OffsetDateTime>,
    pub delete_failure_code: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyMessageDto {
    pub id: Uuid,
    pub kind: String,
    pub subject: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
    /// Same values as the `state` of a message in the e-mail queue.
    pub delivery_status: Option<String>,
    /// Reported by a KulaMail test space: no real mailbox was reached.
    pub simulated: bool,
    /// The message did not leave, or perhaps not, and can be sent again from this case.
    pub can_retry: bool,
}

/// One request made to KulaMail about this person. Reserved for an erasure instruction.
#[derive(Serialize, ToSchema)]
pub struct PrivacyProviderReferenceDto {
    /// Same values as the `template_id` of a message in the e-mail queue.
    pub message: String,
    pub space_name: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub sent_at: OffsetDateTime,
    /// Absent when KulaMail never gave it. The tracking tag then finds the message.
    pub provider_message_id: Option<String>,
    pub tracking_tag: Uuid,
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyNoticeDto {
    pub recipient: String,
    pub action: String,
    pub note: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub recorded_at: OffsetDateTime,
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyAuditDto {
    pub action: String,
    pub actor_name: Option<String>,
    pub target_type: Option<String>,
    pub purpose: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub recorded_at: OffsetDateTime,
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyRequestDetailDto {
    pub summary: PrivacyRequestSummaryDto,
    pub revision: i32,
    /// The original deadline applies: the extension notice was refused, blocked, uncertain, late or
    /// only simulated, and no other notice given in time is recorded.
    pub extension_notice_refused: bool,
    /// The original deadline applies for now: the notice is on its way and may still arrive in time.
    pub extension_notice_pending: bool,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub reply_email: Option<String>,
    pub order_references: Option<String>,
    pub details: Option<String>,
    pub extension_reason: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub verified_at: Option<OffsetDateTime>,
    pub verification_method: Option<String>,
    pub reply_verified: bool,
    pub verification_evidence: Option<String>,
    pub outcome_reason: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub closed_at: Option<OffsetDateTime>,
    #[schema(value_type = Option<Object>)]
    pub erasure_summary: Option<Value>,
    /// What stays, why and until when (orders, documents, withdrawal files, exceptions).
    #[schema(value_type = Object)]
    pub retention: Value,
    pub records: Vec<PrivacyRecordDto>,
    pub exports: Vec<PrivacyExportDto>,
    pub messages: Vec<PrivacyMessageDto>,
    pub provider_references: Vec<PrivacyProviderReferenceDto>,
    pub notices: Vec<PrivacyNoticeDto>,
    pub audit: Vec<PrivacyAuditDto>,
}

impl From<handling::RequestDetail> for PrivacyRequestDetailDto {
    fn from(d: handling::RequestDetail) -> Self {
        Self {
            summary: d.summary.into(),
            revision: d.revision,
            extension_notice_refused: d.extension_notice_refused,
            extension_notice_pending: d.extension_notice_pending,
            given_name: d.given_name,
            family_name: d.family_name,
            reply_email: d.reply_email,
            order_references: d.order_references,
            details: d.details,
            extension_reason: d.extension_reason,
            verified_at: d.verified_at,
            verification_method: d.verification_method,
            reply_verified: d.reply_verified,
            verification_evidence: d.verification_evidence,
            outcome_reason: d.outcome_reason,
            closed_at: d.closed_at,
            erasure_summary: d.erasure_summary,
            retention: d.retention,
            records: d
                .records
                .into_iter()
                .map(|r| PrivacyRecordDto {
                    record_type: r.record_type,
                    record_id: r.record_id,
                    basis: r.basis,
                    decision: r.decision,
                    note: r.note,
                    label: r.label,
                    holder_name: r.holder_name,
                    occurred_at: r.occurred_at,
                    archived: r.archived,
                })
                .collect(),
            exports: d
                .exports
                .into_iter()
                .map(|x| PrivacyExportDto {
                    id: x.id,
                    scope: x.scope,
                    format_version: x.format_version,
                    byte_size: x.byte_size,
                    created_at: x.created_at,
                    expires_at: x.expires_at,
                    download_count: x.download_count,
                    available: x.available,
                    deleted_at: x.deleted_at,
                    delete_failure_code: x.delete_failure_code,
                })
                .collect(),
            messages: d
                .messages
                .into_iter()
                .map(|m| PrivacyMessageDto {
                    id: m.id,
                    kind: m.kind,
                    subject: m.subject,
                    created_at: m.created_at,
                    delivery_status: m.delivery_status,
                    simulated: m.simulated,
                    can_retry: m.can_retry,
                })
                .collect(),
            provider_references: d
                .provider_references
                .into_iter()
                .map(|r| PrivacyProviderReferenceDto {
                    message: r.message,
                    space_name: r.space_name,
                    sent_at: r.sent_at,
                    provider_message_id: r.provider_message_id,
                    tracking_tag: r.tracking_tag,
                })
                .collect(),
            notices: d
                .notices
                .into_iter()
                .map(|n| PrivacyNoticeDto {
                    recipient: n.recipient,
                    action: n.action,
                    note: n.note,
                    recorded_at: n.recorded_at,
                })
                .collect(),
            audit: d
                .audit
                .into_iter()
                .map(|a| PrivacyAuditDto {
                    action: a.action,
                    actor_name: a.actor_name,
                    target_type: a.target_type,
                    purpose: a.purpose,
                    recorded_at: a.recorded_at,
                })
                .collect(),
        }
    }
}

#[utoipa::path(
    get, path = "/api/admin/v1/privacy/requests/{id}", operation_id = "getPrivacyRequest", tag = "admin",
    params(("id" = Uuid, Path, description = "Request id")),
    responses(
        (status = 200, description = "Request detail (the read is audited)", body = PrivacyRequestDetailDto),
        (status = 404, description = "Unknown request or no grant for its channel", body = ProblemDetails),
    )
)]
pub async fn get_privacy_request(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<PrivacyRequestDetailDto>, ApiError> {
    Ok(Json(
        handling::get_request(&state.privacy_db, handler(&auth), id)
            .await?
            .into(),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyRevisionDto {
    pub revision: i32,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyAssistedVerificationDto {
    pub revision: i32,
    /// Proportionate evidence of control (never an identity document by default).
    #[schema(max_length = 2000)]
    pub evidence: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyRecordDecisionDto {
    pub revision: i32,
    /// `customer`, `order` or `withdrawal`.
    pub record_type: String,
    pub record_id: Uuid,
    pub include: bool,
    #[schema(max_length = 2000)]
    pub note: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyRecordLinkDto {
    pub revision: i32,
    /// `customer` (account address), `order` (order number) or `withdrawal` (case reference).
    pub record_type: String,
    #[schema(max_length = 254)]
    pub reference: String,
    #[schema(max_length = 2000)]
    pub note: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyExtensionDto {
    pub revision: i32,
    /// 1 or 2 additional months.
    #[schema(minimum = 1, maximum = 2)]
    pub months: i32,
    #[schema(max_length = 2000)]
    pub reason: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyNoticeRequestDto {
    #[schema(max_length = 200)]
    pub recipient: String,
    /// `notified`, `not_required` or `impossible`.
    pub action: String,
    #[schema(max_length = 2000)]
    pub note: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyCloseDto {
    pub revision: i32,
    /// `fulfilled`, `partially_fulfilled` or `refused`.
    pub outcome: String,
    /// Reasoned answer sent to the person.
    #[schema(max_length = 4000)]
    pub reason: String,
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyErasureResultDto {
    #[schema(value_type = Object)]
    pub summary: Value,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyExtensionHandoffDto {
    pub revision: i32,
    /// `email` | `post` | `in_person` | `other`.
    pub channel: String,
    /// When the requester was really informed, between the writing of the notice and now.
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub handed_at: OffsetDateTime,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyMessageRetryDto {
    pub revision: i32,
    pub message_id: Uuid,
    /// The handler checked that the relay or KulaMail never received this message. Required.
    pub confirmed_not_received: bool,
}

macro_rules! admin_action {
    ($(#[$meta:meta])* $name:ident, $path:literal, $op:literal, $body:ty, |$state:ident, $h:ident, $id:ident, $b:ident| $call:expr) => {
        $(#[$meta])*
        #[utoipa::path(
            post, path = $path, operation_id = $op, tag = "admin",
            params(("id" = Uuid, Path, description = "Request id")),
            request_body = $body,
            responses(
                (status = 204, description = "Done"),
                (status = 404, description = "Unknown request or no grant for its channel", body = ProblemDetails),
                (status = 409, description = "Stale revision or state does not allow the action", body = ProblemDetails),
                (status = 422, description = "Invalid field", body = ProblemDetails),
            )
        )]
        pub async fn $name(
            State($state): State<AppState>,
            auth: AuthenticatedAdmin,
            AdminPath($id): AdminPath<Uuid>,
            AdminJson($b): AdminJson<$body>,
        ) -> Result<StatusCode, ApiError> {
            let $h = handler(&auth);
            $call.await?;
            Ok(StatusCode::NO_CONTENT)
        }
    };
}

admin_action!(
    post_privacy_resend,
    "/api/admin/v1/privacy/requests/{id}/resend-verification",
    "resendPrivacyVerification",
    PrivacyRevisionDto,
    |state, h, id, b| handling::resend_verification(&state.privacy_db, h, id, b.revision)
);
admin_action!(
    post_privacy_verify,
    "/api/admin/v1/privacy/requests/{id}/verify",
    "verifyPrivacyRequestAssisted",
    PrivacyAssistedVerificationDto,
    |state, h, id, b| handling::verify_assisted(&state.privacy_db, h, id, b.revision, &b.evidence)
);
admin_action!(
    post_privacy_verify_reply,
    "/api/admin/v1/privacy/requests/{id}/verify-reply",
    "verifyPrivacyReplyAddress",
    PrivacyAssistedVerificationDto,
    |state, h, id, b| handling::verify_reply_address(
        &state.privacy_db,
        h,
        id,
        b.revision,
        &b.evidence
    )
);
admin_action!(
    post_privacy_record_decision,
    "/api/admin/v1/privacy/requests/{id}/records/decision",
    "decidePrivacyRecord",
    PrivacyRecordDecisionDto,
    |state, h, id, b| handling::decide_record(
        &state.privacy_db,
        h,
        id,
        b.revision,
        handling::RecordDecision {
            record_type: &b.record_type,
            record_id: b.record_id,
            include: b.include,
            note: &b.note,
        }
    )
);
admin_action!(
    post_privacy_record_link,
    "/api/admin/v1/privacy/requests/{id}/records",
    "linkPrivacyRecord",
    PrivacyRecordLinkDto,
    |state, h, id, b| handling::add_record(
        &state.privacy_db,
        h,
        id,
        b.revision,
        &b.record_type,
        &b.reference,
        &b.note
    )
);
admin_action!(
    /// Send again a message of the case that did not leave, once its absence at the provider is checked.
    post_privacy_message_retry,
    "/api/admin/v1/privacy/requests/{id}/messages/retry",
    "retryPrivacyMessage",
    PrivacyMessageRetryDto,
    |state, h, id, b| async {
        if !b.confirmed_not_received {
            return Err(gelyan_types::GelyanError::Conflict {
                code: "provider_outcome_unresolved".to_owned(),
                message: "check that the message was never received before sending it again"
                    .to_owned(),
            });
        }
        handling::retry_message(&state.privacy_db, h, id, b.revision, b.message_id).await
    }
);
admin_action!(
    post_privacy_extension,
    "/api/admin/v1/privacy/requests/{id}/extension",
    "extendPrivacyDeadline",
    PrivacyExtensionDto,
    |state, h, id, b| handling::extend_deadline(
        &state.privacy_db,
        h,
        id,
        b.revision,
        b.months,
        &b.reason
    )
);
admin_action!(
    post_privacy_extension_handoff,
    "/api/admin/v1/privacy/requests/{id}/extension-handoff",
    "recordPrivacyExtensionHandoff",
    PrivacyExtensionHandoffDto,
    |state, h, id, b| handling::record_extension_handoff(
        &state.privacy_db,
        h,
        id,
        b.revision,
        &b.channel,
        b.handed_at
    )
);
admin_action!(
    post_privacy_notice,
    "/api/admin/v1/privacy/requests/{id}/recipient-notices",
    "recordPrivacyRecipientNotice",
    PrivacyNoticeRequestDto,
    |state, h, id, b| handling::record_recipient_notice(
        &state.privacy_db,
        h,
        id,
        &b.recipient,
        &b.action,
        &b.note
    )
);
admin_action!(
    post_privacy_close,
    "/api/admin/v1/privacy/requests/{id}/close",
    "closePrivacyRequest",
    PrivacyCloseDto,
    |state, h, id, b| handling::close_request(
        &state.privacy_db,
        h,
        id,
        b.revision,
        &b.outcome,
        &b.reason
    )
);

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/requests/{id}/export", operation_id = "preparePrivacyExport", tag = "admin",
    params(("id" = Uuid, Path, description = "Request id")),
    request_body = PrivacyRevisionDto,
    responses(
        (status = 201, description = "Export stored privately; the download link was sent", body = PrivacyCreatedDto),
        (status = 404, description = "Unknown request or no grant", body = ProblemDetails),
        (status = 409, description = "Identity review pending, stale revision or export already available", body = ProblemDetails),
    )
)]
pub async fn post_privacy_export(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(b): AdminJson<PrivacyRevisionDto>,
) -> Result<Response, ApiError> {
    let storage =
        state
            .registry
            .media_storage()
            .ok_or_else(|| GelyanError::ServiceUnavailable {
                message: "private storage is unavailable".to_owned(),
            })?;
    let export_id = export::prepare_export(
        &state.privacy_db,
        storage.as_ref(),
        handler(&auth),
        id,
        b.revision,
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(PrivacyCreatedDto { id: export_id }),
    )
        .into_response())
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/requests/{id}/erasure", operation_id = "executePrivacyErasure", tag = "admin",
    params(("id" = Uuid, Path, description = "Request id")),
    request_body = PrivacyRevisionDto,
    responses(
        (status = 200, description = "Erasure executed (or replayed): what was erased and what stays", body = PrivacyErasureResultDto),
        (status = 404, description = "Unknown request or no grant", body = ProblemDetails),
        (status = 409, description = "Identity review pending, copy not prepared first, hold, or stale revision", body = ProblemDetails),
        (status = 503, description = "Erasure executed, but at least one label file could not be deleted now (`erasure_label_files_pending`); replay to retry (the retention sweep also retries)", body = ProblemDetails),
    )
)]
pub async fn post_privacy_erasure(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(b): AdminJson<PrivacyRevisionDto>,
) -> Result<Json<PrivacyErasureResultDto>, ApiError> {
    // Throttle rows are keyed by an HMAC of the address, which SQL cannot compute. They are
    // listed and deleted *before* the erasure: if either step fails nothing is erased and the
    // operator retries (both are idempotent). They are deleted once more after the erasure for
    // attempts made in between; a failure there only leaves rows that hold no address and that
    // housekeeping removes after 24 idle hours (P1.4a, spec §8).
    let throttle_key = state.config_service.account_throttle_key();
    let subjects = gelyan_core::accounts::throttle::subjects_of_privacy_request(
        &state.privacy_db,
        &state.db,
        &throttle_key,
        id,
    )
    .await
    .map_err(gelyan_core::accounts::AccountError::into_gelyan)?;
    gelyan_core::accounts::throttle::forget(&state.db, &subjects)
        .await
        .map_err(gelyan_core::accounts::AccountError::into_gelyan)?;
    let summary =
        handling::execute_erasure(&state.privacy_db, handler(&auth), id, b.revision).await?;
    // P1.4h: label files of the erased customer's orders are personal data and must go at once.
    // The erasure transaction has committed; deleting each file and clearing its storage key is
    // idempotent, so replaying this endpoint retries any file that could not be deleted now.
    let mut label_file_failures = 0_usize;
    if let Some(storage) = state.registry.media_storage() {
        let report = gelyan_core::erase_label_files_for_request(
            &state.privacy_db,
            &state.db,
            storage.as_ref(),
            id,
            OffsetDateTime::now_utc(),
        )
        .await
        .map_err(|err| {
            ApiError::from(err)
                .with_instance(format!("/api/admin/v1/privacy/requests/{id}/erasure"))
        })?;
        label_file_failures = report.failures;
    }
    if gelyan_core::accounts::throttle::forget(&state.db, &subjects)
        .await
        .is_err()
    {
        tracing::warn!(
            request_id = %id,
            "late login throttle rows of an erased account were left to housekeeping"
        );
    }
    if label_file_failures > 0 {
        // The erasure itself succeeded; only label files remain. Replaying this idempotent action
        // retries them, and the retention sweep reaches restricted erasure archives through its
        // SECURITY DEFINER helper if the operator does not replay.
        return Err(ApiError::from(GelyanError::ServiceUnavailableCode {
            code: "erasure_label_files_pending".to_owned(),
            message: format!(
                "erasure executed, but {label_file_failures} label file(s) could not be deleted; replay this action or wait for the retention sweep"
            ),
        })
        .with_instance(format!("/api/admin/v1/privacy/requests/{id}/erasure")));
    }
    Ok(Json(PrivacyErasureResultDto { summary }))
}

// ---------------------------------------------------------------------------
// Admin: restricted archive, exceptions, holds, policies, disposal, grants
// ---------------------------------------------------------------------------

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ArchiveLookupDto {
    #[schema(max_length = 100)]
    pub order_number: String,
    pub channel_id: Option<Uuid>,
    /// Why this archived record is read (recorded in the audit trail).
    #[schema(max_length = 2000)]
    pub purpose: String,
}

#[derive(Serialize, ToSchema)]
pub struct ArchiveRecordDto {
    #[schema(value_type = Object)]
    pub record: Value,
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/archive/lookup", operation_id = "readArchivedOrder", tag = "admin",
    request_body = ArchiveLookupDto,
    responses(
        (status = 200, description = "One restricted order (the read is audited with its purpose)", body = ArchiveRecordDto),
        (status = 404, description = "No restricted order with this number in the handler's channels", body = ProblemDetails),
        (status = 409, description = "Select the channel for a non-unique order number", body = ProblemDetails),
        (status = 422, description = "Purpose missing", body = ProblemDetails),
    )
)]
pub async fn post_archive_lookup(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(b): AdminJson<ArchiveLookupDto>,
) -> Result<Json<ArchiveRecordDto>, ApiError> {
    let record = handling::find_archived_order_in_channel(
        &state.privacy_db,
        handler(&auth),
        &b.order_number,
        &b.purpose,
        b.channel_id,
    )
    .await?;
    Ok(Json(ArchiveRecordDto { record }))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ArchiveDocumentRequestDto {
    #[schema(max_length = 2000)]
    pub purpose: String,
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/archive/documents/{kind}/{id}/download",
    operation_id = "downloadArchivedAccountingPdf", tag = "admin",
    params(("kind" = String, Path, description = "invoice or credit_memo"), ("id" = Uuid, Path)),
    request_body = ArchiveDocumentRequestDto,
    responses(
        (status = 200, description = "Sealed Factur-X PDF with embedded XML", body = inline(FacturxPdfBody), content_type = "application/pdf"),
        (status = 404, description = "Document unavailable", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Document has not been sealed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Private storage is unavailable", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_archive_document_download(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((kind, id)): AdminPath<(String, Uuid)>,
    AdminJson(body): AdminJson<ArchiveDocumentRequestDto>,
) -> Result<Response, ApiError> {
    use gelyan_ext::AccountingDocumentKind;
    let kind = match kind.as_str() {
        "invoice" => AccountingDocumentKind::Invoice,
        "credit_memo" => AccountingDocumentKind::CreditMemo,
        _ => {
            return Err(ApiError::from(GelyanError::NotFound {
                resource: "archive document".to_owned(),
            }));
        }
    };
    let storage =
        state
            .registry
            .media_storage()
            .ok_or_else(|| GelyanError::ServiceUnavailable {
                message: "private storage is unavailable".to_owned(),
            })?;
    let pdf = gelyan_core::accounting::facturx::download_archived_pdf(
        &state.privacy_db,
        storage.as_ref(),
        kind,
        id,
        auth.session.admin.id,
        body.purpose.trim(),
    )
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", pdf.filename),
            ),
        ],
        pdf.bytes,
    )
        .into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ArchiveExceptionRequestDto {
    /// `open_payment`, `open_delivery`, `open_refund`, `document_sealing` or `dispute`.
    pub purpose: String,
    #[schema(max_length = 2000)]
    pub reason: String,
    #[schema(minimum = 1, maximum = 180)]
    pub days: i64,
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/archive/orders/{id}/exceptions", operation_id = "openArchiveException", tag = "admin",
    params(("id" = Uuid, Path, description = "Restricted order id")),
    request_body = ArchiveExceptionRequestDto,
    responses(
        (status = 201, description = "Temporary, audited reopening of one order", body = PrivacyCreatedDto),
        (status = 404, description = "Not a restricted order in the handler's channels", body = ProblemDetails),
        (status = 422, description = "Invalid purpose or duration", body = ProblemDetails),
    )
)]
pub async fn post_archive_exception(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(b): AdminJson<ArchiveExceptionRequestDto>,
) -> Result<Response, ApiError> {
    let exception = handling::open_exception(
        &state.privacy_db,
        handler(&auth),
        id,
        &b.purpose,
        &b.reason,
        b.days,
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(PrivacyCreatedDto { id: exception }),
    )
        .into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyReasonDto {
    #[schema(max_length = 2000)]
    pub reason: String,
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/archive/exceptions/{id}/close", operation_id = "closeArchiveException", tag = "admin",
    params(("id" = Uuid, Path, description = "Exception id")),
    request_body = PrivacyReasonDto,
    responses((status = 204, description = "Closed"), (status = 404, description = "Unknown or already closed", body = ProblemDetails))
)]
pub async fn post_close_archive_exception(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(b): AdminJson<PrivacyReasonDto>,
) -> Result<StatusCode, ApiError> {
    handling::close_exception(&state.privacy_db, handler(&auth), id, &b.reason).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyHoldDto {
    pub id: Uuid,
    pub target_type: String,
    pub target_id: Uuid,
    pub reason: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub review_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
    pub created_by_name: Option<String>,
    pub review_due: bool,
}

#[utoipa::path(
    get, path = "/api/admin/v1/privacy/holds", operation_id = "listPrivacyHolds", tag = "admin",
    responses((status = 200, description = "Active holds", body = [PrivacyHoldDto]),
              (status = 404, description = "No privacy grant", body = ProblemDetails))
)]
pub async fn list_privacy_holds(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
) -> Result<Json<Vec<PrivacyHoldDto>>, ApiError> {
    Ok(Json(
        handling::list_holds(&state.privacy_db, handler(&auth))
            .await?
            .into_iter()
            .map(|h| PrivacyHoldDto {
                id: h.id,
                target_type: h.target_type,
                target_id: h.target_id,
                reason: h.reason,
                review_at: h.review_at,
                created_at: h.created_at,
                created_by_name: h.created_by_name,
                review_due: h.review_due,
            })
            .collect(),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyHoldRequestDto {
    /// `order`, `invoice`, `credit_memo`, `withdrawal`, `privacy_request` or `customer`.
    pub target_type: String,
    pub target_id: Uuid,
    #[schema(max_length = 2000)]
    pub reason: String,
    #[schema(minimum = 1, maximum = 366)]
    pub review_in_days: i64,
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/holds", operation_id = "placePrivacyHold", tag = "admin",
    request_body = PrivacyHoldRequestDto,
    responses((status = 201, description = "Hold placed until its review date", body = PrivacyCreatedDto),
              (status = 404, description = "Unknown record or no grant", body = ProblemDetails),
              (status = 422, description = "Invalid field", body = ProblemDetails))
)]
pub async fn post_privacy_hold(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(b): AdminJson<PrivacyHoldRequestDto>,
) -> Result<Response, ApiError> {
    let id = handling::place_hold(
        &state.privacy_db,
        handler(&auth),
        &b.target_type,
        b.target_id,
        &b.reason,
        b.review_in_days,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(PrivacyCreatedDto { id })).into_response())
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/holds/{id}/release", operation_id = "releasePrivacyHold", tag = "admin",
    params(("id" = Uuid, Path, description = "Hold id")),
    request_body = PrivacyReasonDto,
    responses((status = 204, description = "Released"), (status = 404, description = "Unknown or released", body = ProblemDetails))
)]
pub async fn post_release_privacy_hold(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(b): AdminJson<PrivacyReasonDto>,
) -> Result<StatusCode, ApiError> {
    handling::release_hold(&state.privacy_db, handler(&auth), id, &b.reason).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
pub struct RetentionPolicyDto {
    pub case_type: String,
    pub retention_days: i32,
    pub justification: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub updated_at: OffsetDateTime,
    pub updated_by_name: Option<String>,
}

#[utoipa::path(
    get, path = "/api/admin/v1/privacy/retention-policies", operation_id = "listRetentionPolicies", tag = "admin",
    responses((status = 200, description = "Evidence periods per case type", body = [RetentionPolicyDto]),
              (status = 404, description = "No privacy grant", body = ProblemDetails))
)]
pub async fn list_retention_policies(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
) -> Result<Json<Vec<RetentionPolicyDto>>, ApiError> {
    Ok(Json(
        handling::list_retention_policies(&state.privacy_db, handler(&auth))
            .await?
            .into_iter()
            .map(|p| RetentionPolicyDto {
                case_type: p.case_type,
                retention_days: p.retention_days,
                justification: p.justification,
                updated_at: p.updated_at,
                updated_by_name: p.updated_by_name,
            })
            .collect(),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RetentionPolicyUpdateDto {
    #[schema(minimum = 30, maximum = 3650)]
    pub retention_days: i32,
    #[schema(max_length = 2000)]
    pub justification: String,
}

#[utoipa::path(
    put, path = "/api/admin/v1/privacy/retention-policies/{case_type}", operation_id = "updateRetentionPolicy", tag = "admin",
    params(("case_type" = String, Path, description = "withdrawal_decided, withdrawal_unidentified or privacy_request")),
    request_body = RetentionPolicyUpdateDto,
    responses((status = 204, description = "Updated"),
              (status = 403, description = "A deployment-wide grant is required", body = ProblemDetails),
              (status = 422, description = "Invalid field", body = ProblemDetails))
)]
pub async fn put_retention_policy(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(case_type): AdminPath<String>,
    AdminJson(b): AdminJson<RetentionPolicyUpdateDto>,
) -> Result<StatusCode, ApiError> {
    handling::update_retention_policy(
        &state.privacy_db,
        handler(&auth),
        &case_type,
        b.retention_days,
        &b.justification,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, ToSchema)]
pub struct DisposalHealthDto {
    #[schema(value_type = Object)]
    pub counts: Value,
}

#[utoipa::path(
    get, path = "/api/admin/v1/privacy/disposal/health", operation_id = "getDisposalHealth", tag = "admin",
    responses((status = 200, description = "Due records, failed deletions, holds and exceptions (counts only)", body = DisposalHealthDto),
              (status = 404, description = "No privacy grant", body = ProblemDetails))
)]
pub async fn get_disposal_health(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
) -> Result<Json<DisposalHealthDto>, ApiError> {
    if !handling::is_privacy_handler(&state.privacy_db, auth.session.admin.id).await? {
        return Err(GelyanError::NotFound {
            resource: "privacy request".to_owned(),
        }
        .into());
    }
    Ok(Json(DisposalHealthDto {
        counts: disposal::disposal_health(&state.privacy_db).await?,
    }))
}

#[derive(Serialize, ToSchema)]
pub struct PrivacyGrantDto {
    pub id: Uuid,
    pub admin_user_id: Uuid,
    pub admin_name: String,
    pub admin_email: String,
    pub channel_id: Option<Uuid>,
    pub channel_name: Option<String>,
    pub reason: String,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub granted_at: OffsetDateTime,
    pub granted_by_name: String,
}

#[utoipa::path(
    get, path = "/api/admin/v1/privacy/grants", operation_id = "listPrivacyGrants", tag = "admin",
    responses((status = 200, description = "Active privacy grants", body = [PrivacyGrantDto]),
              (status = 403, description = "Deployment owner only", body = ProblemDetails))
)]
pub async fn list_privacy_grants(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
) -> Result<Json<Vec<PrivacyGrantDto>>, ApiError> {
    require_owner(&auth)?;
    Ok(Json(
        handling::list_grants(&state.privacy_db)
            .await?
            .into_iter()
            .map(|g| PrivacyGrantDto {
                id: g.id,
                admin_user_id: g.admin_user_id,
                admin_name: g.admin_name,
                admin_email: g.admin_email,
                channel_id: g.channel_id,
                channel_name: g.channel_name,
                reason: g.reason,
                granted_at: g.granted_at,
                granted_by_name: g.granted_by_name,
            })
            .collect(),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivacyGrantRequestDto {
    #[schema(format = Email, max_length = 254)]
    pub admin_email: String,
    /// Omit for every channel of the deployment.
    pub channel_id: Option<Uuid>,
    #[schema(max_length = 1000)]
    pub reason: String,
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/grants", operation_id = "createPrivacyGrant", tag = "admin",
    request_body = PrivacyGrantRequestDto,
    responses((status = 201, description = "Granted", body = PrivacyCreatedDto),
              (status = 403, description = "Deployment owner only", body = ProblemDetails),
              (status = 409, description = "Already granted", body = ProblemDetails),
              (status = 422, description = "Unknown administrator or channel", body = ProblemDetails))
)]
pub async fn post_privacy_grant(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(b): AdminJson<PrivacyGrantRequestDto>,
) -> Result<Response, ApiError> {
    require_owner(&auth)?;
    let id = handling::grant_privacy_access(
        &state.privacy_db,
        auth.session.admin.id,
        &b.admin_email,
        b.channel_id,
        &b.reason,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(PrivacyCreatedDto { id })).into_response())
}

#[utoipa::path(
    post, path = "/api/admin/v1/privacy/grants/{id}/revoke", operation_id = "revokePrivacyGrant", tag = "admin",
    params(("id" = Uuid, Path, description = "Grant id")),
    responses((status = 204, description = "Revoked"),
              (status = 403, description = "Deployment owner only", body = ProblemDetails),
              (status = 404, description = "Unknown or revoked", body = ProblemDetails))
)]
pub async fn post_revoke_privacy_grant(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<StatusCode, ApiError> {
    require_owner(&auth)?;
    handling::revoke_privacy_access(&state.privacy_db, auth.session.admin.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
