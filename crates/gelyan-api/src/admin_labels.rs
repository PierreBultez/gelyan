//! Admin HTTP endpoints for carrier shipping labels (P1.4h,
//! `docs/specs/pickup-point-carriers.md §6`).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use gelyan_core::{
    LabelCarriers, LabelVoidMode, download_shipment_label, request_labels_for_orders,
    request_shipment_label, retry_shipment_label_versioned, void_shipment_label_versioned,
};
use gelyan_ext::{LabelReadiness, MediaStorage};
use gelyan_types::{GelyanError, ProblemDetails};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::admin::{AdminPickupScopeQuery, resolve_pickup_admin_scope};
use crate::error::{AdminJson, AdminPath};
use crate::labels_dto::{
    AdminLabelCarrierStatusDto, AdminLabelCarriersStatusResponseDto, AdminShipmentLabelDto,
    BulkLabelOutcomeDto, BulkOrderLabelsRequestDto, BulkOrderLabelsResponseDto,
    CreateShipmentLabelRequestDto, RetryShipmentLabelRequestDto, VoidShipmentLabelRequestDto,
    label_readiness_code, label_readiness_message_fr,
};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

/// PDF body schema for OpenAPI.
pub struct LabelPdfBody;

impl utoipa::PartialSchema for LabelPdfBody {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type};
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
            .into()
    }
}

impl ToSchema for LabelPdfBody {}

fn actor_name(auth: &AuthenticatedAdmin) -> String {
    format!(
        "{} {}",
        auth.session.admin.first_name, auth.session.admin.last_name
    )
    .trim()
    .to_owned()
}

fn require_label_role(auth: &AuthenticatedAdmin, instance: &str) -> Result<(), ApiError> {
    if !gelyan_core::can_manage_shipment_labels(&auth.session.admin.role_code) {
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: format!(
                "role '{}' cannot manage shipment labels (requires one of: {})",
                auth.session.admin.role_code,
                gelyan_core::SHIPMENT_LABEL_ROLES.join(", ")
            ),
        })
        .with_instance(instance));
    }
    Ok(())
}

fn media_storage(state: &AppState, instance: &str) -> Result<Arc<dyn MediaStorage>, ApiError> {
    state.registry.media_storage().ok_or_else(|| {
        ApiError::from(GelyanError::ServiceUnavailableCode {
            code: "label_storage_unavailable".to_owned(),
            message: "private label storage is unavailable".to_owned(),
        })
        .with_instance(instance)
    })
}

fn carriers(state: &AppState) -> LabelCarriers {
    LabelCarriers::from_registry(&state.registry)
}

fn label_dto(
    state: &AppState,
    record: &gelyan_core::ShipmentLabelRecord,
    can_manage: bool,
) -> AdminShipmentLabelDto {
    let portal_url = state
        .registry
        .shipping_carrier(&record.carrier_code)
        .and_then(|carrier| carrier.label_portal_url());
    AdminShipmentLabelDto::from_record(record, can_manage, portal_url)
}

