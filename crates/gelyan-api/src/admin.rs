//! Sprint 2 Admin HTTP API (`/api/admin/v1/*`):
//! - Session-based Admin authentication (`POST /auth/login`, `POST /auth/logout`, `GET /auth/me`)
//! - Anti-CSRF custom header enforcement (`X-Gelyan-Client`) on all mutations
//! - Multi-scope listing (`GET /scopes`) and declarative module configuration (`GET /config/schema`,
//!   `GET /config/values`, `PUT /config/values`)
//! - Authenticated order management recording `order_status_history.created_by_admin_id`

use std::collections::BTreeMap;
use std::str::FromStr;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use gelyan_core::{
    AdminOrderListFilter, CONFIG_WRITE_ROLES, ConfigValueUpdate, ConfirmBankTransferInput,
    CreateTaxRuleInput, PAYMENT_WRITE_ROLES, RecordLateWireRefundInput, TaxRuleListFilter,
    TransitionOrderAxesInput, UpdateTaxRuleInput, add_order_comment, authenticate_admin,
    can_write_config, can_write_payments, cancel_order, complete_admin_payment_refund,
    confirm_bank_transfer, create_tax_rule, delete_tax_rule, get_admin_order_detail, hold_order,
    list_admin_orders, list_admin_scopes, list_oss_status, list_tax_rules,
    record_late_bank_transfer_refund, revoke_admin_session, transition_order_axes, unhold_order,
    update_legal_entity_tax_regime, update_tax_rule,
};
use gelyan_types::{
    FulfillmentStatus, GelyanError, OrderStatus, PaymentStatus, ProblemDetails, Scope, ScopeLevel,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::dto::{
    AddOrderCommentRequestDto, AdminAuthResponseDto, AdminConfigSchemaResponseDto,
    AdminConfigValuesResponseDto, AdminLegalEntityTaxRegimeDto, AdminLoginRequestDto,
    AdminOrderDetailDto, AdminOrderListResponseDto, AdminOssStatusResponseDto,
    AdminScopesResponseDto, AdminTaxRuleDto, AdminTaxRulesResponseDto, CancelOrderRequestDto,
    ConfirmBankTransferRequestDto, CreateAdminTaxRuleRequestDto, HoldOrderRequestDto,
    MarkPaymentRefundSucceededRequestDto, RecordLateWireRefundRequestDto,
    TransitionOrderAxesRequestDto, UpdateAdminConfigValuesRequestDto, UpdateAdminTaxRuleRequestDto,
    UpdateLegalEntityTaxRegimeRequestDto, format_rfc3339,
};
use crate::security::{
    AuthenticatedAdmin, OptionalPeerAddr, build_clear_session_cookie, build_session_set_cookie,
    client_ip_from_request,
};
use crate::{ApiError, AppState};

// ============================================================================
// Admin Authentication Endpoints
// ============================================================================

/// Authenticate an Admin user with case-insensitive email & Argon2id password,
/// issuing an `HttpOnly; SameSite=Lax` PostgreSQL-backed session cookie.
#[utoipa::path(
    post,
    path = "/api/admin/v1/auth/login",
    operation_id = "loginAdmin",
    tag = "admin",
    request_body = AdminLoginRequestDto,
    responses(
        (status = 200, description = "Authenticated admin session established", body = AdminAuthResponseDto),
        (status = 401, description = "Invalid credentials", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Account locked or IP rate-limited", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_login(
    State(state): State<AppState>,
    OptionalPeerAddr(peer_addr): OptionalPeerAddr,
    headers: HeaderMap,
    Json(body): Json<AdminLoginRequestDto>,
) -> Result<Response, ApiError> {
    let client_ip = client_ip_from_request(peer_addr, &headers, &state.trusted_proxies);
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok());

    let result = authenticate_admin(
        &state.db,
        &body.email,
        &body.password,
        client_ip,
        user_agent,
        state.session_ttl_hours,
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/auth/login"))?;

    let max_age_secs = state.session_ttl_hours.saturating_mul(3600);
    let cookie = build_session_set_cookie(&result.session_token, max_age_secs, state.cookie_secure)
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/auth/login"))?;

    let payload = AdminAuthResponseDto {
        admin: result.admin.into(),
        session_expires_at: format_rfc3339(result.expires_at),
    };

    let mut response = (StatusCode::OK, Json(payload)).into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    Ok(response)
}

/// Revoke the active Admin session in PostgreSQL and clear the session cookie.
#[utoipa::path(
    post,
    path = "/api/admin/v1/auth/logout",
    operation_id = "logoutAdmin",
    tag = "admin",
    responses(
        (status = 204, description = "Session revoked and cookie cleared"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_logout(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
) -> Result<Response, ApiError> {
    let _ = revoke_admin_session(&state.db, &auth.raw_token)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/auth/logout"))?;

    let clear_cookie = build_clear_session_cookie(state.cookie_secure)
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/auth/logout"))?;

    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, clear_cookie);
    Ok(response)
}

/// Return the currently authenticated Admin user profile and session expiration.
#[utoipa::path(
    get,
    path = "/api/admin/v1/auth/me",
    operation_id = "getAdminMe",
    tag = "admin",
    responses(
        (status = 200, description = "Current authenticated Admin profile", body = AdminAuthResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_me(auth: AuthenticatedAdmin) -> Json<AdminAuthResponseDto> {
    Json(AdminAuthResponseDto {
        admin: auth.session.admin.into(),
        session_expires_at: format_rfc3339(auth.session.expires_at),
    })
}

// ============================================================================
// Admin Scopes & Declarative Config Endpoints
// ============================================================================

/// List all commercial channels and their stores for the Admin scope selector.
#[utoipa::path(
    get,
    path = "/api/admin/v1/scopes",
    operation_id = "listAdminScopes",
    tag = "admin",
    responses(
        (status = 200, description = "Channels and nested stores", body = AdminScopesResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_scopes(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
) -> Result<Json<AdminScopesResponseDto>, ApiError> {
    let channels = list_admin_scopes(&state.db)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/scopes"))?;
    Ok(Json(AdminScopesResponseDto {
        channels: channels.into_iter().map(Into::into).collect(),
    }))
}

/// Return all registered declarative `ConfigSectionSchema` definitions across Rust modules.
#[utoipa::path(
    get,
    path = "/api/admin/v1/config/schema",
    operation_id = "getAdminConfigSchema",
    tag = "admin",
    responses(
        (status = 200, description = "Declarative module configuration schemas", body = AdminConfigSchemaResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_config_schema(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
) -> Json<AdminConfigSchemaResponseDto> {
    Json(AdminConfigSchemaResponseDto {
        sections: state.config_service.schemas().to_vec(),
    })
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct GetConfigValuesQuery {
    /// Target scope level (`global`, `channel`, or `store`). Defaults to `global`.
    pub scope_type: Option<ScopeLevel>,
    /// Target channel or store UUID (required when `scope_type` is `channel` or `store`).
    pub scope_id: Option<Uuid>,
}

fn resolve_scope_params(
    scope_type: ScopeLevel,
    scope_id: Option<Uuid>,
) -> Result<Scope, GelyanError> {
    match (scope_type, scope_id) {
        (ScopeLevel::Global, None) => Ok(Scope::Global),
        (ScopeLevel::Global, Some(_)) => {
            let mut fields = BTreeMap::new();
            fields.insert(
                "scope_id".to_owned(),
                vec!["scope_id must be omitted when scope_type is global".to_owned()],
            );
            Err(GelyanError::Validation {
                code: "invalid_scope".to_owned(),
                message: "scope_id must be null for global scope".to_owned(),
                fields,
            })
        }
        (ScopeLevel::Channel, Some(id)) => Ok(Scope::Channel(id)),
        (ScopeLevel::Store, Some(id)) => Ok(Scope::Store(id)),
        (ScopeLevel::Channel | ScopeLevel::Store, None) => {
            let mut fields = BTreeMap::new();
            fields.insert(
                "scope_id".to_owned(),
                vec!["scope_id is required for channel or store scope".to_owned()],
            );
            Err(GelyanError::Validation {
                code: "invalid_scope".to_owned(),
                message: "scope_id is required when scope_type is channel or store".to_owned(),
                fields,
            })
        }
    }
}

/// Resolve effective configuration values for a target scope (`Store -> Channel -> Global -> default`).
///
/// Secret fields are NEVER returned in plaintext (`value` is omitted, `secret_configured` is boolean).
#[utoipa::path(
    get,
    path = "/api/admin/v1/config/values",
    operation_id = "getAdminConfigValues",
    tag = "admin",
    params(GetConfigValuesQuery),
    responses(
        (status = 200, description = "Resolved multi-scope configuration values with inheritance metadata", body = AdminConfigValuesResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Target channel or store not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid scope parameters", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_config_values(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Query(query): Query<GetConfigValuesQuery>,
) -> Result<Json<AdminConfigValuesResponseDto>, ApiError> {
    let scope_type = query.scope_type.unwrap_or(ScopeLevel::Global);
    let scope = resolve_scope_params(scope_type, query.scope_id)
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/config/values"))?;

    let values = state
        .config_service
        .get_resolved_values(scope)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/config/values"))?;

    Ok(Json(AdminConfigValuesResponseDto {
        scope_type: scope.level(),
        scope_id: scope.id(),
        values: values.into_iter().map(Into::into).collect(),
    }))
}

/// Validate and persist configuration overrides for a target scope (encrypting `Secret` fields with `AES-256-GCM`).
#[utoipa::path(
    put,
    path = "/api/admin/v1/config/values",
    operation_id = "updateAdminConfigValues",
    tag = "admin",
    request_body = UpdateAdminConfigValuesRequestDto,
    responses(
        (status = 200, description = "Updated resolved multi-scope configuration values", body = AdminConfigValuesResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header, or role not allowed to change configuration", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Target channel or store not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Schema validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_config_values(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Json(body): Json<UpdateAdminConfigValuesRequestDto>,
) -> Result<Json<AdminConfigValuesResponseDto>, ApiError> {
    let admin = &auth.session.admin;
    if !can_write_config(&admin.role_code) {
        tracing::warn!(
            target: "gelyan::audit",
            admin_id = %admin.id,
            role = %admin.role_code,
            "config update rejected: role is read-only for configuration"
        );
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: format!(
                "role '{}' cannot change configuration (requires one of: {})",
                admin.role_code,
                CONFIG_WRITE_ROLES.join(", ")
            ),
        })
        .with_instance("/api/admin/v1/config/values"));
    }

    let scope = resolve_scope_params(body.scope_type, body.scope_id)
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/config/values"))?;

    let updates: Vec<ConfigValueUpdate> = body.updates.into_iter().map(Into::into).collect();
    let values = state
        .config_service
        .update_values(scope, &updates)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/config/values"))?;

    // Audit trail: WHO changed WHICH fields at WHICH scope (never the values: secrets and IBANs
    // must not leak into logs).
    let changed_fields: Vec<String> = updates
        .iter()
        .map(|u| {
            format!(
                "{}.{}{}",
                u.module_id,
                u.path,
                if u.inherit {
                    " (reset to inherited)"
                } else {
                    ""
                }
            )
        })
        .collect();
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %admin.id,
        scope_type = %scope.scope_type(),
        scope_id = ?scope.id(),
        fields = ?changed_fields,
        "admin configuration updated"
    );

    Ok(Json(AdminConfigValuesResponseDto {
        scope_type: scope.level(),
        scope_id: scope.id(),
        values: values.into_iter().map(Into::into).collect(),
    }))
}

// ============================================================================
// Admin Order Endpoints (Authenticated + Audit Trail)
// ============================================================================

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListAdminOrdersQuery {
    pub order_status: Option<OrderStatus>,
    pub payment_status: Option<PaymentStatus>,
    pub fulfillment_status: Option<FulfillmentStatus>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// List orders across the 3 orthogonal lifecycle axes (`order_status`, `payment_status`, `fulfillment_status`).
#[utoipa::path(
    get,
    path = "/api/admin/v1/orders",
    operation_id = "listAdminOrders",
    tag = "admin",
    params(ListAdminOrdersQuery),
    responses(
        (status = 200, description = "Paginated list of orders", body = AdminOrderListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_orders(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Query(query): Query<ListAdminOrdersQuery>,
) -> Result<Json<AdminOrderListResponseDto>, ApiError> {
    let filter = AdminOrderListFilter {
        order_status: query.order_status,
        payment_status: query.payment_status,
        fulfillment_status: query.fulfillment_status,
        limit: query.limit.unwrap_or(50),
        offset: query.offset.unwrap_or(0),
    };

    let (orders, total) = list_admin_orders(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/orders"))?;

    Ok(Json(AdminOrderListResponseDto {
        items: orders.into_iter().map(Into::into).collect(),
        total,
    }))
}

/// Fetch detailed order snapshot, line items, payment attempts, and audit history.
#[utoipa::path(
    get,
    path = "/api/admin/v1/orders/{id}",
    operation_id = "getAdminOrder",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Order UUID")
    ),
    responses(
        (status = 200, description = "Full order detail", body = AdminOrderDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_order(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    let detail = get_admin_order_detail(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(format!("/api/admin/v1/orders/{id}")))?;
    Ok(Json(detail.into()))
}

/// Manually confirm receipt of a Bank Transfer for an unpaid pending order.
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{id}/confirm-bank-transfer",
    operation_id = "confirmAdminBankTransfer",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Order UUID")
    ),
    request_body = ConfirmBankTransferRequestDto,
    responses(
        (status = 200, description = "Order confirmed and marked paid", body = AdminOrderDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header or insufficient role (requires admin or super_admin)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Order already canceled or invalid state", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Received amount or timestamp invalid", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_confirm_bank_transfer(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<ConfirmBankTransferRequestDto>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    let instance = format!("/api/admin/v1/orders/{id}/confirm-bank-transfer");
    require_payment_write_role(&auth, &instance)?;

    let received_at = match body
        .received_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let parsed = OffsetDateTime::parse(raw, &Rfc3339).map_err(|_| {
                let mut fields = BTreeMap::new();
                fields.insert(
                    "received_at".to_owned(),
                    vec!["must be a valid RFC 3339 timestamp".to_owned()],
                );
                ApiError::from(GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: "invalid received_at timestamp".to_owned(),
                    fields,
                })
                .with_instance(&instance)
            })?;
            Some(parsed)
        }
        None => None,
    };

    let input = ConfirmBankTransferInput {
        received_amount: body.received_amount,
        bank_reference: body.bank_reference,
        received_at,
        comment: body.comment,
        admin_id: Some(auth.session.admin.id),
    };

    let detail = confirm_bank_transfer(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        order_id = %id,
        "admin confirmed bank transfer"
    );

    Ok(Json(detail.into()))
}

/// Cancel an unpaid pending order and release its reserved stock in ascending `product_id` order.
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{id}/cancel",
    operation_id = "cancelAdminOrder",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Order UUID")
    ),
    request_body = CancelOrderRequestDto,
    responses(
        (status = 200, description = "Order canceled and stock released", body = AdminOrderDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Order is not cancelable", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_cancel_order(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    body: Option<Json<CancelOrderRequestDto>>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    let reason = body.and_then(|Json(b)| b.reason);
    let detail = cancel_order(
        &state.db,
        id,
        reason.as_deref(),
        Some(auth.session.admin.id),
    )
    .await
    .map_err(|err| {
        ApiError::from(err).with_instance(format!("/api/admin/v1/orders/{id}/cancel"))
    })?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        order_id = %id,
        "admin canceled order"
    );

    Ok(Json(detail.into()))
}

/// Place a `pending` or `confirmed` order `on_hold` with an audit trail entry.
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{id}/hold",
    operation_id = "holdAdminOrder",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Order UUID")
    ),
    request_body = HoldOrderRequestDto,
    responses(
        (status = 200, description = "Order placed on_hold", body = AdminOrderDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Invalid order transition", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_hold_order(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    body: Option<Json<HoldOrderRequestDto>>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    let reason = body.and_then(|Json(b)| b.reason);
    let detail = hold_order(
        &state.db,
        id,
        reason.as_deref(),
        Some(auth.session.admin.id),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(format!("/api/admin/v1/orders/{id}/hold")))?;
    Ok(Json(detail.into()))
}

/// Deterministically lift `on_hold` back to `confirmed` (if paid/authorized) or `pending`.
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{id}/unhold",
    operation_id = "unholdAdminOrder",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Order UUID")
    ),
    request_body = HoldOrderRequestDto,
    responses(
        (status = 200, description = "Order released from on_hold", body = AdminOrderDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Order is not on_hold", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_unhold_order(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    body: Option<Json<HoldOrderRequestDto>>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    let reason = body.and_then(|Json(b)| b.reason);
    let detail = unhold_order(
        &state.db,
        id,
        reason.as_deref(),
        Some(auth.session.admin.id),
    )
    .await
    .map_err(|err| {
        ApiError::from(err).with_instance(format!("/api/admin/v1/orders/{id}/unhold"))
    })?;
    Ok(Json(detail.into()))
}

/// Execute a validated orthogonal 3-axis transition (`order_status` and/or `fulfillment_status`).
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{id}/transition",
    operation_id = "transitionAdminOrder",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Order UUID")
    ),
    request_body = TransitionOrderAxesRequestDto,
    responses(
        (status = 200, description = "Order axes updated", body = AdminOrderDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Illegal orthogonal transition (`invalid_order_transition`), or a fulfillment_status change, which only shipments may perform from P1.2 on (`fulfillment_requires_shipments`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Empty transition payload", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_transition_order(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<TransitionOrderAxesRequestDto>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    let input = TransitionOrderAxesInput {
        order_status: body.order_status,
        fulfillment_status: body.fulfillment_status,
        comment: body.comment,
        admin_id: Some(auth.session.admin.id),
    };
    let detail = transition_order_axes(&state.db, id, &input)
        .await
        .map_err(|err| {
            ApiError::from(err).with_instance(format!("/api/admin/v1/orders/{id}/transition"))
        })?;
    Ok(Json(detail.into()))
}

/// Append an internal audit comment to `order_status_history`.
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{id}/comments",
    operation_id = "addAdminOrderComment",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Order UUID")
    ),
    request_body = AddOrderCommentRequestDto,
    responses(
        (status = 200, description = "Audit comment appended", body = AdminOrderDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Empty or oversized comment", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_order_comment(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<AddOrderCommentRequestDto>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    let detail = add_order_comment(&state.db, id, &body.comment, Some(auth.session.admin.id))
        .await
        .map_err(|err| {
            ApiError::from(err).with_instance(format!("/api/admin/v1/orders/{id}/comments"))
        })?;
    Ok(Json(detail.into()))
}

/// Record a late bank wire received on an already-canceled order into `payment_refunds` (`§5.2.5`).
#[utoipa::path(
    post,
    path = "/api/admin/v1/orders/{id}/late-wire-refund",
    operation_id = "recordAdminLateWireRefund",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Canceled Order UUID")
    ),
    request_body = RecordLateWireRefundRequestDto,
    responses(
        (status = 200, description = "Late wire audit capture and pending refund recorded", body = AdminOrderDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header, or role not allowed to record payment refunds", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Order not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Order is not canceled, or this bank reference is already recorded", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid amount or currency", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_late_wire_refund(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<RecordLateWireRefundRequestDto>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    require_payment_write_role(
        &auth,
        &format!("/api/admin/v1/orders/{id}/late-wire-refund"),
    )?;
    let input = RecordLateWireRefundInput {
        received_amount: body.received_amount,
        bank_reference: Some(body.bank_reference),
        comment: body.comment,
        admin_id: Some(auth.session.admin.id),
    };
    let detail = record_late_bank_transfer_refund(&state.db, id, &input)
        .await
        .map_err(|err| {
            ApiError::from(err).with_instance(format!("/api/admin/v1/orders/{id}/late-wire-refund"))
        })?;
    Ok(Json(detail.into()))
}

/// Mark a pending `payment_refunds` entry as `'succeeded'` from Admin (e.g. after manual return wire).
#[utoipa::path(
    post,
    path = "/api/admin/v1/payment-refunds/{id}/mark-succeeded",
    operation_id = "markAdminPaymentRefundSucceeded",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Payment Refund UUID")
    ),
    request_body = MarkPaymentRefundSucceededRequestDto,
    responses(
        (status = 200, description = "Refund marked succeeded (idempotent)", body = AdminOrderDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header, or role not allowed to settle payment refunds", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Payment refund not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_mark_payment_refund_succeeded(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    body: Option<Json<MarkPaymentRefundSucceededRequestDto>>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    require_payment_write_role(
        &auth,
        &format!("/api/admin/v1/payment-refunds/{id}/mark-succeeded"),
    )?;
    let (provider_refund_id, comment) = match body {
        Some(Json(b)) => (b.provider_refund_id, b.comment),
        None => (None, None),
    };
    let detail = complete_admin_payment_refund(
        &state.db,
        id,
        provider_refund_id.as_deref(),
        comment.as_deref(),
        Some(auth.session.admin.id),
    )
    .await
    .map_err(|err| {
        ApiError::from(err)
            .with_instance(format!("/api/admin/v1/payment-refunds/{id}/mark-succeeded"))
    })?;
    Ok(Json(detail.into()))
}

// ============================================================================
// Sprint 4 — EN 16931 Tax Rules CRUD, EU OSS Tracker & Art. 293 B Endpoints
// ============================================================================

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListTaxRulesQuery {
    pub country_code: Option<String>,
    pub product_tax_class_id: Option<Uuid>,
    pub customer_tax_class_id: Option<Uuid>,
    pub active_only: Option<bool>,
}

fn require_payment_write_role(auth: &AuthenticatedAdmin, instance: &str) -> Result<(), ApiError> {
    if !can_write_payments(&auth.session.admin.role_code) {
        tracing::warn!(
            target: "gelyan::audit",
            admin_id = %auth.session.admin.id,
            role = %auth.session.admin.role_code,
            instance = instance,
            "payment write rejected: insufficient role"
        );
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: format!(
                "role '{}' cannot confirm bank transfers or manage payment refunds (requires one of: {})",
                auth.session.admin.role_code,
                PAYMENT_WRITE_ROLES.join(", ")
            ),
        })
        .with_instance(instance));
    }
    Ok(())
}

fn require_config_write_role(auth: &AuthenticatedAdmin, instance: &str) -> Result<(), ApiError> {
    if !can_write_config(&auth.session.admin.role_code) {
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: format!(
                "role '{}' cannot modify tax configuration (requires one of: {})",
                auth.session.admin.role_code,
                CONFIG_WRITE_ROLES.join(", ")
            ),
        })
        .with_instance(instance));
    }
    Ok(())
}

fn parse_rfc3339_field(raw: &str, field: &str, instance: &str) -> Result<OffsetDateTime, ApiError> {
    OffsetDateTime::parse(raw.trim(), &Rfc3339).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec!["must be a valid RFC 3339 timestamp".to_owned()],
        );
        ApiError::from(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!("invalid {field} timestamp"),
            fields,
        })
        .with_instance(instance)
    })
}

