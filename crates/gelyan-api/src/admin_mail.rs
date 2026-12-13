//! Admin HTTP endpoints for the P1.3a transactional mail queue (delivery-intent monitoring,
//! operator alert and safe manual retry), `docs/specs/withdrawal-privacy-and-transactional-emails.md` §4.
//!
//! Access is restricted to [`MAIL_QUEUE_ROLES`] (`super_admin`, `admin`): the queue exposes
//! recipient addresses and private delivery diagnostics, and a retry re-sends a customer
//! message. A search term (possibly an address) only travels in a request body.

use axum::Json;
use axum::extract::State;
use gelyan_core::{
    EmailOutboxFilter, MAIL_QUEUE_ROLES, can_manage_mail_queue, get_email_outbox_detail,
    list_email_outbox, mail_delivery_health, retry_email_outbox,
};
use gelyan_types::{GelyanError, ProblemDetails};
use uuid::Uuid;

use crate::error::{AdminJson, AdminPath, AdminQuery};
use crate::mail_dto::{
    AdminMailHealthDto, AdminMailOutboxDetailDto, AdminMailOutboxListResponseDto,
    AdminMailOutboxQuery, AdminMailOutboxSearchRequest, AdminMailRetryRequest,
};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

pub(crate) fn require_mail_queue_role(
    auth: &AuthenticatedAdmin,
    instance: &str,
) -> Result<(), ApiError> {
    if can_manage_mail_queue(&auth.session.admin.role_code) {
        return Ok(());
    }
    tracing::warn!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        role = %auth.session.admin.role_code,
        instance = instance,
        "mail queue access rejected: insufficient role"
    );
    Err(ApiError::from(GelyanError::ForbiddenCode {
        code: "insufficient_role".to_owned(),
        message: format!(
            "role '{}' cannot access the transactional mail queue (requires one of: {})",
            auth.session.admin.role_code,
            MAIL_QUEUE_ROLES.join(", ")
        ),
    })
    .with_instance(instance))
}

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
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header or insufficient role (requires admin or super_admin)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 400, description = "Malformed or unknown query parameter (a search term is never accepted in the URL)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid filter value (unknown status or template)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_mail_outbox(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<AdminMailOutboxQuery>,
) -> Result<Json<AdminMailOutboxListResponseDto>, ApiError> {
    let instance = "/api/admin/v1/mail/outbox";
    require_mail_queue_role(&auth, instance)?;
    let filter = EmailOutboxFilter {
        status: query.status,
        template: query.template,
        q: None,
        store_id: query.store_id,
        order_id: query.order_id,
        state: query.state,
        attention: query.attention,
        limit: query.limit,
        offset: query.offset,
    };
    let page = list_email_outbox(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(page.into()))
}

/// Search the queue by recipient address, message id or business reference. The term is sent
/// in the body so that a customer address never appears in a URL.
#[utoipa::path(
    post,
    path = "/api/admin/v1/mail/outbox/search",
    operation_id = "searchAdminMailOutbox",
    tag = "admin",
    request_body = AdminMailOutboxSearchRequest,
    responses(
        (status = 200, description = "Matching deliveries", body = AdminMailOutboxListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header or insufficient role (requires admin or super_admin)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 400, description = "Malformed JSON body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 415, description = "Body is not application/json", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid filter (unknown field, status or template, search term over 100 characters)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_search_mail_outbox(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(body): AdminJson<AdminMailOutboxSearchRequest>,
) -> Result<Json<AdminMailOutboxListResponseDto>, ApiError> {
    let instance = "/api/admin/v1/mail/outbox/search";
    require_mail_queue_role(&auth, instance)?;
    let filter = EmailOutboxFilter {
        status: body.status,
        template: body.template,
        q: body.q,
        store_id: body.store_id,
        order_id: body.order_id,
        state: body.state,
        attention: body.attention,
        limit: body.limit,
        offset: body.offset,
    };
    let page = list_email_outbox(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(page.into()))
}

/// Delivery health indicator (operator alert while order intake continues).
#[utoipa::path(
    get,
    path = "/api/admin/v1/mail/health",
    operation_id = "getAdminMailHealth",
    tag = "admin",
    responses(
        (status = 200, description = "Delivery health", body = AdminMailHealthDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header or insufficient role (requires admin or super_admin)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_mail_health(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
) -> Result<Json<AdminMailHealthDto>, ApiError> {
    let instance = "/api/admin/v1/mail/health";
    require_mail_queue_role(&auth, instance)?;
    let health = mail_delivery_health(&state.db)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(health.into()))
}

/// Get one delivery intent with its full state.
#[utoipa::path(
    get,
    path = "/api/admin/v1/mail/outbox/{id}",
    operation_id = "getAdminMailOutboxItem",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Delivery intent UUID")),
    responses(
        (status = 200, description = "Delivery intent detail", body = AdminMailOutboxDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header or insufficient role (requires admin or super_admin)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 400, description = "Malformed delivery intent id", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_mail_outbox_item(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminMailOutboxDetailDto>, ApiError> {
    let instance = format!("/api/admin/v1/mail/outbox/{id}");
    require_mail_queue_role(&auth, &instance)?;
    let detail = get_email_outbox_detail(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok(Json(detail.into()))
}

/// Safe manual retry of a `failed` or « à vérifier » (`uncertain`) delivery.
///
/// The retry is reserved atomically (one active job per intent): a concurrent request gets
/// `409 not_retryable`, a `sent` intent `409 already_sent`. The message keeps its stable
/// `message_id` and the business action is never repeated. When the effective relay changed
/// since an uncertain attempt, a retry without `accept_relay_change: true` sends nothing and
/// returns the intent to « à vérifier » (`relay_changed`, `requires_relay_decision`).
#[utoipa::path(
    post,
    path = "/api/admin/v1/mail/outbox/{id}/retry",
    operation_id = "retryAdminMailOutboxItem",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Delivery intent UUID")),
    request_body = AdminMailRetryRequest,
    responses(
        (status = 200, description = "Retry reserved", body = AdminMailOutboxDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header or insufficient role (requires admin or super_admin)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Already sent, not retryable (in flight or concurrent retry), address refused or blocked (`recipient_refused`), or a confirmation is required first (`provider_outcome_unresolved`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 400, description = "Malformed delivery intent id or JSON body", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 415, description = "Body is not application/json", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Unknown body field", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_retry_mail_outbox_item(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<AdminMailRetryRequest>,
) -> Result<Json<AdminMailOutboxDetailDto>, ApiError> {
    let instance = format!("/api/admin/v1/mail/outbox/{id}/retry");
    require_mail_queue_role(&auth, &instance)?;
    let detail = retry_email_outbox(
        &state.db,
        id,
        auth.session.admin.id,
        body.accept_relay_change,
        body.basis.map(Into::into),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        email_id = %id,
        accept_relay_change = body.accept_relay_change,
        "mail delivery retry reserved"
    );
    Ok(Json(detail.into()))
}