/// Request a carrier label for one shipment (`POST /api/admin/v1/shipments/{id}/labels`).
///
/// The endpoint creates a `requested` label and a `shipping.create_label` job in one transaction;
/// no carrier call happens in the request. Every label is a separate job.
#[utoipa::path(
    post,
    path = "/api/admin/v1/shipments/{id}/labels",
    operation_id = "createAdminShipmentLabel",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Shipment UUID")),
    request_body = CreateShipmentLabelRequestDto,
    responses(
        (status = 201, description = "Label requested; a job generates it outside any transaction", body = AdminShipmentLabelDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing label permission or CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shipment not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Label already exists, configuration incomplete or shipment not labelable", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid weight, non-physical shipment or carrier without label support", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_shipment_label(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(shipment_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<CreateShipmentLabelRequestDto>,
) -> Result<(StatusCode, Json<AdminShipmentLabelDto>), ApiError> {
    let instance = format!("/api/admin/v1/shipments/{shipment_id}/labels");
    require_label_role(&auth, &instance)?;
    let record = request_shipment_label(
        &state.db,
        &carriers(&state),
        shipment_id,
        body.weight_grams,
        auth.session.admin.id,
        Some(&actor_name(&auth)),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    let dto = label_dto(&state, &record, true);
    Ok((StatusCode::CREATED, Json(dto)))
}

/// Explicitly retry an `uncertain` label (`POST /api/admin/v1/shipment-labels/{id}/retry`).
///
/// Gelyan never retries an uncertain label on its own. This endpoint requires an explicit
/// confirmation and records the operator, timestamp and optional note on the label and in the
/// order history before creating a new job. The `attempt_version` displayed by the Admin is
/// checked against the current row before any readiness work or new job: a stale dialog is refused
/// with `409 label_retry_not_allowed` and must be confirmed again (P14H-016).
#[utoipa::path(
    post,
    path = "/api/admin/v1/shipment-labels/{id}/retry",
    operation_id = "retryAdminShipmentLabel",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Shipment label UUID")),
    request_body = RetryShipmentLabelRequestDto,
    responses(
        (status = 200, description = "Label re-opened for a new attempt (audited)", body = AdminShipmentLabelDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing label permission or CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Label not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Label not uncertain, attempt changed since it was displayed (reload and confirm again), shipment not labelable or configuration incomplete", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Explicit confirmation missing or invalid reason", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_shipment_label_retry(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(label_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<RetryShipmentLabelRequestDto>,
) -> Result<Json<AdminShipmentLabelDto>, ApiError> {
    let instance = format!("/api/admin/v1/shipment-labels/{label_id}/retry");
    require_label_role(&auth, &instance)?;
    if !body.confirm {
        return Err(ApiError::from(GelyanError::Validation {
            code: "confirmation_required".to_owned(),
            message: "retrying an uncertain label requires an explicit confirmation".to_owned(),
            fields: Default::default(),
        })
        .with_instance(&instance));
    }
    let record = retry_shipment_label_versioned(
        &state.db,
        &carriers(&state),
        label_id,
        auth.session.admin.id,
        Some(&actor_name(&auth)),
        body.reason.as_deref(),
        Some(&body.attempt_version),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok(Json(label_dto(&state, &record, true)))
}

/// Void a created or uncertain label (`POST /api/admin/v1/shipment-labels/{id}/void`).
///
/// Chronopost calls the published `TrackingServiceWS.cancelSkybill` outside any transaction.
/// Mondial Relay has no published cancellation service: the operator confirms the cancellation on
/// the carrier portal (`mode = "portal"`). A voided label releases the active-label index and
/// removes only the tracking row it created; the parcel number and digest stay on the row. The
/// `attempt_version` displayed by the Admin is checked against the current row before any carrier
/// call, file deletion or tracking change: a stale dialog is refused with
/// `409 label_void_not_allowed` and must be confirmed again (P14H-016).
#[utoipa::path(
    post,
    path = "/api/admin/v1/shipment-labels/{id}/void",
    operation_id = "voidAdminShipmentLabel",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Shipment label UUID")),
    request_body = VoidShipmentLabelRequestDto,
    responses(
        (status = 200, description = "Label voided", body = AdminShipmentLabelDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing label permission or CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Label not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Label not voidable, attempt changed since it was displayed (reload and confirm again), carrier refused the cancellation or no cancellation service", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Explicit confirmation missing or invalid reason", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Cancellation or file deletion could not be confirmed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_shipment_label_void(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(label_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<VoidShipmentLabelRequestDto>,
) -> Result<Json<AdminShipmentLabelDto>, ApiError> {
    let instance = format!("/api/admin/v1/shipment-labels/{label_id}/void");
    require_label_role(&auth, &instance)?;
    let storage = media_storage(&state, &instance)?;
    let mode: LabelVoidMode = body.mode.into();
    let record = void_shipment_label_versioned(
        &state.db,
        &carriers(&state),
        storage.as_ref(),
        label_id,
        mode,
        body.confirm,
        auth.session.admin.id,
        Some(&actor_name(&auth)),
        body.reason.as_deref(),
        Some(&body.attempt_version),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok(Json(label_dto(&state, &record, true)))
}

/// Download a created label PDF (`GET /api/admin/v1/shipment-labels/{id}/file`).
///
/// The response is `Cache-Control: no-store`; the SHA-256 digest is verified **before** any byte
/// is sent. A mismatching digest refuses the download and logs an alert. A label not yet created
/// answers `409 label_not_ready`; a deleted file answers `409 label_file_deleted`.
#[utoipa::path(
    get,
    path = "/api/admin/v1/shipment-labels/{id}/file",
    operation_id = "downloadAdminShipmentLabelFile",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Shipment label UUID")),
    responses(
        (status = 200, description = "Label PDF", body = inline(LabelPdfBody), content_type = "application/pdf",
            headers(("Content-Disposition" = String, description = "Download filename"),
                    ("ETag" = String, description = "Quoted SHA-256 digest"))),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing label permission", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Label not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "urn:gelyan:error:label_not_ready, label_file_deleted or label_integrity_failed", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "Private label storage is unavailable (`label_storage_unavailable`)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_shipment_label_file(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(label_id): AdminPath<Uuid>,
) -> Result<Response, ApiError> {
    let instance = format!("/api/admin/v1/shipment-labels/{label_id}/file");
    require_label_role(&auth, &instance)?;
    let storage = media_storage(&state, &instance)?;
    let file = download_shipment_label(&state.db, storage.as_ref(), label_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    let safe_number: String = file
        .parcel_number
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let filename = if safe_number.is_empty() {
        format!("etiquette-{label_id}.pdf")
    } else {
        format!("etiquette-{safe_number}.pdf")
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
        .map_err(|_| {
            ApiError::from(GelyanError::Internal {
                message: "label filename could not be encoded".to_owned(),
            })
            .with_instance(&instance)
        })?;
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    let etag = HeaderValue::from_str(&format!("\"{}\"", file.sha256)).map_err(|_| {
        ApiError::from(GelyanError::Internal {
            message: "label digest could not be encoded".to_owned(),
        })
        .with_instance(&instance)
    })?;
    headers.insert(header::ETAG, etag);
    tracing::info!(
        label_id = %label_id,
        admin_id = %auth.session.admin.id,
        "shipment label file downloaded"
    );
    Ok((headers, file.bytes).into_response())
}

/// Bulk label generation from the orders list (`POST /api/admin/v1/orders/labels`).
///
/// Each eligible shipment gets its own transaction, job and report line; there is no grouped
/// carrier call. A second active label reports `already_exists`; unsupported carriers report
/// `not_supported`; any refusal reports `rejected` with a French reason.
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/labels",
    operation_id = "createAdminOrderLabelsBulk",
    tag = "admin",
    request_body = BulkOrderLabelsRequestDto,
    responses(
        (status = 200, description = "Per-shipment generation report", body = BulkOrderLabelsResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing label permission or CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Empty or too large selection", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_order_labels_bulk(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(body): AdminJson<BulkOrderLabelsRequestDto>,
) -> Result<Json<BulkOrderLabelsResponseDto>, ApiError> {
    let instance = "/api/admin/v1/orders/labels";
    require_label_role(&auth, instance)?;
    if body.order_ids.is_empty() || body.order_ids.len() > 100 {
        return Err(ApiError::from(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "select between 1 and 100 orders".to_owned(),
            fields: Default::default(),
        })
        .with_instance(instance));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut order_ids = Vec::with_capacity(body.order_ids.len());
    for id in body.order_ids {
        if seen.insert(id) {
            order_ids.push(id);
        }
    }
    let outcomes = request_labels_for_orders(
        &state.db,
        &carriers(&state),
        &order_ids,
        auth.session.admin.id,
        Some(&actor_name(&auth)),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(instance))?;
    let outcomes: Vec<BulkLabelOutcomeDto> = outcomes.into_iter().map(Into::into).collect();
    Ok(Json(BulkOrderLabelsResponseDto { outcomes }))
}

/// Label readiness of every label-capable carrier for the settings page.
///
/// Reports presence/absence of credentials only (never their value) plus sender and contract
/// readiness. It performs no carrier call.
#[utoipa::path(
    get,
    path = "/api/admin/v1/shipping/label-carriers/status",
    operation_id = "getAdminLabelCarriersStatus",
    tag = "admin",
    params(AdminPickupScopeQuery),
    responses(
        (status = 200, description = "Label readiness of registered carriers", body = AdminLabelCarriersStatusResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_label_carriers_status(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Query(query): Query<AdminPickupScopeQuery>,
) -> Result<Json<AdminLabelCarriersStatusResponseDto>, ApiError> {
    const INSTANCE: &str = "/api/admin/v1/shipping/label-carriers/status";
    let (channel_id, store_id) =
        resolve_pickup_admin_scope(&state.db, query.channel_id, query.store_id)
            .await
            .map_err(|err| ApiError::from(err).with_instance(INSTANCE))?;
    let mut out = Vec::new();
    for carrier in state.registry.shipping_carriers_vec() {
        if !carrier.supports_labels() {
            continue;
        }
        let readiness: LabelReadiness = carrier.label_readiness(channel_id, store_id).await;
        let status = readiness.status;
        out.push(AdminLabelCarrierStatusDto {
            carrier_code: carrier.code().to_owned(),
            carrier_title: carrier.title().to_owned(),
            config_module_id: carrier.pickup_config_module_id().map(str::to_owned),
            supported: true,
            ready: readiness.is_ready(),
            demo: status == gelyan_ext::LabelReadinessStatus::Demo,
            status: label_readiness_code(status).to_owned(),
            message: label_readiness_message_fr(status, carrier.code()).to_owned(),
            format: readiness.format.map(Into::into),
            credentials_present: readiness.credentials_present,
            sender_configured: readiness.sender_configured,
            product_code_configured: readiness.product_code_configured,
            supports_cancellation: carrier.supports_label_cancellation(),
        });
    }
    Ok(Json(AdminLabelCarriersStatusResponseDto { carriers: out }))
}
