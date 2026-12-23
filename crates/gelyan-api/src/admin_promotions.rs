//! Admin HTTP endpoints for Marketing › Cart price rules & coupon codes (Sprint P1.4e,
//! `docs/specs/cart-price-rules-and-coupons.md §9`).

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use gelyan_core::can_manage_marketing_rules;
use gelyan_core::offers::list_rule_references;
use gelyan_core::promotions::{
    CouponMode, GenerateCouponsInput, SalesRuleListFilter, SalesRuleSort, SalesRuleStatus,
    SimulationInput, UpsertSalesRuleInput, create_sales_rule, deactivate_sales_rule,
    delete_sales_rule, enqueue_coupon_batch, export_coupon_batch_csv, get_coupon_batch,
    get_sales_rule, list_customer_groups, list_rule_coupon_batches, list_rule_coupons,
    list_sales_rules, preview_coupon_batch_publication, preview_sales_rule_publication,
    simulate_cart_rules, update_sales_rule,
};
use gelyan_types::{GelyanError, ProblemDetails};
use serde::Deserialize;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::error::{AdminJson, AdminPath, AdminQuery};
use crate::promotions_dto::{
    AdminCouponBatchDto, AdminCouponBatchListResponseDto, AdminCustomerGroupListResponseDto,
    AdminPublicationPreviewDto, AdminRuleReferenceListResponseDto,
    AdminSalesRuleCouponListResponseDto, AdminSalesRuleDetailDto, AdminSalesRuleListResponseDto,
    AdminSimulationResultDto, GenerateAdminCouponsRequestDto,
    PreviewAdminSalesRulePublicationRequestDto, SimulateAdminCartRulesRequestDto,
    UpsertAdminSalesRuleRequestDto,
};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

fn require_marketing_role(auth: &AuthenticatedAdmin, instance: &str) -> Result<(), ApiError> {
    if !can_manage_marketing_rules(&auth.session.admin.role_code) {
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: "managing marketing cart price rules requires admin or super_admin role"
                .to_owned(),
        })
        .with_instance(instance));
    }
    Ok(())
}

