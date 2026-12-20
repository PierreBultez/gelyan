//! Admin HTTP endpoints for Shipments, Invoices, Credit Memos & Refunds (Sprint P1.2a,
//! `docs/specs/invoicing-and-credit-memos.md §9.1`).

use std::collections::{BTreeMap, HashMap};
use std::str::FromStr;

use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use gelyan_core::accounting::facturx::download_pdf;
use gelyan_core::invoicing::create_credit_memo_for_case;
use gelyan_core::{
    AdminCreditMemoListFilter, AdminInvoiceListFilter, ConfirmPaymentRefundInput,
    CreateCreditMemoInput, CreateShipmentInput, CreditMemoAdjustmentInput, CreditMemoItemInput,
    InvoiceItemInput, IssueInvoiceInput, LabelCarriers, LabelStatus, ShipmentDetail,
    ShipmentItemInput, ShipmentLabelRecord, ShipmentTrackInput, TransitionShipmentInput,
    add_shipment_track, cancel_order_items_pre_invoice, confirm_payment_refund, create_shipment,
    delete_shipment_track, get_credit_memo, get_invoice, issue_invoice, label_recipient_preview,
    list_credit_memos, list_invoices, list_order_credit_memos, list_order_invoices,
    list_order_shipment_labels, list_order_shipments, list_shipment_labels, retry_payment_refund,
    suggested_label_weight_grams, suggested_label_weights_for_order, transition_shipment,
};
use gelyan_ext::{AccountingDocumentKind, LabelReadiness};
use gelyan_types::{GelyanError, ProblemDetails};
use rust_decimal::Decimal;
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::error::{AdminJson, AdminPath, AdminQuery};
use crate::invoicing_dto::{
    AdminCreditMemoDetailDto, AdminCreditMemoListResponseDto, AdminCreditMemoRefundDto,
    AdminInvoiceDetailDto, AdminInvoiceListResponseDto, AdminOrderCreditMemosResponseDto,
    AdminOrderInvoicesResponseDto, AdminOrderShipmentsResponseDto, AdminShipmentDetailDto,
    AdminShipmentTrackDto, CancelAdminOrderItemsRequestDto, ConfirmPaymentRefundRequestDto,
    CreateAdminCreditMemoRequestDto, CreateAdminShipmentRequestDto, IssueAdminInvoiceRequestDto,
    ShipmentTrackInputDto, TransitionAdminShipmentRequestDto,
};
use crate::labels_dto::{
    AdminLabelCapabilityDto, AdminLabelRecipientDto, AdminShipmentLabelDto, label_retry_allowed,
};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

fn parse_decimal(raw: &str, field: &str) -> Result<Decimal, GelyanError> {
    Decimal::from_str(raw.trim()).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec!["must be a valid decimal string".to_owned()],
        );
        GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!("invalid decimal value for {field}"),
            fields,
        }
    })
}

fn parse_opt_rfc3339(
    raw: Option<&str>,
    field: &str,
) -> Result<Option<OffsetDateTime>, GelyanError> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    OffsetDateTime::parse(val, &Rfc3339).map(Some).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec!["must be a valid RFC 3339 timestamp".to_owned()],
        );
        GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!("invalid RFC 3339 timestamp for {field}"),
            fields,
        }
    })
}

fn admin_actor_name(auth: &AuthenticatedAdmin) -> String {
    format!(
        "{} {}",
        auth.session.admin.first_name, auth.session.admin.last_name
    )
    .trim()
    .to_owned()
}

// ============================================================================
// Shipments Endpoints
// ============================================================================

