//! Sprint 2 Admin HTTP API (`/api/admin/v1/*`):
//! - Session-based Admin authentication (`POST /auth/login`, `POST /auth/logout`, `GET /auth/me`)
//! - Anti-CSRF custom header enforcement (`X-Gelyan-Client`) on all mutations
//! - Multi-scope listing (`GET /scopes`) and declarative module configuration (`GET /config/schema`,
//!   `GET /config/values`, `PUT /config/values`)
//! - Authenticated order management recording `order_status_history.created_by_admin_id`

use std::collections::BTreeMap;
use std::str::FromStr;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use gelyan_core::{
    AdminOrderExport, AdminOrderListFilter, CONFIG_WRITE_ROLES, ConfigValueUpdate,
    ConfirmBankTransferInput, CreateTaxRuleInput, DashboardContext, PAYMENT_WRITE_ROLES,
    PaymentAlertListFilter, RecordLateWireRefundInput, ScheduleTaxRateChangeInput,
    TaxRuleListFilter, TransitionOrderAxesInput, UpdateTaxRuleInput, acknowledge_payment_alert,
    add_order_comment, authenticate_admin, can_write_config, can_write_payments, cancel_order,
    complete_admin_payment_refund, confirm_bank_transfer, count_admin_order_views, create_tax_rule,
    delete_tax_rule, format_csv_row, get_admin_dashboard, get_admin_order_detail, hold_order,
    list_admin_orders, list_admin_scopes, list_oss_status, list_payment_alerts, list_tax_rules,
    record_late_bank_transfer_refund, revoke_admin_session, schedule_tax_rate_change,
    transition_order_axes, unhold_order, update_legal_entity_tax_regime, update_tax_rule,
};
use gelyan_types::{
    FulfillmentStatus, GelyanError, OrderStatus, PaymentStatus, ProblemDetails, Scope, ScopeLevel,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio_stream::{StreamExt, wrappers::ReceiverStream};
use utoipa::IntoParams;
use uuid::Uuid;

use crate::dto::{
    AddOrderCommentRequestDto, AdminAuthResponseDto, AdminConfigSchemaResponseDto,
    AdminConfigValuesResponseDto, AdminDashboardDto, AdminLegalEntityTaxRegimeDto,
    AdminLoginRequestDto, AdminOrderDetailDto, AdminOrderListResponseDto, AdminOrderSortDto,
    AdminOrderViewCountsDto, AdminOrderViewDto, AdminOssStatusResponseDto, AdminPaymentAlertDto,
    AdminPaymentAlertListDto, AdminScopesResponseDto, AdminTaxRuleDto, AdminTaxRulesResponseDto,
    CancelOrderRequestDto, ConfirmBankTransferRequestDto, CreateAdminTaxRuleRequestDto,
    HoldOrderRequestDto, MarkPaymentRefundSucceededRequestDto, PaymentAlertStatusFilterDto,
    RecordLateWireRefundRequestDto, ScheduleTaxRateChangeRequestDto,
    ScheduledTaxRateChangeResponseDto, TransitionOrderAxesRequestDto,
    UpdateAdminConfigValuesRequestDto, UpdateAdminTaxRuleRequestDto,
    UpdateLegalEntityTaxRegimeRequestDto, format_rfc3339,
};
use crate::error::{AdminJson, AdminPath, AdminQuery};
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

/// Return all registered declarative `ConfigSectionSchemaWithMetadata` definitions across Rust modules.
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
        sections: state.config_service.schemas_with_metadata().to_vec(),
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
// Admin Dashboard (`GET /api/admin/v1/dashboard`)
// ============================================================================

/// Fetch the task-oriented Admin dashboard ("À traiter", 7-day KPIs, recent orders, EU OSS,
/// low stock, incomplete products, and live service health).
#[utoipa::path(
    get,
    path = "/api/admin/v1/dashboard",
    operation_id = "getAdminDashboard",
    tag = "admin",
    responses(
        (status = 200, description = "Aggregated Admin dashboard snapshot", body = AdminDashboardDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_dashboard(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
) -> Result<Json<AdminDashboardDto>, ApiError> {
    let ctx = DashboardContext {
        demo_mode: state.demo_mode,
        search_engine: state.registry.search_engine(),
        stripe_provider: state.registry.payment_provider("stripe"),
        worker_heartbeat: Some(&state.worker_heartbeat),
    };
    let dashboard = get_admin_dashboard(&state.db, &ctx)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/dashboard"))?;

    Ok(Json(dashboard.into()))
}

// ============================================================================
// Admin Order Endpoints (Authenticated + Audit Trail)
// ============================================================================

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListAdminOrdersQuery {
    pub order_status: Option<OrderStatus>,
    pub payment_status: Option<PaymentStatus>,
    pub fulfillment_status: Option<FulfillmentStatus>,
    /// Free-text search across order number prefix, customer email, last name, company, and SIREN (max 100 chars).
    #[param(max_length = 100, example = "Atelier Nord")]
    pub q: Option<String>,
    /// Inclusive RFC 3339 lower bound on `created_at`.
    #[param(format = DateTime, example = "2026-12-01T00:00:00+01:00")]
    pub created_from: Option<String>,
    /// Exclusive RFC 3339 upper bound, strictly after `created_from`.
    #[param(format = DateTime, example = "2026-12-08T00:00:00+01:00")]
    pub created_to: Option<String>,
    /// Named Admin view tab (`all`, `needs_action`, `awaiting_payment`, `to_ship`, `on_hold`, `canceled`).
    pub view: Option<AdminOrderViewDto>,
    /// Explicit sort order (`newest`, `oldest`, `total_desc`, `total_asc`).
    pub sort: Option<AdminOrderSortDto>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AdminOrderViewCountsQuery {
    pub order_status: Option<OrderStatus>,
    pub payment_status: Option<PaymentStatus>,
    pub fulfillment_status: Option<FulfillmentStatus>,
    /// Free-text search across order number prefix, customer email, last name, company, and SIREN (max 100 chars).
    #[param(max_length = 100, example = "Atelier Nord")]
    pub q: Option<String>,
    /// Inclusive RFC 3339 lower bound on `created_at`.
    #[param(format = DateTime, example = "2026-12-01T00:00:00+01:00")]
    pub created_from: Option<String>,
    /// Exclusive RFC 3339 upper bound, strictly after `created_from`.
    #[param(format = DateTime, example = "2026-12-08T00:00:00+01:00")]
    pub created_to: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ExportAdminOrdersCsvQuery {
    pub order_status: Option<OrderStatus>,
    pub payment_status: Option<PaymentStatus>,
    pub fulfillment_status: Option<FulfillmentStatus>,
    /// Free-text search across order number prefix, customer email, last name, company, and SIREN (max 100 chars).
    #[param(max_length = 100, example = "Atelier Nord")]
    pub q: Option<String>,
    /// Inclusive RFC 3339 lower bound on `created_at`.
    #[param(format = DateTime, example = "2026-12-01T00:00:00+01:00")]
    pub created_from: Option<String>,
    /// Exclusive RFC 3339 upper bound, strictly after `created_from`.
    #[param(format = DateTime, example = "2026-12-08T00:00:00+01:00")]
    pub created_to: Option<String>,
    /// Named Admin view tab (`all`, `needs_action`, `awaiting_payment`, `to_ship`, `on_hold`, `canceled`).
    pub view: Option<AdminOrderViewDto>,
    /// Explicit sort order (`newest`, `oldest`, `total_desc`, `total_asc`).
    pub sort: Option<AdminOrderSortDto>,
    /// Optional comma-separated list of order UUIDs to export (used by bulk table selection).
    pub ids: Option<String>,
}

fn parse_optional_rfc3339(
    raw: Option<&str>,
    field: &str,
    instance: &str,
) -> Result<Option<OffsetDateTime>, ApiError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => Ok(Some(parse_rfc3339_field(v, field, instance)?)),
        None => Ok(None),
    }
}

const EXPORT_ID_LIMIT: usize = 200;

fn parse_optional_uuid_csv(
    raw: Option<&str>,
    instance: &str,
) -> Result<Option<Vec<Uuid>>, ApiError> {
    let Some(raw) = raw else { return Ok(None) };
    let invalid = |message: &str| {
        ApiError::from(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid order selection".to_owned(),
            fields: BTreeMap::from([("ids".to_owned(), vec![message.to_owned()])]),
        })
        .with_instance(instance)
    };
    if raw.trim().is_empty() {
        return Ok(Some(Vec::new()));
    }
    let tokens = raw.split(',').map(str::trim);
    if tokens.clone().count() > EXPORT_ID_LIMIT {
        return Err(invalid("select at most 200 order UUIDs"));
    }
    let mut ids = tokens
        .map(|token| {
            Uuid::parse_str(token).map_err(|_| invalid("expected comma-separated order UUIDs"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    ids.sort_unstable();
    ids.dedup();
    Ok(Some(ids))
}

/// List orders across the 3 orthogonal lifecycle axes, named views, search (`q`), and date range.
#[utoipa::path(
    get,
    path = "/api/admin/v1/orders",
    operation_id = "listAdminOrders",
    tag = "admin",
    params(ListAdminOrdersQuery),
    responses(
        (status = 200, description = "Paginated list of orders", body = AdminOrderListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid filter parameters", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_orders(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<ListAdminOrdersQuery>,
) -> Result<Json<AdminOrderListResponseDto>, ApiError> {
    let instance = "/api/admin/v1/orders";
    let filter = AdminOrderListFilter {
        order_status: query.order_status,
        payment_status: query.payment_status,
        fulfillment_status: query.fulfillment_status,
        q: query.q,
        created_from: parse_optional_rfc3339(
            query.created_from.as_deref(),
            "created_from",
            instance,
        )?,
        created_to: parse_optional_rfc3339(query.created_to.as_deref(), "created_to", instance)?,
        view: query.view.map(Into::into),
        sort: query.sort.map(Into::into),
        ids: None,
        exclude_drafts: false,
        limit: query.limit.unwrap_or(50),
        offset: query.offset.unwrap_or(0),
    };

    let (orders, total) = list_admin_orders(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;

    Ok(Json(AdminOrderListResponseDto {
        items: orders.into_iter().map(Into::into).collect(),
        total,
    }))
}

/// Return per-view order counts (`all`, `needs_action`, `awaiting_payment`, `to_ship`, `on_hold`,
/// `canceled`) sharing the exact same SQL predicate as the dashboard and order list.
#[utoipa::path(
    get,
    path = "/api/admin/v1/orders/view-counts",
    operation_id = "getAdminOrderViewCounts",
    tag = "admin",
    params(AdminOrderViewCountsQuery),
    responses(
        (status = 200, description = "Per-view order counts", body = AdminOrderViewCountsDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid filter parameters", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_order_view_counts(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<AdminOrderViewCountsQuery>,
) -> Result<Json<AdminOrderViewCountsDto>, ApiError> {
    let instance = "/api/admin/v1/orders/view-counts";
    let filter = AdminOrderListFilter {
        order_status: query.order_status,
        payment_status: query.payment_status,
        fulfillment_status: query.fulfillment_status,
        q: query.q,
        created_from: parse_optional_rfc3339(
            query.created_from.as_deref(),
            "created_from",
            instance,
        )?,
        created_to: parse_optional_rfc3339(query.created_to.as_deref(), "created_to", instance)?,
        ..AdminOrderListFilter::default()
    };

    let counts = count_admin_order_views(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;

    Ok(Json(counts.into()))
}

/// Stream matching orders as a UTF-8 BOM `;`-delimited CSV protected against formula injection.
#[utoipa::path(
    get,
    path = "/api/admin/v1/orders/export.csv",
    operation_id = "exportAdminOrdersCsv",
    tag = "admin",
    params(ExportAdminOrdersCsvQuery),
    responses(
        (status = 200, description = "Streamed UTF-8 BOM CSV export of matching orders", content_type = "text/csv", body = String),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid filter parameters", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn export_orders_csv(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<ExportAdminOrdersCsvQuery>,
) -> Result<Response, ApiError> {
    const EXPORT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
    let instance = "/api/admin/v1/orders/export.csv";

    let filter = AdminOrderListFilter {
        order_status: query.order_status,
        payment_status: query.payment_status,
        fulfillment_status: query.fulfillment_status,
        q: query.q,
        created_from: parse_optional_rfc3339(
            query.created_from.as_deref(),
            "created_from",
            instance,
        )?,
        created_to: parse_optional_rfc3339(query.created_to.as_deref(), "created_to", instance)?,
        view: query.view.map(Into::into),
        sort: query.sort.map(Into::into),
        ids: parse_optional_uuid_csv(query.ids.as_deref(), instance)?,
        ..AdminOrderListFilter::default()
    };

    let permit = state.csv_exports.clone().try_acquire_owned().map_err(|_| {
        ApiError::from(GelyanError::TooManyRequests {
            code: "export_busy".to_owned(),
            message: "too many concurrent order exports".to_owned(),
            retry_after_secs: Some(5),
        })
        .with_instance(instance)
    })?;
    let deadline = tokio::time::Instant::now() + EXPORT_TIMEOUT;
    let export = tokio::time::timeout_at(deadline, AdminOrderExport::prepare(&state.db, &filter))
        .await
        .map_err(|_| {
            ApiError::from(GelyanError::ServiceUnavailable {
                message: "order export preflight timed out".to_owned(),
            })
            .with_instance(instance)
        })?
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        "admin started an order export"
    );

    let (tx, rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        let result = tokio::time::timeout_at(deadline, export.stream(&tx)).await;
        drop(permit);
        let err = match result {
            Ok(Ok(())) => return,
            Ok(Err(err)) => err,
            Err(_) => GelyanError::ServiceUnavailable {
                message: "order export exceeded its time budget".to_owned(),
            },
        };
        tracing::warn!(error = %err, "order CSV stream interrupted");
        let _ = tx.send(Err(err)).await;
    });

    let header = format!(
        "\u{feff}{}",
        format_csv_row(&[
            "Numéro",
            "Date",
            "Client",
            "E-mail",
            "Société",
            "SIREN",
            "Statut commande",
            "Statut paiement",
            "Moyen de paiement",
            "Statut expédition",
            "Prochaine action",
            "Total TTC",
            "Encaissé",
        ])
    );
    let rows = ReceiverStream::new(rx).map(|result| -> Result<String, std::io::Error> {
        let order = result.map_err(|_| std::io::Error::other("order CSV stream interrupted"))?;
        let customer = format!(
            "{} {}",
            order.customer_first_name.trim(),
            order.customer_last_name.trim()
        );
        let created_at = format_rfc3339(order.created_at);
        Ok(format_csv_row(&[
            &order.order_number,
            &created_at,
            customer.trim(),
            &order.customer_email,
            order.buyer_company_name.as_deref().unwrap_or(""),
            order.buyer_siren.as_deref().unwrap_or(""),
            order.order_status.as_str(),
            order.payment_status.as_str(),
            order.payment_method_title.as_deref().unwrap_or(""),
            order.fulfillment_status.as_str(),
            order.next_action.as_str(),
            &order.grand_total_display,
            &order.total_paid_display,
        ]))
    });
    let body = Body::from_stream(tokio_stream::once(Ok(header)).chain(rows));
    let response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"commandes-gelyan.csv\"",
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(body)
        .map_err(|err| {
            ApiError::from(GelyanError::Internal {
                message: format!("failed to construct CSV response: {err}"),
            })
            .with_instance(instance)
        })?;
    Ok(response)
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
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminOrderDetailDto>, ApiError> {
    let detail = get_admin_order_detail(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(format!("/api/admin/v1/orders/{id}")))?;
    let channel = crate::withdrawals::admin_channel(&state, &auth, false).await?;
    let cases = gelyan_core::withdrawals::review::linked_cases(&state.db, id, channel).await?;
    let mut dto = AdminOrderDetailDto::from(detail);
    if !cases.is_empty() {
        dto.withdrawal_references = Some(cases);
    }
    Ok(Json(dto))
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
        (status = 409, description = "`refund_in_progress_at_provider`: a PSP (Stripe) refund still pending is being executed by the worker and cannot be settled by hand", body = ProblemDetails, content_type = "application/problem+json"),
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
// Review Lot D (`m11`) — Persisted payment anomaly alerts
// ============================================================================

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListPaymentAlertsQuery {
    /// `open` (default) lists unacknowledged alerts; `all` includes acknowledged ones.
    pub status: Option<PaymentAlertStatusFilterDto>,
    /// Restrict to the alerts of one order.
    pub order_id: Option<Uuid>,
    /// Page size, 1–100 (default 20).
    #[param(minimum = 1, maximum = 100, example = 20)]
    pub limit: Option<i64>,
}

/// List payment anomaly alerts (late webhooks, overpayments, currency mismatches, untracked or
/// permanently failed refunds), newest first, with the install-wide count of open alerts.
#[utoipa::path(
    get,
    path = "/api/admin/v1/payment-alerts",
    operation_id = "listAdminPaymentAlerts",
    tag = "admin",
    params(ListPaymentAlertsQuery),
    responses(
        (status = 200, description = "Payment anomaly alerts", body = AdminPaymentAlertListDto),
        (status = 400, description = "Invalid query parameters", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_payment_alerts_handler(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<ListPaymentAlertsQuery>,
) -> Result<Json<AdminPaymentAlertListDto>, ApiError> {
    let page = list_payment_alerts(
        &state.db,
        &PaymentAlertListFilter {
            status: query.status.unwrap_or_default().into(),
            order_id: query.order_id,
            limit: query.limit.unwrap_or(20),
        },
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/payment-alerts"))?;
    Ok(Json(AdminPaymentAlertListDto {
        items: page.items.into_iter().map(Into::into).collect(),
        open_total: page.open_total,
    }))
}

/// Acknowledge a payment anomaly alert (idempotent: a second call returns the first acknowledgement).
#[utoipa::path(
    post,
    path = "/api/admin/v1/payment-alerts/{id}/acknowledge",
    operation_id = "acknowledgeAdminPaymentAlert",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Payment alert UUID")
    ),
    responses(
        (status = 200, description = "Alert acknowledged", body = AdminPaymentAlertDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing X-Gelyan-Client anti-CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Payment alert not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_acknowledge_payment_alert(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminPaymentAlertDto>, ApiError> {
    let alert = acknowledge_payment_alert(&state.db, id, Some(auth.session.admin.id))
        .await
        .map_err(|err| {
            ApiError::from(err)
                .with_instance(format!("/api/admin/v1/payment-alerts/{id}/acknowledge"))
        })?;
    Ok(Json(alert.into()))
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

pub(crate) fn require_payment_write_role(
    auth: &AuthenticatedAdmin,
    instance: &str,
) -> Result<(), ApiError> {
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
                "role '{}' cannot modify the configuration (requires one of: {})",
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
        (status = 409, description = "Deleting this rule would remove the last active rule or leave a VAT continuity gap", body = ProblemDetails, content_type = "application/problem+json"),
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

/// Atomically schedule a future VAT rate change on an existing tax rule: closes the current rule
/// at `effective_from` 00:00 `Europe/Paris` (`jiff`, DST-safe) and inserts the successor rule in
/// one PostgreSQL transaction (`WITHOUT OVERLAPS` enforced).
#[utoipa::path(
    post,
    path = "/api/admin/v1/tax-rules/{id}/schedule-rate-change",
    operation_id = "scheduleAdminTaxRateChange",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Current tax rule UUID")),
    request_body = ScheduleTaxRateChangeRequestDto,
    responses(
        (status = 201, description = "Current rule closed and successor rule scheduled atomically", body = ScheduledTaxRateChangeResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Tax rule not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Scheduled date overlaps an existing or already-scheduled tax rule", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid rate or past/invalid effective_from date", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_schedule_tax_rate_change(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<ScheduleTaxRateChangeRequestDto>,
) -> Result<(StatusCode, Json<ScheduledTaxRateChangeResponseDto>), ApiError> {
    let instance = format!("/api/admin/v1/tax-rules/{id}/schedule-rate-change");
    require_config_write_role(&auth, &instance)?;

    let new_rate = parse_decimal_field(&body.new_rate, "new_rate", &instance)?;
    let input = ScheduleTaxRateChangeInput {
        new_rate,
        effective_from: body.effective_from,
    };

    let result = schedule_tax_rate_change(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&instance))?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        closed_tax_rule_id = %result.closed_rule.id,
        scheduled_tax_rule_id = %result.scheduled_rule.id,
        new_rate = %result.scheduled_rule.rate,
        effective_from = %result.scheduled_rule.valid_from,
        "admin scheduled atomic VAT rate change"
    );

    Ok((StatusCode::CREATED, Json(result.into())))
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

#[derive(Debug, Deserialize, IntoParams)]
pub struct AdminPickupScopeQuery {
    /// Target channel UUID (defaults to the first active channel).
    pub channel_id: Option<Uuid>,
    /// Target store UUID (defaults to the first active store of the channel).
    pub store_id: Option<Uuid>,
}

pub(crate) async fn resolve_pickup_admin_scope(
    db: &sqlx::PgPool,
    channel_id: Option<Uuid>,
    store_id: Option<Uuid>,
) -> Result<(Uuid, Uuid), GelyanError> {
    let scopes = list_admin_scopes(db).await?;
    let channel = match channel_id {
        Some(cid) => scopes
            .iter()
            .find(|c| c.id == cid)
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("channel {cid}"),
            })?,
        None => scopes.first().ok_or_else(|| GelyanError::NotFound {
            resource: "channel".to_owned(),
        })?,
    };
    let store =
        match store_id {
            Some(sid) => channel.stores.iter().find(|s| s.id == sid).ok_or_else(|| {
                GelyanError::NotFound {
                    resource: format!("store {sid}"),
                }
            })?,
            None => channel
                .stores
                .first()
                .ok_or_else(|| GelyanError::NotFound {
                    resource: "store".to_owned(),
                })?,
        };
    Ok((channel.id, store.id))
}

/// Status code and `fr-FR` explanation shown in the settings section of any pick-up carrier.
fn pickup_status_text(status: gelyan_ext::PickupCarrierStatus) -> (&'static str, &'static str) {
    use gelyan_ext::PickupCarrierStatus as S;
    match status {
        S::Disabled => ("disabled", "Le transporteur est désactivé sur ce canal."),
        S::MissingCredentials => (
            "missing_credentials",
            "Identifiants manquants : renseignez les identifiants du transporteur dans les réglages ci-dessous pour activer les points relais au checkout.",
        ),
        S::InvalidCredentials => (
            "invalid_credentials",
            "Identifiants invalides : vérifiez le format des identifiants du transporteur.",
        ),
        S::CredentialsRefused => (
            "credentials_refused",
            "Le transporteur refuse ces identifiants : le mode de livraison n’est plus proposé aux clients. Corrigez-les, puis relancez le test de connexion.",
        ),
        S::MissingProductCode => (
            "missing_product_code",
            "Code produit manquant : renseignez le code produit de votre contrat transporteur pour activer les points relais au checkout.",
        ),
        S::ProductCodeRefused => (
            "product_code_refused",
            "Le transporteur refuse ce code produit : le mode de livraison n’est plus proposé aux clients. Vérifiez-le dans votre contrat, puis relancez le test de connexion.",
        ),
        S::RequestRefused => (
            "request_refused",
            "Le transporteur refuse la recherche de test : le mode de livraison n’est plus proposé aux clients. Relancez le test de connexion pour voir le code d’erreur, puis contactez votre interlocuteur transporteur.",
        ),
        S::NetworkDisabled => (
            "network_disabled",
            "Les appels au transporteur sont désactivés sur cette boutique de démonstration : le mode de livraison n’est pas proposé.",
        ),
        S::Ready => (
            "ready",
            "Identifiants configurés. Vous pouvez lancer un test de connexion.",
        ),
        S::Unavailable => (
            "unavailable",
            "Impossible de lire la configuration du transporteur pour le moment.",
        ),
    }
}

/// `(ok, status, points found, fr-FR message)` of a connection test. No carrier text is relayed.
fn pickup_test_text(
    outcome: gelyan_ext::PickupConnectionOutcome,
) -> (bool, &'static str, usize, String) {
    use gelyan_ext::PickupConnectionOutcome as O;
    match outcome {
        O::Ready { points_found: 0 } => (
            false,
            "no_points",
            0,
            "Le transporteur a accepté la recherche de test, mais n’a renvoyé aucun point relais. Vérifiez les paramètres de votre contrat.".to_owned(),
        ),
        O::Ready { points_found } => (
            true,
            "ready",
            points_found,
            format!(
                "Connexion réussie : le transporteur a accepté la recherche de test ({points_found} point(s) relais trouvé(s))."
            ),
        ),
        O::CredentialsRefused => (
            false,
            "credentials_refused",
            0,
            "Identifiants refusés par le transporteur, ou compte non activé. Vérifiez-les dans votre contrat.".to_owned(),
        ),
        O::AccountRequired => (
            false,
            "account_required",
            0,
            "Recherche impossible sans compte : renseignez les identifiants de votre contrat transporteur.".to_owned(),
        ),
        O::ReachableWithoutAccount { points_found } => (
            false,
            "reachable_without_account",
            points_found,
            "Le service transporteur répond sans compte, mais vos identifiants restent à renseigner avant de proposer ce mode aux clients.".to_owned(),
        ),
        O::ProductCodeRefused => (
            false,
            "product_code_refused",
            0,
            "Code produit refusé par le transporteur. Vérifiez-le dans votre contrat.".to_owned(),
        ),
        O::Rejected { reason_code } => (
            false,
            "rejected",
            0,
            match reason_code {
                Some(code) => format!(
                    "La requête de test a été refusée par le transporteur (code {code}). Vérifiez vos paramètres."
                ),
                None => "La requête de test a été refusée par le transporteur. Vérifiez vos paramètres.".to_owned(),
            },
        ),
        O::Unavailable => (false, "unavailable", 0, "Service indisponible : le transporteur ne répond pas pour le moment (délai dépassé ou panne). Réessayez plus tard.".to_owned()),
        O::NetworkDisabled => (
            false,
            "network_disabled",
            0,
            "Aucun appel effectué : les appels au transporteur sont désactivés sur cette boutique de démonstration.".to_owned(),
        ),
    }
}

/// Return credential & readiness status for every registered pick-up point shipping carrier.
#[utoipa::path(
    get,
    path = "/api/admin/v1/shipping/pickup-carriers/status",
    operation_id = "getAdminPickupCarriersStatus",
    tag = "admin",
    params(AdminPickupScopeQuery),
    responses(
        (status = 200, description = "Status of registered pick-up point carriers", body = crate::dto::AdminPickupCarriersStatusResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_pickup_carriers_status(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Query(query): Query<AdminPickupScopeQuery>,
) -> Result<Json<crate::dto::AdminPickupCarriersStatusResponseDto>, ApiError> {
    const INSTANCE: &str = "/api/admin/v1/shipping/pickup-carriers/status";
    let (channel_id, store_id) =
        resolve_pickup_admin_scope(&state.db, query.channel_id, query.store_id)
            .await
            .map_err(|err| ApiError::from(err).with_instance(INSTANCE))?;

    let mut carriers = Vec::new();
    for carrier in state.registry.shipping_carriers_vec() {
        if !carrier.supports_pickup_points() {
            continue;
        }
        let status = carrier.pickup_connection_status(channel_id, store_id).await;
        let (status_code, message) = pickup_status_text(status);
        carriers.push(crate::dto::AdminPickupCarrierStatusDto {
            carrier_code: carrier.code().to_owned(),
            carrier_title: carrier.title().to_owned(),
            config_module_id: carrier.pickup_config_module_id().map(str::to_owned),
            status: status_code.to_owned(),
            message: message.to_owned(),
            can_test_connection: carrier.can_test_pickup_connection(status),
        });
    }

    Ok(Json(crate::dto::AdminPickupCarriersStatusResponseDto {
        carriers,
    }))
}

/// Run a synthetic pick-up point lookup (zero customer data) to verify carrier credentials.
///
/// Limited to 10 calls per administrator in 10 minutes: each one uses the merchant's account.
#[utoipa::path(
    post,
    path = "/api/admin/v1/shipping/pickup-carriers/{carrier_code}/test",
    operation_id = "testAdminPickupCarrier",
    tag = "admin",
    params(
        ("carrier_code" = String, Path, description = "Code of a registered pick-up point carrier"),
        AdminPickupScopeQuery,
    ),
    responses(
        (status = 200, description = "Connection test outcome", body = crate::dto::AdminPickupCarrierTestResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Carrier not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 429, description = "Too many connection tests by this administrator", body = ProblemDetails, content_type = "application/problem+json",
            headers(("Retry-After" = u64, description = "Seconds to wait before the next test"))),
    )
)]
pub async fn post_test_pickup_carrier(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(carrier_code): Path<String>,
    Query(query): Query<AdminPickupScopeQuery>,
) -> Result<Response, ApiError> {
    let instance = format!("/api/admin/v1/shipping/pickup-carriers/{carrier_code}/test");
    require_config_write_role(&auth, &instance)?;

    let (channel_id, store_id) =
        resolve_pickup_admin_scope(&state.db, query.channel_id, query.store_id)
            .await
            .map_err(|err| ApiError::from(err).with_instance(&instance))?;

    let carrier = state
        .registry
        .shipping_carriers_vec()
        .into_iter()
        .find(|c| c.code() == carrier_code.trim())
        .ok_or_else(|| {
            ApiError::from(GelyanError::NotFound {
                resource: format!("shipping carrier {carrier_code}"),
            })
            .with_instance(&instance)
        })?;

    let status = carrier.pickup_connection_status(channel_id, store_id).await;
    if !carrier.can_test_pickup_connection(status) {
        // Nothing to prove with this configuration: explain it without calling the carrier.
        let (status, message) = pickup_status_text(status);
        return Ok(Json(crate::dto::AdminPickupCarrierTestResponseDto {
            carrier_code: carrier.code().to_owned(),
            ok: false,
            status: status.to_owned(),
            points_found: 0,
            message: message.to_owned(),
        })
        .into_response());
    }

    // One click is one carrier call made with the merchant's account.
    if let Err(retry_after) = state.pickup_test_limiter.check(auth.session.admin.id) {
        return Ok(crate::storefront::rate_limit_429_response(
            &instance,
            retry_after,
            "Too many carrier connection tests. Please wait before trying again.",
        ));
    }

    let outcome = match carrier.test_pickup_connection(channel_id, store_id).await {
        Ok(outcome) => outcome,
        Err(err) => match gelyan_ext::classify_carrier_error(&err) {
            Some(gelyan_ext::CarrierErrorCategory::Misconfigured) => {
                gelyan_ext::PickupConnectionOutcome::CredentialsRefused
            }
            Some(gelyan_ext::CarrierErrorCategory::Rejected) => {
                gelyan_ext::PickupConnectionOutcome::Rejected { reason_code: None }
            }
            Some(gelyan_ext::CarrierErrorCategory::Unavailable) | None => {
                gelyan_ext::PickupConnectionOutcome::Unavailable
            }
        },
    };
    let (ok, status, points_found, message) = pickup_test_text(outcome);
    let resp = crate::dto::AdminPickupCarrierTestResponseDto {
        carrier_code: carrier.code().to_owned(),
        ok,
        status: status.to_owned(),
        points_found,
        message,
    };

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        carrier_code = %carrier.code(),
        ok = resp.ok,
        status = %resp.status,
        "admin tested pick-up carrier connection"
    );

    Ok(Json(resp).into_response())
}
