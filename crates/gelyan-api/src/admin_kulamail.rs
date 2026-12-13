//! KulaMail connection settings, message follow-up and the signed callback route
//! (`docs/specs/kulamail-integration.md`).
//!
//! Connection routes belong to settings administrators. Keys travel in request bodies only and
//! no response, log line or error ever contains one.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use gelyan_core::mail::kulamail::connection::{
    ConnectionView, ConnectionsOverview, DomainState, SenderState, SenderTest,
};
use gelyan_core::mail::kulamail::{KulamailService, Mode, delivery};
use gelyan_core::{CONFIG_WRITE_ROLES, can_write_config, get_email_outbox_detail};
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::admin_mail::require_mail_queue_role;
use crate::dto::format_rfc3339;
use crate::error::{AdminJson, AdminPath};
use crate::mail_dto::{AdminMailDecisionBasisDto, AdminMailOutboxDetailDto};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum KulamailModeDto {
    Live,
    Test,
}

impl From<KulamailModeDto> for Mode {
    fn from(mode: KulamailModeDto) -> Self {
        match mode {
            KulamailModeDto::Live => Self::Live,
            KulamailModeDto::Test => Self::Test,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct KulamailEntityDto {
    pub id: Uuid,
    pub name: String,
}

/// Effective sender of a store of the connected legal entity.
#[derive(Debug, Serialize, ToSchema)]
pub struct KulamailSenderDto {
    pub store_id: Uuid,
    pub store_name: String,
    pub sender_email: Option<String>,
    /// KulaMail accepted the latest test of this exact address with the key in use.
    pub tested: bool,
    /// Same proof with the new key that waits to replace it.
    pub tested_with_waiting_key: bool,
    /// This store currently sends through KulaMail.
    pub in_use: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct KulamailTestDto {
    pub sender_email: String,
    /// `started` | `accepted` | `refused` | `uncertain`.
    pub outcome: String,
    pub failure_code: Option<String>,
    #[schema(value_type = String, format = DateTime)]
    pub started_at: String,
    /// Verified callback received for this very test.
    #[schema(value_type = Option<String>, format = DateTime)]
    pub callback_at: Option<String>,
    /// That callback was signed with the secret in use. Otherwise a new test is needed.
    pub callback_current: bool,
}

/// A connection without any credential: stored keys are only reported as present.
#[derive(Debug, Serialize, ToSchema)]
pub struct KulamailConnectionDto {
    pub id: Uuid,
    pub legal_entity_id: Uuid,
    pub legal_entity_name: String,
    pub mode: KulamailModeDto,
    /// `draft` | `active` | `retired`.
    pub status: String,
    pub space_id: String,
    pub space_name: String,
    /// Path to append to the public address of the API.
    pub callback_path: String,
    pub send_key_ready: bool,
    /// KulaMail refused the key in use during the latest test.
    pub send_key_refused: bool,
    pub send_key_waiting_for_test: bool,
    pub full_key_stored: bool,
    pub webhook_secret_stored: bool,
    /// Gelyan created the endpoint with the full-access key.
    pub webhook_registered: bool,
    /// Public address given when Gelyan registered the endpoint.
    pub callback_origin: Option<String>,
    #[schema(value_type = Option<String>, format = DateTime)]
    pub last_callback_at: Option<String>,
    #[schema(value_type = Option<String>, format = DateTime)]
    pub activated_at: Option<String>,
    /// A retired connection stays listed until its keys are erased, 30 days later.
    #[schema(value_type = Option<String>, format = DateTime)]
    pub retired_at: Option<String>,
    pub last_test: Option<KulamailTestDto>,
    pub senders: Vec<KulamailSenderDto>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct KulamailOverviewDto {
    /// Every KulaMail operation is disabled in demo mode.
    pub demo_mode: bool,
    /// Only a shop closed to customers may activate a test space.
    pub test_spaces_allowed: bool,
    pub legal_entities: Vec<KulamailEntityDto>,
    pub connections: Vec<KulamailConnectionDto>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct KulamailDomainDto {
    pub domain: String,
    /// `verified` | `pending` | `failed` | `missing`.
    pub status: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct KulamailConnectRequest {
    pub legal_entity_id: Uuid,
    pub mode: KulamailModeDto,
    /// Sending-access key of the space. Write-only.
    #[schema(write_only)]
    pub send_key: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct KulamailSendKeyRequest {
    #[schema(write_only)]
    pub key: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct KulamailFullKeyRequest {
    /// Full-access key of the same space. Omit it to remove the stored one.
    #[schema(write_only)]
    pub key: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct KulamailWebhookSecretRequest {
    #[schema(write_only)]
    pub secret: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct KulamailWebhookRequest {
    /// Public `https://` address that reaches this API.
    pub public_origin: String,
    /// Remove the webhook registered for this connection under another public address. Without it,
    /// such a webhook answers `409 webhook_address_in_use`.
    #[serde(default)]
    pub replace_address: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct KulamailTestRequest {
    pub store_id: Uuid,
    /// Sender address to prove before saving it. Omit it to test the saved one.
    pub sender_email: Option<String>,
    /// Mailbox controlled by the merchant, required in live mode and never stored.
    pub recipient: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct KulamailActivateRequest {
    /// Required for a test space, which does not deliver customer messages.
    #[serde(default)]
    pub accept_test_mode: bool,
    /// Active connection of this legal entity that the administrator agreed to retire, if any.
    /// Another one answers `409 connection_changed`.
    pub replaces: Option<Uuid>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AdminMailCloseRequest {
    /// One of the `close_bases` of the message.
    pub basis: AdminMailDecisionBasisDto,
    /// `revision` of the displayed detail. A message that changed since answers
    /// `409 delivery_changed`.
    pub revision: String,
}

impl From<SenderState> for KulamailSenderDto {
    fn from(v: SenderState) -> Self {
        Self {
            store_id: v.store_id,
            store_name: v.store_name,
            sender_email: v.sender_email,
            tested: v.tested,
            tested_with_waiting_key: v.tested_with_waiting_key,
            in_use: v.in_use,
        }
    }
}

impl From<SenderTest> for KulamailTestDto {
    fn from(v: SenderTest) -> Self {
        Self {
            sender_email: v.sender_email,
            outcome: v.outcome,
            failure_code: v.failure_code,
            started_at: format_rfc3339(v.started_at),
            callback_at: v.callback_at.map(format_rfc3339),
            callback_current: v.callback_current,
        }
    }
}

impl From<ConnectionView> for KulamailConnectionDto {
    fn from(v: ConnectionView) -> Self {
        Self {
            id: v.id,
            legal_entity_id: v.legal_entity_id,
            legal_entity_name: v.legal_entity_name,
            mode: match v.mode {
                Mode::Live => KulamailModeDto::Live,
                Mode::Test => KulamailModeDto::Test,
            },
            status: v.status,
            space_id: v.space_id,
            space_name: v.space_name,
            callback_path: v.callback_path,
            send_key_ready: v.send_key_ready,
            send_key_refused: v.send_key_refused,
            send_key_waiting_for_test: v.send_key_waiting_for_test,
            full_key_stored: v.full_key_stored,
            webhook_secret_stored: v.webhook_secret_stored,
            webhook_registered: v.webhook_registered,
            callback_origin: v.callback_origin,
            last_callback_at: v.last_callback_at.map(format_rfc3339),
            activated_at: v.activated_at.map(format_rfc3339),
            retired_at: v.retired_at.map(format_rfc3339),
            last_test: v.last_test.map(Into::into),
            senders: v.senders.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<ConnectionsOverview> for KulamailOverviewDto {
    fn from(v: ConnectionsOverview) -> Self {
        Self {
            demo_mode: v.demo_mode,
            test_spaces_allowed: v.test_spaces_allowed,
            legal_entities: v
                .legal_entities
                .into_iter()
                .map(|e| KulamailEntityDto {
                    id: e.id,
                    name: e.name,
                })
                .collect(),
            connections: v.connections.into_iter().map(Into::into).collect(),
        }
    }
}

fn domains_dto(v: Vec<DomainState>) -> Json<Vec<KulamailDomainDto>> {
    Json(
        v.into_iter()
            .map(|d| KulamailDomainDto {
                domain: d.domain,
                status: d.status,
            })
            .collect(),
    )
}

fn service(state: &AppState) -> Result<Arc<KulamailService>, ApiError> {
    state.kulamail.clone().ok_or_else(|| {
        GelyanError::ServiceUnavailable {
            message: "the KulaMail integration is not started".to_owned(),
        }
        .into()
    })
}

/// Settings administrators only. Returns the service with the acting administrator.
fn settings_service(
    state: &AppState,
    auth: &AuthenticatedAdmin,
) -> Result<(Arc<KulamailService>, Uuid), ApiError> {
    let admin = &auth.session.admin;
    if !can_write_config(&admin.role_code) {
        tracing::warn!(target: "gelyan::audit", admin_id = %admin.id, role = %admin.role_code,
            "KulaMail settings access rejected: insufficient role");
        return Err(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: format!(
                "KulaMail settings require one of: {}",
                CONFIG_WRITE_ROLES.join(", ")
            ),
        }
        .into());
    }
    Ok((service(state)?, admin.id))
}

#[utoipa::path(
    get, path = "/api/admin/v1/mail/kulamail", operation_id = "getAdminKulamail", tag = "admin",
    responses(
        (status = 200, description = "Connections and legal entities, without credentials", body = KulamailOverviewDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_kulamail(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
) -> Result<Json<KulamailOverviewDto>, ApiError> {
    let (service, _) = settings_service(&state, &auth)?;
    Ok(Json(service.overview().await?.into()))
}

#[utoipa::path(
    post, path = "/api/admin/v1/mail/kulamail/connections", operation_id = "connectAdminKulamail", tag = "admin",
    request_body = KulamailConnectRequest,
    responses(
        (status = 201, description = "Draft connection created after checking the key and its space", body = KulamailConnectionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Key refused, wrong mode or permission, space already connected, provider unreachable or demo mode", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Not a KulaMail key", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "KulaMail asked to slow down. See `Retry-After`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_connection(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(body): AdminJson<KulamailConnectRequest>,
) -> Result<(StatusCode, Json<KulamailConnectionDto>), ApiError> {
    let (service, actor) = settings_service(&state, &auth)?;
    let view = service
        .connect(
            actor,
            body.legal_entity_id,
            body.mode.into(),
            &body.send_key,
        )
        .await?;
    Ok((StatusCode::CREATED, Json(view.into())))
}

#[utoipa::path(
    put, path = "/api/admin/v1/mail/kulamail/connections/{id}/send-key", operation_id = "replaceAdminKulamailSendKey", tag = "admin",
    params(("id" = Uuid, Path)), request_body = KulamailSendKeyRequest,
    responses(
        (status = 200, description = "New key stored; the current one sends until a test proves it", body = KulamailConnectionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Key refused or from another space", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Not a KulaMail key", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "KulaMail asked to slow down. See `Retry-After`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_send_key(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<KulamailSendKeyRequest>,
) -> Result<Json<KulamailConnectionDto>, ApiError> {
    let (service, actor) = settings_service(&state, &auth)?;
    Ok(Json(
        service.replace_send_key(actor, id, &body.key).await?.into(),
    ))
}

#[utoipa::path(
    put, path = "/api/admin/v1/mail/kulamail/connections/{id}/full-key", operation_id = "setAdminKulamailFullKey", tag = "admin",
    params(("id" = Uuid, Path)), request_body = KulamailFullKeyRequest,
    responses(
        (status = 200, description = "Full-access key stored or removed", body = KulamailConnectionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Key refused or from another space", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Not a KulaMail key", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "KulaMail asked to slow down. See `Retry-After`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_full_key(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<KulamailFullKeyRequest>,
) -> Result<Json<KulamailConnectionDto>, ApiError> {
    let (service, actor) = settings_service(&state, &auth)?;
    Ok(Json(
        service
            .set_full_key(actor, id, body.key.as_deref())
            .await?
            .into(),
    ))
}

#[utoipa::path(
    put, path = "/api/admin/v1/mail/kulamail/connections/{id}/webhook-secret", operation_id = "setAdminKulamailWebhookSecret", tag = "admin",
    params(("id" = Uuid, Path)), request_body = KulamailWebhookSecretRequest,
    responses(
        (status = 200, description = "Signing secret stored", body = KulamailConnectionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Retired connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Not a signing secret", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_webhook_secret(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<KulamailWebhookSecretRequest>,
) -> Result<Json<KulamailConnectionDto>, ApiError> {
    let (service, actor) = settings_service(&state, &auth)?;
    Ok(Json(
        service
            .set_webhook_secret(actor, id, &body.secret)
            .await?
            .into(),
    ))
}

#[utoipa::path(
    post, path = "/api/admin/v1/mail/kulamail/connections/{id}/webhook", operation_id = "registerAdminKulamailWebhook", tag = "admin",
    params(("id" = Uuid, Path)), request_body = KulamailWebhookRequest,
    responses(
        (status = 200, description = "Callback endpoint created or replaced in the space", body = KulamailConnectionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Full-access key required, registration already running, webhook under another address, or refused by the provider", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "The address is not a public https:// origin", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "KulaMail asked to slow down. See `Retry-After`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_webhook(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<KulamailWebhookRequest>,
) -> Result<Json<KulamailConnectionDto>, ApiError> {
    let (service, actor) = settings_service(&state, &auth)?;
    Ok(Json(
        service
            .register_webhook(actor, id, &body.public_origin, body.replace_address)
            .await?
            .into(),
    ))
}

#[utoipa::path(
    get, path = "/api/admin/v1/mail/kulamail/connections/{id}/domains", operation_id = "getAdminKulamailDomains", tag = "admin",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "Verification state of the sender domains", body = [KulamailDomainDto]),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Full-access key required, or refused by the provider", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "KulaMail asked to slow down. See `Retry-After`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_domains(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<Vec<KulamailDomainDto>>, ApiError> {
    let (service, _) = settings_service(&state, &auth)?;
    Ok(domains_dto(service.domains(id).await?))
}

#[utoipa::path(
    post, path = "/api/admin/v1/mail/kulamail/connections/{id}/domains/verify", operation_id = "verifyAdminKulamailDomains", tag = "admin",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "State after asking the provider to check the DNS records", body = [KulamailDomainDto]),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Full-access key required, or refused by the provider", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "KulaMail asked to slow down. See `Retry-After`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_verify_domains(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<Vec<KulamailDomainDto>>, ApiError> {
    let (service, actor) = settings_service(&state, &auth)?;
    Ok(domains_dto(service.verify_domains(actor, id).await?))
}

#[utoipa::path(
    post, path = "/api/admin/v1/mail/kulamail/connections/{id}/test", operation_id = "testAdminKulamail", tag = "admin",
    params(("id" = Uuid, Path)), request_body = KulamailTestRequest,
    responses(
        (status = 200, description = "Test finished; read `last_test.outcome`", body = KulamailConnectionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Key refused, wrong space, provider unreachable or demo mode", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Store outside the entity, invalid sender or missing recipient", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "KulaMail asked to slow down. See `Retry-After`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_test(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<KulamailTestRequest>,
) -> Result<Json<KulamailConnectionDto>, ApiError> {
    let (service, actor) = settings_service(&state, &auth)?;
    Ok(Json(
        service
            .test(
                actor,
                id,
                body.store_id,
                body.sender_email.as_deref(),
                body.recipient.as_deref(),
            )
            .await?
            .into(),
    ))
}

#[utoipa::path(
    post, path = "/api/admin/v1/mail/kulamail/connections/{id}/activate", operation_id = "activateAdminKulamail", tag = "admin",
    params(("id" = Uuid, Path)), request_body = KulamailActivateRequest,
    responses(
        (status = 200, description = "Connection active; the previous one of this entity is retired", body = KulamailConnectionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Not tested, a sender in use is not tested, test space refused or not confirmed, or another connection is active", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_activate(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<KulamailActivateRequest>,
) -> Result<Json<KulamailConnectionDto>, ApiError> {
    let (service, actor) = settings_service(&state, &auth)?;
    Ok(Json(
        service
            .activate(actor, id, body.accept_test_mode, body.replaces)
            .await?
            .into(),
    ))
}

#[utoipa::path(
    post, path = "/api/admin/v1/mail/kulamail/connections/{id}/retire", operation_id = "retireAdminKulamail", tag = "admin",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "Connection retired"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "A store still sends through this connection", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_retire(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<StatusCode, ApiError> {
    let (service, actor) = settings_service(&state, &auth)?;
    service.retire(actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post, path = "/api/admin/v1/mail/outbox/{id}/check", operation_id = "checkAdminMailOutboxItem", tag = "admin",
    params(("id" = Uuid, Path, description = "Delivery intent UUID")),
    responses(
        (status = 200, description = "State after the lookup", body = AdminMailOutboxDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found, or never sent through KulaMail", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Full-access key required or refused, address erased, provider unreachable or demo mode", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Just checked, lookups paused or limited, or KulaMail asked to slow down. See `Retry-After`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "The KulaMail integration is not started", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_check_message(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminMailOutboxDetailDto>, ApiError> {
    require_mail_queue_role(&auth, "/api/admin/v1/mail/outbox/{id}/check")?;
    // Same visibility as the message itself: archived and privacy messages stay out of reach.
    get_email_outbox_detail(&state.db, id).await?;
    service(&state)?.check_now(id).await?;
    tracing::info!(target: "gelyan::audit", admin_id = %auth.session.admin.id, email_id = %id,
        "mail delivery status checked");
    Ok(Json(get_email_outbox_detail(&state.db, id).await?.into()))
}

#[utoipa::path(
    post, path = "/api/admin/v1/mail/outbox/{id}/close", operation_id = "closeAdminMailOutboxItem", tag = "admin",
    params(("id" = Uuid, Path, description = "Delivery intent UUID")), request_body = AdminMailCloseRequest,
    responses(
        (status = 200, description = "Decision recorded; the delivery facts are unchanged", body = AdminMailOutboxDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "This message does not wait for a decision, changed since it was displayed, or its facts contradict this reason", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "This reason does not close a message", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_close_message(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<AdminMailCloseRequest>,
) -> Result<Json<AdminMailOutboxDetailDto>, ApiError> {
    require_mail_queue_role(&auth, "/api/admin/v1/mail/outbox/{id}/close")?;
    get_email_outbox_detail(&state.db, id).await?;
    delivery::close_email(
        &state.db,
        id,
        auth.session.admin.id,
        body.basis.into(),
        &body.revision,
    )
    .await?;
    Ok(Json(get_email_outbox_detail(&state.db, id).await?.into()))
}

/// Signed provider callback. The answer is sent after the event is committed. Like the Stripe
/// webhook, this route follows the provider's contract and stays out of the OpenAPI document.
pub async fn post_callback(
    State(state): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let refused = || GelyanError::Unauthorized {
        message: "callback signature refused".to_owned(),
    };
    let token = Uuid::parse_str(&token).map_err(|_| refused())?;
    let signature = headers
        .get("mailler-signature")
        .and_then(|value| value.to_str().ok())
        .ok_or_else(refused)?;
    service(&state)?
        .receive_callback(token, signature, &body, OffsetDateTime::now_utc())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