fn parse_decimal_field(raw: &str, field: &str, instance: &str) -> Result<Decimal, ApiError> {
    Decimal::from_str(raw.trim()).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec!["must be a valid decimal string".to_owned()],
        );
        ApiError::from(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!("invalid {field} decimal"),
            fields,
        })
        .with_instance(instance)
    })
}

/// List EN 16931 temporal tax rules (`tax_rules`).
#[utoipa::path(
    get,
    path = "/api/admin/v1/tax-rules",
    operation_id = "listAdminTaxRules",
    tag = "admin",
    params(ListTaxRulesQuery),
    responses(
        (status = 200, description = "Tax rules list", body = AdminTaxRulesResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_tax_rules(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Query(query): Query<ListTaxRulesQuery>,
) -> Result<Json<AdminTaxRulesResponseDto>, ApiError> {
    let items = list_tax_rules(
        &state.db,
        &TaxRuleListFilter {
            country_code: query.country_code,
            product_tax_class_id: query.product_tax_class_id,
            customer_tax_class_id: query.customer_tax_class_id,
            active_only: query.active_only.unwrap_or(false),
        },
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/tax-rules"))?;

    Ok(Json(AdminTaxRulesResponseDto {
        items: items.into_iter().map(Into::into).collect(),
    }))
}

/// Create a new temporal EN 16931 tax rule (`WITHOUT OVERLAPS` enforced in PostgreSQL 18+).
#[utoipa::path(
    post,
    path = "/api/admin/v1/tax-rules",
    operation_id = "createAdminTaxRule",
    tag = "admin",
    request_body = CreateAdminTaxRuleRequestDto,
    responses(
        (status = 201, description = "Tax rule created", body = AdminTaxRuleDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Overlapping validity period (WITHOUT OVERLAPS)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_tax_rule(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Json(body): Json<CreateAdminTaxRuleRequestDto>,
) -> Result<(StatusCode, Json<AdminTaxRuleDto>), ApiError> {
    let instance = "/api/admin/v1/tax-rules";
    require_config_write_role(&auth, instance)?;

    let rate = parse_decimal_field(&body.rate, "rate", instance)?;
    let valid_from = parse_rfc3339_field(&body.valid_from, "valid_from", instance)?;
    let valid_to = match body
        .valid_to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_rfc3339_field(raw, "valid_to", instance)?),
        None => None,
    };

    let created = create_tax_rule(
        &state.db,
        &CreateTaxRuleInput {
            product_tax_class_id: body.product_tax_class_id,
            customer_tax_class_id: body.customer_tax_class_id,
            country_code: body.country_code,
            region_code: body.region_code,
            postcode_pattern: body.postcode_pattern,
            rate,
            name: body.name,
            priority: body.priority,
            valid_from,
            valid_to,
        },
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(instance))?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        tax_rule_id = %created.id,
        country = %created.country_code,
        rate = %created.rate,
        "admin created tax rule"
    );

    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Update rate, label, priority, or validity period of an existing EN 16931 tax rule.
#[utoipa::path(
    patch,
    path = "/api/admin/v1/tax-rules/{id}",
    operation_id = "updateAdminTaxRule",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Tax rule UUID")),
    request_body = UpdateAdminTaxRuleRequestDto,
    responses(
        (status = 200, description = "Tax rule updated", body = AdminTaxRuleDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Tax rule not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Overlapping validity period (WITHOUT OVERLAPS)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_tax_rule(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateAdminTaxRuleRequestDto>,
) -> Result<Json<AdminTaxRuleDto>, ApiError> {
    let instance = format!("/api/admin/v1/tax-rules/{id}");
    require_config_write_role(&auth, &instance)?;

    let rate = match body.rate.as_deref() {
        Some(raw) => Some(parse_decimal_field(raw, "rate", &instance)?),
        None => None,
    };
    let valid_from = match body.valid_from.as_deref() {
        Some(raw) => Some(parse_rfc3339_field(raw, "valid_from", &instance)?),
        None => None,
    };
    let valid_to = if body.clear_valid_to {
        Some(None)
    } else if let Some(raw) = body
        .valid_to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(Some(parse_rfc3339_field(raw, "valid_to", &instance)?))
    } else {
        None
    };

    let updated = update_tax_rule(
        &state.db,
        id,
        &UpdateTaxRuleInput {
            rate,
            name: body.name,
            priority: body.priority,
            valid_from,
            valid_to,
        },
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&instance))?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        tax_rule_id = %id,
        "admin updated tax rule"
    );

    Ok(Json(updated.into()))
}

/// Delete a tax rule by ID.
#[utoipa::path(
    delete,
    path = "/api/admin/v1/tax-rules/{id}",
    operation_id = "deleteAdminTaxRule",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Tax rule UUID")),
    responses(
        (status = 204, description = "Tax rule deleted"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Tax rule not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_tax_rule_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let instance = format!("/api/admin/v1/tax-rules/{id}");
    require_config_write_role(&auth, &instance)?;

    delete_tax_rule(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        tax_rule_id = %id,
        "admin deleted tax rule"
    );

    Ok(StatusCode::NO_CONTENT)
}

/// Return the EU OSS €10,000 intra-EU B2C distance-sales status and 80%/100% alerts per legal entity.
#[utoipa::path(
    get,
    path = "/api/admin/v1/tax/oss-status",
    operation_id = "getAdminOssStatus",
    tag = "admin",
    responses(
        (status = 200, description = "Per-legal-entity EU OSS threshold status", body = AdminOssStatusResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_oss_status(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
) -> Result<Json<AdminOssStatusResponseDto>, ApiError> {
    let items = list_oss_status(&state.db)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/tax/oss-status"))?;

    Ok(Json(AdminOssStatusResponseDto {
        items: items.into_iter().map(Into::into).collect(),
    }))
}

/// Prospectively update a legal entity's Art. 293 B CGI VAT franchise status.
#[utoipa::path(
    patch,
    path = "/api/admin/v1/legal-entities/{id}/tax-regime",
    operation_id = "updateAdminLegalEntityTaxRegime",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Legal entity UUID")),
    request_body = UpdateLegalEntityTaxRegimeRequestDto,
    responses(
        (status = 200, description = "Legal entity VAT regime updated", body = AdminLegalEntityTaxRegimeDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Legal entity not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_legal_entity_tax_regime(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateLegalEntityTaxRegimeRequestDto>,
) -> Result<Json<AdminLegalEntityTaxRegimeDto>, ApiError> {
    let instance = format!("/api/admin/v1/legal-entities/{id}/tax-regime");
    require_config_write_role(&auth, &instance)?;

    let updated = update_legal_entity_tax_regime(
        &state.db,
        id,
        body.is_vat_exempt,
        body.vat_exemption_mention.as_deref(),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&instance))?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        legal_entity_id = %id,
        is_vat_exempt = updated.is_vat_exempt,
        "admin updated legal entity VAT regime"
    );

    Ok(Json(updated.into()))
}
