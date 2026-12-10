//! Admin HTTP endpoints for the P1.3a transactional mail queue (delivery-intent monitoring
//! and safe manual retry), `docs/specs/withdrawal-privacy-and-transactional-emails.md` §4.

use axum::Json;
use axum::extract::State;
use gelyan_core::{
    EmailOutboxFilter, get_email_outbox_detail, list_email_outbox, retry_email_outbox,
};
use gelyan_types::ProblemDetails;
use uuid::Uuid;

use crate::error::{AdminPath, AdminQuery};
use crate::mail_dto::{
    AdminMailOutboxDetailDto, AdminMailOutboxListResponseDto, AdminMailOutboxQuery,
};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

/// List the transactional mail delivery queue (newest first), optionally filtered.
#[utoipa::path(
    get,
    path = "/api/admin/v1/mail/outbox",
    operation_id = "listAdminMailOutbox",
    tag = "admin",
    params(AdminMailOutboxQuery),
    responses(
        (status = 200, description = "Mail delivery queue", body = AdminMailOutboxListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid query parameter", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_mail_outbox(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<AdminMailOutboxQuery>,
) -> Result<Json<AdminMailOutboxListResponseDto>, ApiError> {
    let instance = "/api/admin/v1/mail/outbox";
    let filter = EmailOutboxFilter {
        status: query.status,
        template: query.template,
        q: query.q,
        limit: query.limit,
        offset: query.offset,
    };
    let page = list_email_outbox(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(page.into()))
}

/// Get one delivery intent with its full state (status, attempts, handoff time, sanitized
/// failure category, transport).
#[utoipa::path(
    get,
    path = "/api/admin/v1/mail/outbox/{id}",
    operation_id = "getAdminMailOutboxItem",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Delivery intent UUID")),
    responses(
        (status = 200, description = "Delivery intent detail", body = AdminMailOutboxDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_mail_outbox_item(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminMailOutboxDetailDto>, ApiError> {
    let instance = format!("/api/admin/v1/mail/outbox/{id}");
    let detail = get_email_outbox_detail(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok(Json(detail.into()))
}

/// Safe manual retry of a `failed` or « à vérifier » (`uncertain`) delivery.
///
/// The message is re-dispatched with the SAME stable `message_id` (transport-side
/// deduplication on an uncertain handoff) and the business action is never repeated.
/// `sent` rows and rows still in flight are rejected with `409`.
#[utoipa::path(
    post,
    path = "/api/admin/v1/mail/outbox/{id}/retry",
    operation_id = "retryAdminMailOutboxItem",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Delivery intent UUID")),
    responses(
        (status = 200, description = "Retry enqueued", body = AdminMailOutboxDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Not retryable (already sent or in flight)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_retry_mail_outbox_item(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminMailOutboxDetailDto>, ApiError> {
    let instance = format!("/api/admin/v1/mail/outbox/{id}/retry");
    let detail = retry_email_outbox(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok(Json(detail.into()))
}