/// List all shipments (with items & tracking numbers) for an order.
#[utoipa::path(
    get,
    path = "/api/admin/v1/orders/{order_id}/shipments",
    operation_id = "listAdminOrderShipments",
    tag = "admin",
    params(("order_id" = Uuid, Path, description = "Order UUID")),
    responses(
        (status = 200, description = "Order shipments", body = AdminOrderShipmentsResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_order_shipments(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(order_id): AdminPath<Uuid>,
) -> Result<Json<AdminOrderShipmentsResponseDto>, ApiError> {
    let instance = format!("/api/admin/v1/orders/{order_id}/shipments");
    let items = list_order_shipments(&state.db, order_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    let order_scope: Option<(Uuid, Uuid)> =
        sqlx::query_as("SELECT channel_id, store_id FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|err| {
                ApiError::from(GelyanError::Internal {
                    message: format!("orders database error: {err}"),
                })
                .with_instance(&instance)
            })?;
    let labels = list_order_shipment_labels(&state.db, order_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    let weights = suggested_label_weights_for_order(&state.db, order_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    let (channel_id, store_id) = order_scope.unwrap_or((Uuid::nil(), Uuid::nil()));
    // One projector per request: readiness is resolved once per carrier for this order scope
    // (P14H-031), so polling a multi-shipment order does not repeat the same carrier reads.
    let mut projector = LabelProjector::new(&state, &auth, channel_id, store_id);

    let mut enriched = Vec::with_capacity(items.len());
    for detail in items {
        let shipment_labels: &[ShipmentLabelRecord] =
            labels.get(&detail.id).map_or(&[], Vec::as_slice);
        let suggested = weights.get(&detail.id).copied().unwrap_or(0);
        enriched.push(projector.project(detail, shipment_labels, suggested).await);
    }
    Ok(Json(AdminOrderShipmentsResponseDto { items: enriched }))
}

/// Carrier readiness and metadata resolved once per carrier for one request scope.
#[derive(Clone)]
struct CarrierLabelReadiness {
    supported: bool,
    supports_cancellation: bool,
    portal_url: Option<&'static str>,
    readiness: LabelReadiness,
}

/// Shared label projection of the order shipments list and of the create/transition enrichment
/// (P1.4h, P14H-031). Readiness is cached per carrier for the request scope, and the effective
/// `retry_allowed` flag reflects the shipment status and readiness (P14H-023).
struct LabelProjector<'a> {
    state: &'a AppState,
    carriers: LabelCarriers,
    can_manage: bool,
    can_see_customer_data: bool,
    channel_id: Uuid,
    store_id: Uuid,
    readiness: HashMap<String, CarrierLabelReadiness>,
}

impl<'a> LabelProjector<'a> {
    fn new(
        state: &'a AppState,
        auth: &AuthenticatedAdmin,
        channel_id: Uuid,
        store_id: Uuid,
    ) -> Self {
        let role = auth.session.admin.role_code.as_str();
        Self {
            state,
            carriers: LabelCarriers::from_registry(&state.registry),
            can_manage: gelyan_core::can_manage_shipment_labels(role),
            can_see_customer_data: gelyan_core::accounts::admin::can_manage_customers(role),
            channel_id,
            store_id,
            readiness: HashMap::new(),
        }
    }

    /// Resolve and cache the carrier readiness for this request scope (one resolution per carrier).
    async fn carrier(&mut self, carrier_code: &str) -> CarrierLabelReadiness {
        if let Some(cached) = self.readiness.get(carrier_code) {
            return cached.clone();
        }
        let carrier = self.carriers.get(carrier_code);
        let supported = carrier.as_ref().is_some_and(|c| c.supports_labels());
        let supports_cancellation = carrier
            .as_ref()
            .is_some_and(|c| c.supports_label_cancellation());
        let portal_url = carrier.as_ref().and_then(|c| c.label_portal_url());
        let readiness = match carrier.as_ref() {
            Some(carrier) if supported => {
                carrier
                    .label_readiness(self.channel_id, self.store_id)
                    .await
            }
            _ => LabelReadiness::not_supported(),
        };
        let resolved = CarrierLabelReadiness {
            supported,
            supports_cancellation,
            portal_url,
            readiness,
        };
        self.readiness
            .insert(carrier_code.to_owned(), resolved.clone());
        resolved
    }

    async fn project(
        &mut self,
        detail: ShipmentDetail,
        shipment_labels: &[ShipmentLabelRecord],
        suggested: i64,
    ) -> AdminShipmentDetailDto {
        let carrier = self.carrier(&detail.carrier_code).await;
        let has_active_label = shipment_labels.iter().any(|label| {
            matches!(
                label.status,
                LabelStatus::Requested | LabelStatus::Created | LabelStatus::Uncertain
            )
        });
        let label_capability = AdminLabelCapabilityDto::from_readiness(
            &detail.carrier_code,
            carrier.supported,
            carrier.supports_cancellation,
            &carrier.readiness,
            self.can_manage,
            detail.status.as_str(),
            has_active_label,
        );
        // `retry_shipment_label` refuses a terminal shipment or an unready carrier: the button
        // must match so an operator cannot confirm an action doomed to a 409 (P14H-023).
        let shipment_labelable =
            matches!(detail.status.as_str(), "created" | "shipped" | "in_transit");
        let labels = shipment_labels
            .iter()
            .map(|record| {
                AdminShipmentLabelDto::from_record(record, self.can_manage, carrier.portal_url)
                    .with_retry_allowed(label_retry_allowed(
                        record,
                        self.can_manage,
                        shipment_labelable,
                        carrier.supported,
                        &carrier.readiness,
                    ))
            })
            .collect();
        let label_recipient = label_recipient_preview(&self.state.db, detail.id)
            .await
            .ok()
            .map(|preview| {
                AdminLabelRecipientDto::from_preview(&preview, self.can_see_customer_data)
            });
        let base: AdminShipmentDetailDto = detail.into();
        base.with_labels(labels, label_capability, label_recipient, suggested)
    }
}

/// Enrich one shipment returned by a create/transition call with the same label information as
/// the order shipments list (capability, recipient preview, labels and suggested weight).
///
/// The mutation already committed: a read failure here must never turn the response into an error
/// (P14H-035). The validated detail is returned with labels marked temporarily unavailable and the
/// Admin reloads the shipment list.
async fn enrich_shipment(
    state: &AppState,
    auth: &AuthenticatedAdmin,
    detail: ShipmentDetail,
    instance: &str,
) -> AdminShipmentDetailDto {
    match enrich_shipment_inner(state, auth, &detail).await {
        Ok(enriched) => enriched,
        Err(error) => {
            tracing::warn!(
                instance,
                error = ?error,
                "shipment label enrichment failed after a committed mutation; returning the base detail"
            );
            degraded_shipment(detail)
        }
    }
}

async fn enrich_shipment_inner(
    state: &AppState,
    auth: &AuthenticatedAdmin,
    detail: &ShipmentDetail,
) -> Result<AdminShipmentDetailDto, GelyanError> {
    let order_scope: (Uuid, Uuid) =
        sqlx::query_as("SELECT channel_id, store_id FROM orders WHERE id = $1")
            .bind(detail.order_id)
            .fetch_optional(&state.db)
            .await
            .map_err(|err| GelyanError::Internal {
                message: format!("orders database error: {err}"),
            })?
            .unwrap_or((Uuid::nil(), Uuid::nil()));
    let shipment_labels = list_shipment_labels(&state.db, detail.id).await?;
    let suggested = suggested_label_weight_grams(&state.db, detail.id)
        .await
        .unwrap_or(0);
    let mut projector = LabelProjector::new(state, auth, order_scope.0, order_scope.1);
    Ok(projector
        .project(detail.clone(), &shipment_labels, suggested)
        .await)
}

/// Validated shipment detail without its optional label projection (P14H-035).
fn degraded_shipment(detail: ShipmentDetail) -> AdminShipmentDetailDto {
    let base: AdminShipmentDetailDto = detail.into();
    base.with_labels(
        Vec::new(),
        AdminLabelCapabilityDto::unavailable_after_mutation(),
        None,
        0,
    )
}

/// Create a full or partial shipment for an order (deducts stock in ascending `product_id` order).
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{order_id}/shipments",
    operation_id = "createAdminOrderShipment",
    tag = "admin",
    params(("order_id" = Uuid, Path, description = "Order UUID")),
    request_body = CreateAdminShipmentRequestDto,
    responses(
        (status = 201, description = "Shipment created", body = AdminShipmentDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Order not shippable or qty exceeds remaining", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error or virtual item", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_order_shipment(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(order_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<CreateAdminShipmentRequestDto>,
) -> Result<(StatusCode, Json<AdminShipmentDetailDto>), ApiError> {
    let instance = format!("/api/admin/v1/orders/{order_id}/shipments");
    let items = match body.items {
        Some(list) => {
            let mut parsed = Vec::with_capacity(list.len());
            for item in list {
                let qty = parse_decimal(&item.qty, "items.qty")
                    .map_err(|err| ApiError::from(err).with_instance(&instance))?;
                parsed.push(ShipmentItemInput {
                    order_item_id: item.order_item_id,
                    qty,
                });
            }
            Some(parsed)
        }
        None => None,
    };

    let input = CreateShipmentInput {
        items,
        source_code: body.source_code,
        carrier_code: body.carrier_code,
        method_code: body.method_code,
        mark_as_shipped: body.mark_as_shipped,
        tracks: body
            .tracks
            .into_iter()
            .map(|t| ShipmentTrackInput {
                carrier_code: t.carrier_code,
                tracking_number: t.tracking_number,
                tracking_url: t.tracking_url,
            })
            .collect(),
        comment: body.comment,
        actor_admin_id: Some(auth.session.admin.id),
        actor_name: Some(admin_actor_name(&auth)),
    };

    let detail = create_shipment(&state.privacy_db, order_id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    // The shipment is committed: the label projection is best effort (P14H-035).
    let enriched = enrich_shipment(&state, &auth, detail, &instance).await;
    Ok((StatusCode::CREATED, Json(enriched)))
}

/// Transition a shipment's status (`shipped`, `in_transit`, `delivered`, `returned`, `canceled`).
#[utoipa::path(
    post,
    path = "/api/admin/v1/shipments/{id}/transition",
    operation_id = "transitionAdminShipment",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Shipment UUID")),
    request_body = TransitionAdminShipmentRequestDto,
    responses(
        (status = 200, description = "Shipment transitioned", body = AdminShipmentDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shipment not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Invalid shipment transition", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_transition_shipment(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<TransitionAdminShipmentRequestDto>,
) -> Result<Json<AdminShipmentDetailDto>, ApiError> {
    let instance = format!("/api/admin/v1/shipments/{id}/transition");
    let delivered_at = parse_opt_rfc3339(body.delivered_at.as_deref(), "delivered_at")
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;

    let input = TransitionShipmentInput {
        status: body.status.into(),
        delivered_at,
        comment: body.comment,
        actor_admin_id: Some(auth.session.admin.id),
        actor_name: Some(admin_actor_name(&auth)),
    };

    let detail = transition_shipment(&state.privacy_db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    // The transition is committed: the label projection is best effort (P14H-035).
    let enriched = enrich_shipment(&state, &auth, detail, &instance).await;
    Ok(Json(enriched))
}

/// Add a tracking number to a shipment.
#[utoipa::path(
    post,
    path = "/api/admin/v1/shipments/{id}/tracks",
    operation_id = "addAdminShipmentTrack",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Shipment UUID")),
    request_body = ShipmentTrackInputDto,
    responses(
        (status = 201, description = "Tracking number added", body = AdminShipmentTrackDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shipment not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Shipment does not accept tracking updates", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_shipment_track(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<ShipmentTrackInputDto>,
) -> Result<(StatusCode, Json<AdminShipmentTrackDto>), ApiError> {
    let instance = format!("/api/admin/v1/shipments/{id}/tracks");
    let input = ShipmentTrackInput {
        carrier_code: body.carrier_code,
        tracking_number: body.tracking_number,
        tracking_url: body.tracking_url,
    };
    let track = add_shipment_track(&state.privacy_db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok((StatusCode::CREATED, Json(track.into())))
}

/// Remove a manually entered tracking number from a shipment before delivery.
///
/// A tracking row added by a shipping label (`source_label_id`) is refused with
/// `409 label_tracking_locked`: only voiding the label removes it (P14H-014).
#[utoipa::path(
    delete,
    path = "/api/admin/v1/shipments/{id}/tracks/{track_id}",
    operation_id = "deleteAdminShipmentTrack",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Shipment UUID"),
        ("track_id" = Uuid, Path, description = "Shipment track UUID")
    ),
    responses(
        (status = 204, description = "Tracking number removed"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Shipment or track not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Shipment no longer allows removing tracks, or the tracking row was added by a label (`label_tracking_locked`)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_shipment_track_handler(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath((id, track_id)): AdminPath<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let instance = format!("/api/admin/v1/shipments/{id}/tracks/{track_id}");
    delete_shipment_track(&state.privacy_db, id, track_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Invoices Endpoints
// ============================================================================

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AdminInvoiceListQuery {
    pub q: Option<String>,
    pub legal_entity_id: Option<Uuid>,
    pub issued_from: Option<String>,
    pub issued_to: Option<String>,
    pub pdf_ready: Option<bool>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

/// Paginated global list of immutable invoices.
#[utoipa::path(
    get,
    path = "/api/admin/v1/invoices",
    operation_id = "listAdminInvoices",
    tag = "admin",
    params(AdminInvoiceListQuery),
    responses(
        (status = 200, description = "Paginated invoices", body = AdminInvoiceListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid query parameter", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_invoices(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<AdminInvoiceListQuery>,
) -> Result<Json<AdminInvoiceListResponseDto>, ApiError> {
    let instance = "/api/admin/v1/invoices";
    let issued_from = parse_opt_rfc3339(query.issued_from.as_deref(), "issued_from")
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    let issued_to = parse_opt_rfc3339(query.issued_to.as_deref(), "issued_to")
        .map_err(|err| ApiError::from(err).with_instance(instance))?;

    let filter = AdminInvoiceListFilter {
        q: query.q,
        legal_entity_id: query.legal_entity_id,
        issued_from,
        issued_to,
        pdf_ready: query.pdf_ready,
        page: query.page.unwrap_or(1),
        per_page: query.per_page.unwrap_or(20),
    };
    let page = list_invoices(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(page.into()))
}

/// List all invoices issued for an order.
#[utoipa::path(
    get,
    path = "/api/admin/v1/orders/{order_id}/invoices",
    operation_id = "listAdminOrderInvoices",
    tag = "admin",
    params(("order_id" = Uuid, Path, description = "Order UUID")),
    responses(
        (status = 200, description = "Order invoices", body = AdminOrderInvoicesResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_order_invoices(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(order_id): AdminPath<Uuid>,
) -> Result<Json<AdminOrderInvoicesResponseDto>, ApiError> {
    let items = list_order_invoices(&state.db, order_id)
        .await
        .map_err(|err| {
            ApiError::from(err).with_instance(format!("/api/admin/v1/orders/{order_id}/invoices"))
        })?;
    Ok(Json(AdminOrderInvoicesResponseDto {
        items: items.into_iter().map(Into::into).collect(),
    }))
}

/// Issue a full or partial immutable invoice for a paid order.
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{order_id}/invoices",
    operation_id = "issueAdminOrderInvoice",
    tag = "admin",
    params(("order_id" = Uuid, Path, description = "Order UUID")),
    request_body = IssueAdminInvoiceRequestDto,
    responses(
        (status = 201, description = "Invoice issued", body = AdminInvoiceDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Order not invoiceable or qty exceeds remaining", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_order_invoice(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(order_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<IssueAdminInvoiceRequestDto>,
) -> Result<(StatusCode, Json<AdminInvoiceDetailDto>), ApiError> {
    let instance = format!("/api/admin/v1/orders/{order_id}/invoices");
    crate::admin::require_payment_write_role(&auth, &instance)?;
    let items = match body.items {
        Some(list) => {
            let mut parsed = Vec::with_capacity(list.len());
            for item in list {
                let qty = parse_decimal(&item.qty, "items.qty")
                    .map_err(|err| ApiError::from(err).with_instance(&instance))?;
                parsed.push(InvoiceItemInput {
                    order_item_id: item.order_item_id,
                    qty,
                });
            }
            Some(parsed)
        }
        None => None,
    };

    let input = IssueInvoiceInput {
        items,
        include_shipping: body.include_shipping,
        notes: body.notes,
        actor_admin_id: Some(auth.session.admin.id),
        actor_name: Some(admin_actor_name(&auth)),
    };

    let detail = issue_invoice(&state.db, order_id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok((StatusCode::CREATED, Json(detail.into())))
}

/// Detailed view of a single immutable invoice.
#[utoipa::path(
    get,
    path = "/api/admin/v1/invoices/{id}",
    operation_id = "getAdminInvoice",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Invoice UUID")),
    responses(
        (status = 200, description = "Invoice detail", body = AdminInvoiceDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Invoice not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_invoice_detail(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminInvoiceDetailDto>, ApiError> {
    let detail = get_invoice(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(format!("/api/admin/v1/invoices/{id}")))?;
    Ok(Json(detail.into()))
}

// ============================================================================
// Credit Memos & Payment Refunds Endpoints
// ============================================================================

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AdminCreditMemoListQuery {
    pub q: Option<String>,
    pub legal_entity_id: Option<Uuid>,
    pub issued_from: Option<String>,
    pub issued_to: Option<String>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

/// Paginated global list of immutable credit memos.
#[utoipa::path(
    get,
    path = "/api/admin/v1/credit-memos",
    operation_id = "listAdminCreditMemos",
    tag = "admin",
    params(AdminCreditMemoListQuery),
    responses(
        (status = 200, description = "Paginated credit memos", body = AdminCreditMemoListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid query parameter", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_credit_memos(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<AdminCreditMemoListQuery>,
) -> Result<Json<AdminCreditMemoListResponseDto>, ApiError> {
    let instance = "/api/admin/v1/credit-memos";
    let issued_from = parse_opt_rfc3339(query.issued_from.as_deref(), "issued_from")
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    let issued_to = parse_opt_rfc3339(query.issued_to.as_deref(), "issued_to")
        .map_err(|err| ApiError::from(err).with_instance(instance))?;

    let filter = AdminCreditMemoListFilter {
        q: query.q,
        legal_entity_id: query.legal_entity_id,
        issued_from,
        issued_to,
        page: query.page.unwrap_or(1),
        per_page: query.per_page.unwrap_or(20),
    };
    let page = list_credit_memos(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(page.into()))
}

/// List all credit memos issued for an order.
#[utoipa::path(
    get,
    path = "/api/admin/v1/orders/{order_id}/credit-memos",
    operation_id = "listAdminOrderCreditMemos",
    tag = "admin",
    params(("order_id" = Uuid, Path, description = "Order UUID")),
    responses(
        (status = 200, description = "Order credit memos", body = AdminOrderCreditMemosResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_order_credit_memos(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(order_id): AdminPath<Uuid>,
) -> Result<Json<AdminOrderCreditMemosResponseDto>, ApiError> {
    let items = list_order_credit_memos(&state.db, order_id)
        .await
        .map_err(|err| {
            ApiError::from(err)
                .with_instance(format!("/api/admin/v1/orders/{order_id}/credit-memos"))
        })?;
    Ok(Json(AdminOrderCreditMemosResponseDto {
        items: items.into_iter().map(Into::into).collect(),
    }))
}

/// Issue a full or partial immutable credit memo attached to an invoice (`online` or `offline` refund).
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{order_id}/credit-memos",
    operation_id = "createAdminOrderCreditMemo",
    tag = "admin",
    params(("order_id" = Uuid, Path, description = "Order UUID")),
    request_body = CreateAdminCreditMemoRequestDto,
    responses(
        (status = 201, description = "Credit memo issued", body = AdminCreditMemoDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order or invoice not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Credit qty exceeds invoiced or refund exceeds paid amount", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error or unsupported online refund", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_order_credit_memo(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(order_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<CreateAdminCreditMemoRequestDto>,
) -> Result<(StatusCode, Json<AdminCreditMemoDetailDto>), ApiError> {
    let instance = format!("/api/admin/v1/orders/{order_id}/credit-memos");
    crate::admin::require_payment_write_role(&auth, &instance)?;
    let mut items = Vec::with_capacity(body.items.len());
    for item in body.items {
        let qty = parse_decimal(&item.qty, "items.qty")
            .map_err(|err| ApiError::from(err).with_instance(&instance))?;
        items.push(CreditMemoItemInput {
            order_item_id: item.order_item_id,
            qty,
            return_to_stock: item.return_to_stock,
        });
    }

    let shipping_refund_excl_tax = match body.shipping_refund_excl_tax {
        Some(raw) if !raw.trim().is_empty() => parse_decimal(&raw, "shipping_refund_excl_tax")
            .map_err(|err| ApiError::from(err).with_instance(&instance))?,
        _ => Decimal::ZERO,
    };

    let adjustment = match body.adjustment {
        Some(adj) => Some(CreditMemoAdjustmentInput {
            amount_excl_tax: parse_decimal(&adj.amount_excl_tax, "adjustment.amount_excl_tax")
                .map_err(|err| ApiError::from(err).with_instance(&instance))?,
            label: adj.label,
            tax_class_id: adj.tax_class_id,
        }),
        None => None,
    };

    let input = CreateCreditMemoInput {
        invoice_id: body.invoice_id,
        items,
        shipping_refund_excl_tax,
        adjustment,
        refund_mode: body.refund_mode.into(),
        mark_offline_settled: body.mark_offline_settled,
        bank_reference: body.bank_reference,
        reason: body.reason,
        actor_admin_id: Some(auth.session.admin.id),
        actor_name: Some(admin_actor_name(&auth)),
    };

    let withdrawal = if let Some(id) = body.withdrawal_id {
        Some((
            id,
            crate::withdrawals::admin_channel(&state, &auth, true).await?,
        ))
    } else {
        None
    };
    let detail =
        create_credit_memo_for_case(&state.db, &state.registry, order_id, &input, withdrawal)
            .await
            .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok((StatusCode::CREATED, Json(detail.into())))
}

/// Detailed view of a single immutable credit memo.
#[utoipa::path(
    get,
    path = "/api/admin/v1/credit-memos/{id}",
    operation_id = "getAdminCreditMemo",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Credit memo UUID")),
    responses(
        (status = 200, description = "Credit memo detail", body = AdminCreditMemoDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Credit memo not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_credit_memo_detail(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminCreditMemoDetailDto>, ApiError> {
    let detail = get_credit_memo(&state.db, id).await.map_err(|err| {
        ApiError::from(err).with_instance(format!("/api/admin/v1/credit-memos/{id}"))
    })?;
    Ok(Json(detail.into()))
}

/// Confirm an offline (or failed-online fallback) `payment_refunds` row as `succeeded`.
#[utoipa::path(
    post,
    path = "/api/admin/v1/payment-refunds/{id}/confirm",
    operation_id = "confirmAdminPaymentRefund",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Payment refund UUID")),
    request_body = ConfirmPaymentRefundRequestDto,
    responses(
        (status = 200, description = "Payment refund confirmed", body = AdminCreditMemoRefundDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Payment refund not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Refund is already succeeded", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_confirm_payment_refund(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<ConfirmPaymentRefundRequestDto>,
) -> Result<Json<AdminCreditMemoRefundDto>, ApiError> {
    let instance = format!("/api/admin/v1/payment-refunds/{id}/confirm");
    crate::admin::require_payment_write_role(&auth, &instance)?;
    let input = ConfirmPaymentRefundInput {
        bank_reference: body.bank_reference,
        comment: body.comment,
        actor_admin_id: Some(auth.session.admin.id),
        actor_name: Some(admin_actor_name(&auth)),
    };
    let summary = confirm_payment_refund(&state.privacy_db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    let mu = summary.currency_code.default_minor_units();
    Ok(Json(AdminCreditMemoRefundDto::from_summary(summary, mu)))
}

/// Re-enqueue a failed online PSP refund job (`payment.execute_refund`).
#[utoipa::path(
    post,
    path = "/api/admin/v1/payment-refunds/{id}/retry",
    operation_id = "retryAdminPaymentRefund",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Payment refund UUID")),
    responses(
        (status = 200, description = "Refund retry enqueued", body = AdminCreditMemoRefundDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Payment refund not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Refund is not in failed status", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Provider does not support online refunds", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_retry_payment_refund(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminCreditMemoRefundDto>, ApiError> {
    let instance = format!("/api/admin/v1/payment-refunds/{id}/retry");
    crate::admin::require_payment_write_role(&auth, &instance)?;
    let summary = retry_payment_refund(&state.privacy_db, &state.registry, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    let mu = summary.currency_code.default_minor_units();
    Ok(Json(AdminCreditMemoRefundDto::from_summary(summary, mu)))
}

/// Cancel specified uninvoiced and unshipped quantities on a confirmed order.
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{order_id}/cancel-items",
    operation_id = "cancelAdminOrderItems",
    tag = "admin",
    params(("order_id" = Uuid, Path, description = "Order UUID")),
    request_body = CancelAdminOrderItemsRequestDto,
    responses(
        (status = 204, description = "Order quantities canceled"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order or item not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Order state or quantities disallow cancellation", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_cancel_order_items(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(order_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<CancelAdminOrderItemsRequestDto>,
) -> Result<StatusCode, ApiError> {
    let instance = format!("/api/admin/v1/orders/{order_id}/cancel-items");
    crate::admin::require_payment_write_role(&auth, &instance)?;
    let items = body
        .items
        .into_iter()
        .map(|item| {
            parse_decimal(&item.qty, "items.qty").map(|qty| InvoiceItemInput {
                order_item_id: item.order_item_id,
                qty,
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    cancel_order_items_pre_invoice(
        &state.db,
        order_id,
        &items,
        body.comment.as_deref(),
        Some(auth.session.admin.id),
        Some(&admin_actor_name(&auth)),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) struct FacturxPdfBody;

impl utoipa::PartialSchema for FacturxPdfBody {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type};
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
            .into()
    }
}

impl utoipa::ToSchema for FacturxPdfBody {}

/// Download a sealed invoice in Factur-X PDF/A-3b format.
#[utoipa::path(
    get,
    path = "/api/admin/v1/invoices/{id}/pdf",
    operation_id = "downloadAdminInvoicePdf",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Invoice UUID")),
    responses(
        (status = 200, description = "Sealed Factur-X PDF", body = inline(FacturxPdfBody), content_type = "application/pdf",
            headers(("Content-Disposition" = String, description = "Download filename"),
                    ("ETag" = String, description = "Quoted SHA-256 digest"))),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Invoice not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "urn:gelyan:error:pdf_not_ready", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 500, description = "Sealed file missing or integrity check failed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_invoice_pdf(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Response, ApiError> {
    accounting_pdf(&state, AccountingDocumentKind::Invoice, id).await
}

/// Download a sealed credit note in Factur-X PDF/A-3b format.
#[utoipa::path(
    get,
    path = "/api/admin/v1/credit-memos/{id}/pdf",
    operation_id = "downloadAdminCreditMemoPdf",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Credit memo UUID")),
    responses(
        (status = 200, description = "Sealed Factur-X PDF", body = inline(FacturxPdfBody), content_type = "application/pdf",
            headers(("Content-Disposition" = String, description = "Download filename"),
                    ("ETag" = String, description = "Quoted SHA-256 digest"))),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Credit memo not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "urn:gelyan:error:pdf_not_ready", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 500, description = "Sealed file missing or integrity check failed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_credit_memo_pdf(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Response, ApiError> {
    accounting_pdf(&state, AccountingDocumentKind::CreditMemo, id).await
}

async fn accounting_pdf(
    state: &AppState,
    kind: AccountingDocumentKind,
    id: Uuid,
) -> Result<Response, ApiError> {
    let path = match kind {
        AccountingDocumentKind::Invoice => "invoices",
        AccountingDocumentKind::CreditMemo => "credit-memos",
    };
    let instance = format!("/api/admin/v1/{path}/{id}/pdf");
    let storage = state.registry.media_storage().ok_or_else(|| {
        ApiError::from(GelyanError::Internal {
            message: "no MediaStorage backend is configured".to_owned(),
        })
        .with_instance(&instance)
    })?;
    let pdf = download_pdf(&state.db, storage.as_ref(), kind, id)
        .await
        .map_err(|error| ApiError::from(error).with_instance(&instance))?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", pdf.filename),
            ),
            (header::ETAG, format!("\"{}\"", pdf.sha256)),
        ],
        pdf.bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use gelyan_core::ShipmentStatus;

    use super::*;

    fn shipment(status: ShipmentStatus) -> ShipmentDetail {
        ShipmentDetail {
            id: Uuid::nil(),
            shipment_number: "SHP-2026-000001".to_owned(),
            legal_entity_id: Uuid::nil(),
            order_id: Uuid::nil(),
            source_code: "default".to_owned(),
            carrier_code: "mondial_relay".to_owned(),
            method_code: "relay".to_owned(),
            pickup_point_snapshot: None,
            shipping_address_snapshot: serde_json::json!({}),
            status,
            shipped_at: None,
            delivered_at: None,
            created_at: time::OffsetDateTime::UNIX_EPOCH,
            updated_at: time::OffsetDateTime::UNIX_EPOCH,
            items: Vec::new(),
            tracks: Vec::new(),
        }
    }

    #[test]
    fn degraded_shipment_keeps_the_committed_detail_and_offers_no_label_action() {
        let dto = degraded_shipment(shipment(ShipmentStatus::Shipped));
        assert_eq!(dto.shipment_number, "SHP-2026-000001");
        assert_eq!(dto.status, crate::invoicing_dto::ShipmentStatusDto::Shipped);
        assert!(dto.labels.is_empty());
        assert!(dto.label_recipient.is_none());
        assert_eq!(dto.suggested_label_weight_grams, 0);
        let capability = &dto.label_capability;
        assert_eq!(capability.status, "unavailable");
        assert!(!capability.ready);
        assert!(!capability.can_generate);
        assert!(!capability.supports_cancellation);
        let reason = capability
            .generate_blocked_reason
            .as_deref()
            .expect("blocked reason");
        assert!(reason.contains("momentanément indisponibles"));
        assert!(reason.contains("Rechargez la page"));
    }
}