fn bad_query_param(field: &str, allowed: &str) -> GelyanError {
    let mut fields = BTreeMap::new();
    fields.insert(
        field.to_owned(),
        vec![format!("expected one of: {allowed}")],
    );
    GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: format!("invalid query parameter '{field}'"),
        fields,
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SalesRuleListQuery {
    pub channel_id: Option<Uuid>,
    /// `"active"`, `"scheduled"`, `"expired"`, or `"inactive"`.
    pub status: Option<String>,
    /// `"automatic"`, `"single_code"`, or `"generated"`.
    pub coupon_mode: Option<String>,
    /// Free-text search on rule name or coupon code.
    pub q: Option<String>,
    /// `"priority_asc"`, `"priority_desc"`, `"created_desc"`, `"name_asc"`, or `"uses_desc"`.
    pub sort: Option<String>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SalesRuleCouponBatchesQuery {
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SalesRuleReferencesQuery {
    /// Free-text search on SKU or product name.
    pub q: Option<String>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SalesRuleCouponsQuery {
    pub batch_id: Option<Uuid>,
    pub q: Option<String>,
    pub page: Option<i64>,
    pub per_page: Option<i64>,
}

/// List available customer groups (including `guest`) for rule targeting & pricing screens.
#[utoipa::path(
    get,
    path = "/api/admin/v1/customer-groups",
    operation_id = "listAdminCustomerGroups",
    tag = "admin",
    responses(
        (status = 200, description = "Customer groups", body = AdminCustomerGroupListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_admin_customer_groups(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
) -> Result<Json<AdminCustomerGroupListResponseDto>, ApiError> {
    let items = list_customer_groups(&state.db)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/customer-groups"))?;
    Ok(Json(AdminCustomerGroupListResponseDto {
        items: items.into_iter().map(Into::into).collect(),
    }))
}

/// List cart price rules with server-computed status, filters, and sort.
#[utoipa::path(
    get,
    path = "/api/admin/v1/marketing/sales-rules",
    operation_id = "listAdminSalesRules",
    tag = "admin",
    params(SalesRuleListQuery),
    responses(
        (status = 200, description = "Paginated cart price rules", body = AdminSalesRuleListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid filter parameter", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_sales_rules_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<SalesRuleListQuery>,
) -> Result<Json<AdminSalesRuleListResponseDto>, ApiError> {
    let instance = "/api/admin/v1/marketing/sales-rules";
    require_marketing_role(&auth, instance)?;

    let status = match query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some("active") => Some(SalesRuleStatus::Active),
        Some("scheduled") => Some(SalesRuleStatus::Scheduled),
        Some("expired") => Some(SalesRuleStatus::Expired),
        Some("inactive") => Some(SalesRuleStatus::Inactive),
        Some(_) => {
            return Err(ApiError::from(bad_query_param(
                "status",
                "active, scheduled, expired, inactive",
            ))
            .with_instance(instance));
        }
    };
    let coupon_mode = match query
        .coupon_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => Some(
            CouponMode::parse_input(raw, "coupon_mode")
                .map_err(|err| ApiError::from(err).with_instance(instance))?,
        ),
    };
    let sort = match query
        .sort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None | Some("priority_asc") => SalesRuleSort::PriorityAsc,
        Some("priority_desc") => SalesRuleSort::PriorityDesc,
        Some("created_desc") => SalesRuleSort::CreatedDesc,
        Some("name_asc") => SalesRuleSort::NameAsc,
        Some("uses_desc") => SalesRuleSort::UsesDesc,
        Some(_) => {
            return Err(ApiError::from(bad_query_param(
                "sort",
                "priority_asc, priority_desc, created_desc, name_asc, uses_desc",
            ))
            .with_instance(instance));
        }
    };

    let filter = SalesRuleListFilter {
        channel_id: query.channel_id,
        status,
        coupon_mode,
        q: query.q,
        sort,
        page: query.page.unwrap_or(1),
        per_page: query.per_page.unwrap_or(20),
    };
    let page = list_sales_rules(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(page.into()))
}

/// Create a cart price rule.
#[utoipa::path(
    post,
    path = "/api/admin/v1/marketing/sales-rules",
    operation_id = "createAdminSalesRule",
    tag = "admin",
    request_body = UpsertAdminSalesRuleRequestDto,
    responses(
        (status = 201, description = "Created cart price rule", body = AdminSalesRuleDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing CSRF header or insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Active priority conflict (`sales_rule_priority_conflict`), duplicate coupon code, or a publication that changed since its preview (`sales_rule_publication_changed`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_sales_rule(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(body): AdminJson<UpsertAdminSalesRuleRequestDto>,
) -> Result<(StatusCode, Json<AdminSalesRuleDetailDto>), ApiError> {
    let instance = "/api/admin/v1/marketing/sales-rules";
    require_marketing_role(&auth, instance)?;
    let input = UpsertSalesRuleInput::try_from(body)
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    let carriers = state.registry.shipping_carriers_vec();
    let created = create_sales_rule(&state.db, &input, &carriers)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Fetch a single cart price rule with full conditions, local validity strings, and Omnibus qualification.
#[utoipa::path(
    get,
    path = "/api/admin/v1/marketing/sales-rules/{id}",
    operation_id = "getAdminSalesRule",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Sales rule UUID")),
    responses(
        (status = 200, description = "Cart price rule detail", body = AdminSalesRuleDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Rule not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_sales_rule_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminSalesRuleDetailDto>, ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}");
    require_marketing_role(&auth, &instance)?;
    let detail = get_sales_rule(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(detail.into()))
}

/// List the 30-day reference prices of an announced reduction, by product, group and destination.
/// Still answers after the rule was deleted.
#[utoipa::path(
    get,
    path = "/api/admin/v1/marketing/sales-rules/{id}/references",
    operation_id = "listAdminSalesRuleReferences",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Sales rule UUID"), SalesRuleReferencesQuery),
    responses(
        (status = 200, description = "Paginated reference prices", body = AdminRuleReferenceListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Rule not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid pagination", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_sales_rule_references_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminQuery(query): AdminQuery<SalesRuleReferencesQuery>,
) -> Result<Json<AdminRuleReferenceListResponseDto>, ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}/references");
    require_marketing_role(&auth, &instance)?;
    let page = list_rule_references(
        &state.db,
        id,
        query.q.as_deref(),
        query.page.unwrap_or(1),
        query.per_page.unwrap_or(20),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(page.into()))
}

/// Update an existing cart price rule.
#[utoipa::path(
    put,
    path = "/api/admin/v1/marketing/sales-rules/{id}",
    operation_id = "updateAdminSalesRule",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Sales rule UUID")),
    request_body = UpsertAdminSalesRuleRequestDto,
    responses(
        (status = 200, description = "Updated cart price rule", body = AdminSalesRuleDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing CSRF header or insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Rule not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Priority conflict (`sales_rule_priority_conflict`), concurrent edit conflict, immutable channel/code change, or a publication that changed since its preview (`sales_rule_publication_changed`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_sales_rule(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<UpsertAdminSalesRuleRequestDto>,
) -> Result<Json<AdminSalesRuleDetailDto>, ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}");
    require_marketing_role(&auth, &instance)?;
    let input = UpsertSalesRuleInput::try_from(body)
        .map_err(|err| ApiError::from(err).with_instance(instance.clone()))?;
    let carriers = state.registry.shipping_carriers_vec();
    let updated = update_sales_rule(&state.db, id, &input, &carriers)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(updated.into()))
}

/// Delete a cart price rule that has never been used by any order.
#[utoipa::path(
    delete,
    path = "/api/admin/v1/marketing/sales-rules/{id}",
    operation_id = "deleteAdminSalesRule",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Sales rule UUID")),
    responses(
        (status = 204, description = "Cart price rule deleted"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing CSRF header or insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Rule not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Rule has order usages and can only be deactivated", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_sales_rule_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<StatusCode, ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}");
    require_marketing_role(&auth, &instance)?;
    delete_sales_rule(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Deactivate a cart price rule (`is_active = false`). Safe for rules already referenced by orders.
#[utoipa::path(
    post,
    path = "/api/admin/v1/marketing/sales-rules/{id}/deactivate",
    operation_id = "deactivateAdminSalesRule",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Sales rule UUID")),
    responses(
        (status = 200, description = "Deactivated cart price rule", body = AdminSalesRuleDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing CSRF header or insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Rule not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_deactivate_sales_rule(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminSalesRuleDetailDto>, ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}/deactivate");
    require_marketing_role(&auth, &instance)?;
    let detail = deactivate_sales_rule(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(detail.into()))
}

/// List paginated coupon codes belonging to a sales rule.
#[utoipa::path(
    get,
    path = "/api/admin/v1/marketing/sales-rules/{id}/coupons",
    operation_id = "listAdminSalesRuleCoupons",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Sales rule UUID"),
        SalesRuleCouponsQuery,
    ),
    responses(
        (status = 200, description = "Paginated coupon codes", body = AdminSalesRuleCouponListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Rule not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_sales_rule_coupons_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminQuery(query): AdminQuery<SalesRuleCouponsQuery>,
) -> Result<Json<AdminSalesRuleCouponListResponseDto>, ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}/coupons");
    require_marketing_role(&auth, &instance)?;
    let page = list_rule_coupons(
        &state.db,
        id,
        query.q.as_deref(),
        query.batch_id,
        query.page.unwrap_or(1),
        query.per_page.unwrap_or(50),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(page.into()))
}

/// List coupon generation batches for a `generated`-mode sales rule.
#[utoipa::path(
    get,
    path = "/api/admin/v1/marketing/sales-rules/{id}/coupons/batches",
    operation_id = "listAdminSalesRuleCouponBatches",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Sales rule UUID"), SalesRuleCouponBatchesQuery),
    responses(
        (status = 200, description = "Coupon generation batches", body = AdminCouponBatchListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Rule not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_sales_rule_coupon_batches_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminQuery(query): AdminQuery<SalesRuleCouponBatchesQuery>,
) -> Result<Json<AdminCouponBatchListResponseDto>, ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}/coupons/batches");
    require_marketing_role(&auth, &instance)?;
    let page = list_rule_coupon_batches(
        &state.db,
        id,
        query.page.unwrap_or(1),
        query.per_page.unwrap_or(20),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(AdminCouponBatchListResponseDto {
        items: page.items.into_iter().map(Into::into).collect(),
        total: page.total,
        page: page.page,
        per_page: page.per_page,
        has_pending: page.has_pending,
    }))
}

/// Enqueue an asynchronous coupon batch generation job (`async_jobs`, up to 100,000 codes).
#[utoipa::path(
    post,
    path = "/api/admin/v1/marketing/sales-rules/{id}/coupons/generate",
    operation_id = "generateAdminSalesRuleCoupons",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Sales rule UUID")),
    request_body = GenerateAdminCouponsRequestDto,
    responses(
        (status = 202, description = "Coupon generation batch queued", body = AdminCouponBatchDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing CSRF header or insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Rule not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "These codes start a campaign that changed since its preview (`sales_rule_publication_changed`)", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid generation parameters or rule is not in generated mode", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_generate_sales_rule_coupons(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<GenerateAdminCouponsRequestDto>,
) -> Result<(StatusCode, Json<AdminCouponBatchDto>), ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}/coupons/generate");
    require_marketing_role(&auth, &instance)?;
    let input = GenerateCouponsInput::try_from(body)
        .map_err(|err| ApiError::from(err).with_instance(instance.clone()))?;
    let batch = enqueue_coupon_batch(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok((StatusCode::ACCEPTED, Json(batch.into())))
}

/// Preview what new codes for this rule would start (strictly read-only): a campaign whose last code
/// is used, or that has none yet, launches with the first one it receives.
#[utoipa::path(
    get,
    path = "/api/admin/v1/marketing/sales-rules/{id}/coupons/publication-preview",
    operation_id = "previewAdminSalesRuleCoupons",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Sales rule UUID")),
    responses(
        (status = 200, description = "Classification, scope and confirmation needed", body = AdminPublicationPreviewDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Rule not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_preview_sales_rule_coupons(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminPublicationPreviewDto>, ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}/coupons/publication-preview");
    require_marketing_role(&auth, &instance)?;
    let preview = preview_coupon_batch_publication(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(preview.into()))
}

/// Fetch status and progress of a single coupon generation batch.
#[utoipa::path(
    get,
    path = "/api/admin/v1/marketing/sales-rules/{id}/coupons/batches/{batch_id}",
    operation_id = "getAdminSalesRuleCouponBatch",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Sales rule UUID"),
        ("batch_id" = Uuid, Path, description = "Coupon batch UUID"),
    ),
    responses(
        (status = 200, description = "Coupon batch status", body = AdminCouponBatchDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Batch not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_sales_rule_coupon_batch_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((id, batch_id)): AdminPath<(Uuid, Uuid)>,
) -> Result<Json<AdminCouponBatchDto>, ApiError> {
    let instance = format!("/api/admin/v1/marketing/sales-rules/{id}/coupons/batches/{batch_id}");
    require_marketing_role(&auth, &instance)?;
    let batch = get_coupon_batch(&state.db, id, batch_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(batch.into()))
}

/// Export generated coupon codes for a batch as a formula-safe UTF-8 CSV attachment.
#[utoipa::path(
    get,
    path = "/api/admin/v1/marketing/sales-rules/{id}/coupons/batches/{batch_id}/export.csv",
    operation_id = "exportAdminSalesRuleCouponBatchCsv",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Sales rule UUID"),
        ("batch_id" = Uuid, Path, description = "Coupon batch UUID"),
    ),
    responses(
        (status = 200, description = "CSV file of coupon codes for the batch", content_type = "text/csv"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Batch not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn export_sales_rule_coupon_batch_csv(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((id, batch_id)): AdminPath<(Uuid, Uuid)>,
) -> Result<Response, ApiError> {
    let instance =
        format!("/api/admin/v1/marketing/sales-rules/{id}/coupons/batches/{batch_id}/export.csv");
    require_marketing_role(&auth, &instance)?;

    let _permit = state.csv_exports.try_acquire().map_err(|_| {
        ApiError::from(GelyanError::TooManyRequests {
            code: "export_busy".to_owned(),
            message: "another CSV export is currently in progress; retry shortly".to_owned(),
            retry_after_secs: Some(5),
        })
        .with_instance(instance.clone())
    })?;

    let (filename, csv) = export_coupon_batch_csv(&state.db, id, batch_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance.clone()))?;

    let disposition = format!("attachment; filename=\"{filename}\"");
    let disp_val = HeaderValue::from_str(&disposition).map_err(|err| {
        ApiError::from(GelyanError::Internal {
            message: format!("invalid Content-Disposition header: {err}"),
        })
        .with_instance(instance)
    })?;

    let mut response = (StatusCode::OK, csv).into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(header::CONTENT_DISPOSITION, disp_val);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Preview what saving a draft rule would publish (strictly read-only): its real classification,
/// the products an announced reduction reaches and leaves out, and whether the scope must be
/// confirmed first.
#[utoipa::path(
    post,
    path = "/api/admin/v1/marketing/sales-rules/publication-preview",
    operation_id = "previewAdminSalesRulePublication",
    tag = "admin",
    request_body = PreviewAdminSalesRulePublicationRequestDto,
    responses(
        (status = 200, description = "Classification, scope and confirmation needed", body = AdminPublicationPreviewDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing CSRF header or insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Channel not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid draft rule", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_preview_sales_rule_publication(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(body): AdminJson<PreviewAdminSalesRulePublicationRequestDto>,
) -> Result<Json<AdminPublicationPreviewDto>, ApiError> {
    let instance = "/api/admin/v1/marketing/sales-rules/publication-preview";
    require_marketing_role(&auth, instance)?;
    let input = UpsertSalesRuleInput::try_from(body.rule)
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    let carriers = state.registry.shipping_carriers_vec();
    let preview = preview_sales_rule_publication(&state.db, body.sales_rule_id, &input, &carriers)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(preview.into()))
}

/// Simulate cart price rules on a sample basket using the real server calculation engine (strictly read-only).
#[utoipa::path(
    post,
    path = "/api/admin/v1/marketing/sales-rules/simulate",
    operation_id = "simulateAdminSalesRules",
    tag = "admin",
    request_body = SimulateAdminCartRulesRequestDto,
    responses(
        (status = 200, description = "Simulated cart lines, applied rules, VAT breakdown, and totals", body = AdminSimulationResultDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Missing CSRF header or insufficient role", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Channel or product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid simulation basket or draft rule", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_simulate_sales_rules(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(body): AdminJson<SimulateAdminCartRulesRequestDto>,
) -> Result<Json<AdminSimulationResultDto>, ApiError> {
    let instance = "/api/admin/v1/marketing/sales-rules/simulate";
    require_marketing_role(&auth, instance)?;
    let req = SimulationInput::try_from(body)
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    let carriers = state.registry.shipping_carriers_vec();
    let result = simulate_cart_rules(&state.db, &req, &carriers)
        .await
        .map_err(|err| ApiError::from(err).with_instance(instance))?;
    Ok(Json(result.into()))
}
