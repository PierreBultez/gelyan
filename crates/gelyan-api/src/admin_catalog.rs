//! Sprint 3 Admin Catalog HTTP API (`/api/admin/v1/*`):
//! - Tax classes (`GET /tax-classes`)
//! - Hybrid Attributes, Options & Attribute Sets (`operator` = read-only per Option A)
//! - Hierarchical `ltree` Categories & moves (`operator` = read/write; store root category = admin/super_admin)
//! - Simple Products CRUD, Draft Deletion, Archival, Prices, Promotions & Lossy WebP Media (`operator` = read/write)
//!
//! All mutations are CSRF-protected (`X-Gelyan-Client` middleware on `/api/admin/v1`) and emit
//! structured audit events on the `gelyan::audit` target.

use std::collections::BTreeMap;
use std::str::FromStr;

use crate::error::{AdminJson, AdminMultipart, AdminPath, AdminQuery, admin_multipart_error};
use axum::Json;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::StatusCode;
use gelyan_core::attributes::{count_attribute_product_usage, count_attribute_set_product_usage};
use gelyan_core::{
    AdminProductListFilter, AttributeSetItemInput, CATALOG_SCHEMA_WRITE_ROLES,
    CreateAdminProductInput, CreateAttributeDefinitionInput, CreateAttributeOptionInput,
    CreateAttributeSetInput, CreateCategoryInput, CreateProductPriceInput,
    CreateProductPromotionInput, GenerateVariantAxisInput, GenerateVariantsInput,
    MAX_MEDIA_UPLOAD_BYTES, MoveCategoryInput, ProductChannelInput, ProductInventoryInput,
    ProductTranslationInput, UpdateAdminProductInput, UpdateAttributeDefinitionInput,
    UpdateAttributeOptionInput, UpdateAttributeSetInput, UpdateCategoryInput, VariantAxisInput,
    VariantGenerationOverride, VariantImageRule, VariantPriceRule, VariantStockRule,
    VariantWeightRule, archive_admin_product, attach_product_variants, can_write_catalog_schema,
    count_admin_product_views, create_admin_product, create_attribute_definition,
    create_attribute_option, create_attribute_set, create_category, create_product_price,
    create_product_promotion, delete_attribute_definition, delete_attribute_option_swatch_image,
    delete_attribute_option_with_storage, delete_attribute_set, delete_category,
    delete_draft_product, delete_product_media, delete_product_price, delete_product_promotion,
    detach_product_variant, generate_product_variants, get_admin_product_for_store,
    get_attribute_definition, get_attribute_set, get_category_tree, get_full_category_tree,
    list_admin_products, list_attachable_variant_candidates, list_attribute_definitions,
    list_attribute_sets, list_product_variants, list_tax_classes, move_category,
    reorder_product_media, set_product_variant_axes, set_store_root_category, update_admin_product,
    update_attribute_definition, update_attribute_option_with_storage, update_attribute_set,
    update_category, update_product_media, upload_attribute_option_swatch_image,
    upload_product_media,
};
use gelyan_types::{GelyanError, ProblemDetails};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::catalog_dto::{
    AdminAttributeDefinitionDto, AdminAttributeListResponseDto, AdminAttributeOptionDto,
    AdminAttributeSetDto, AdminAttributeSetListResponseDto, AdminCategoryDetailDto,
    AdminCategoryTreeResponseDto, AdminProductDetailDto, AdminProductListResponseDto,
    AdminProductMediaListResponseDto, AdminProductPriceDto, AdminProductPromotionDto,
    AdminProductStockStateDto, AdminProductVariantsResponseDto, AdminProductViewCountsDto,
    AdminProductViewDto, AdminTaxClassesResponseDto, AdminVariantAxesResponseDto,
    AttachProductVariantsRequestDto, AttachableVariantCandidatesResponseDto,
    CreateAdminAttributeOptionRequestDto, CreateAdminAttributeRequestDto,
    CreateAdminAttributeSetRequestDto, CreateAdminCategoryRequestDto,
    CreateAdminProductPriceRequestDto, CreateAdminProductPromotionRequestDto,
    CreateAdminProductRequestDto, GenerateVariantsRequestDto, GenerateVariantsResponseDto,
    MoveAdminCategoryRequestDto, ProductMediaDto, ReorderAdminProductMediaRequestDto,
    SetProductVariantAxesRequestDto, SetStoreRootCategoryRequestDto,
    UpdateAdminAttributeOptionRequestDto, UpdateAdminAttributeRequestDto,
    UpdateAdminAttributeSetRequestDto, UpdateAdminCategoryRequestDto,
    UpdateAdminProductMediaRequestDto, UpdateAdminProductRequestDto,
    UploadAdminProductMediaFormDto, UploadSwatchImageFormDto, VariantImageRuleDto,
    VariantPriceRuleDto, VariantStockRuleDto, VariantWeightRuleDto,
};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

/// Request body limit for `POST /products/{id}/media`: the 10 MiB image cap plus 1 MiB of
/// multipart overhead (boundaries, `role`, `alt_*` fields).
pub const MEDIA_UPLOAD_BODY_LIMIT_BYTES: usize = MAX_MEDIA_UPLOAD_BYTES + 1024 * 1024;

fn media_too_large_err(inst: &str) -> ApiError {
    let mut fields = BTreeMap::new();
    fields.insert(
        "file".to_owned(),
        vec![format!(
            "image exceeds maximum size of {MAX_MEDIA_UPLOAD_BYTES} bytes"
        )],
    );
    ApiError::from(GelyanError::Validation {
        code: "media_too_large".to_owned(),
        message: "uploaded image exceeds maximum allowed size".to_owned(),
        fields,
    })
    .with_instance(inst)
}

pub(crate) fn ensure_can_write_catalog_schema(
    auth: &AuthenticatedAdmin,
    instance: &str,
    action: &str,
) -> Result<(), ApiError> {
    let admin = &auth.session.admin;
    if !can_write_catalog_schema(&admin.role_code) {
        tracing::warn!(
            target: "gelyan::audit",
            admin_id = %admin.id,
            role = %admin.role_code,
            action,
            "catalog schema mutation rejected: role is read-only for catalog schema"
        );
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: format!(
                "role '{}' cannot modify catalog schema (requires one of: {})",
                admin.role_code,
                CATALOG_SCHEMA_WRITE_ROLES.join(", ")
            ),
        })
        .with_instance(instance));
    }
    Ok(())
}

fn parse_decimal_field(raw: &str, field: &str) -> Result<Decimal, ApiError> {
    Decimal::from_str(raw.trim()).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec!["must be a valid decimal string".to_owned()],
        );
        ApiError::from(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!("invalid decimal value for '{field}'"),
            fields,
        })
    })
}

fn parse_rfc3339_field(raw: &str, field: &str) -> Result<OffsetDateTime, ApiError> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("infinity") || trimmed.eq_ignore_ascii_case("-infinity") {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec![
                "'infinity' timestamps are forbidden; omit or pass null for an open upper bound"
                    .to_owned(),
            ],
        );
        return Err(ApiError::from(GelyanError::Validation {
            code: "invalid_valid_period".to_owned(),
            message: format!("'{field}' cannot be infinity"),
            fields,
        }));
    }
    OffsetDateTime::parse(trimmed, &Rfc3339).map_err(|_| {
        let mut fields = BTreeMap::new();
        fields.insert(
            field.to_owned(),
            vec!["must be a valid RFC 3339 timestamp".to_owned()],
        );
        ApiError::from(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: format!("invalid RFC 3339 timestamp for '{field}'"),
            fields,
        })
    })
}

// ============================================================================
// Tax Classes
// ============================================================================

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListTaxClassesQuery {
    /// Optional filter (`product` or `customer`).
    pub class_type: Option<String>,
}

/// List tax classes for product/customer forms.
#[utoipa::path(
    get,
    path = "/api/admin/v1/tax-classes",
    operation_id = "listAdminTaxClasses",
    tag = "admin",
    params(ListTaxClassesQuery),
    responses(
        (status = 200, description = "Tax classes list", body = AdminTaxClassesResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_tax_classes_handler(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Query(query): Query<ListTaxClassesQuery>,
) -> Result<Json<AdminTaxClassesResponseDto>, ApiError> {
    let items = list_tax_classes(&state.db, query.class_type.as_deref())
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/tax-classes"))?;
    Ok(Json(AdminTaxClassesResponseDto {
        items: items.into_iter().map(Into::into).collect(),
    }))
}

// ============================================================================
// Attribute Definitions, Options & Attribute Sets (Option A: operator read-only)
// ============================================================================

/// List all typed attribute definitions with their ordered options.
#[utoipa::path(
    get,
    path = "/api/admin/v1/attributes",
    operation_id = "listAdminAttributes",
    tag = "admin",
    responses(
        (status = 200, description = "Attribute definitions", body = AdminAttributeListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_attributes(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
) -> Result<Json<AdminAttributeListResponseDto>, ApiError> {
    let items = list_attribute_definitions(&state.db)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/attributes"))?;
    let counts = count_attribute_product_usage(&state.db)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/attributes"))?;
    Ok(Json(AdminAttributeListResponseDto {
        items: items
            .into_iter()
            .map(|item| {
                let mut dto = AdminAttributeDefinitionDto::from(item);
                dto.product_count = Some(*counts.get(&dto.id).unwrap_or(&0));
                dto
            })
            .collect(),
    }))
}

/// Fetch a single attribute definition by UUID.
#[utoipa::path(
    get,
    path = "/api/admin/v1/attributes/{id}",
    operation_id = "getAdminAttribute",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Attribute definition UUID")),
    responses(
        (status = 200, description = "Attribute definition", body = AdminAttributeDefinitionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_attribute(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
) -> Result<Json<AdminAttributeDefinitionDto>, ApiError> {
    let item = get_attribute_definition(&state.db, id)
        .await
        .map_err(|err| {
            ApiError::from(err).with_instance(format!("/api/admin/v1/attributes/{id}"))
        })?;
    Ok(Json(item.into()))
}

/// Create a new typed attribute definition (`super_admin` / `admin` only).
#[utoipa::path(
    post,
    path = "/api/admin/v1/attributes",
    operation_id = "createAdminAttribute",
    tag = "admin",
    request_body = CreateAdminAttributeRequestDto,
    responses(
        (status = 201, description = "Attribute definition created", body = AdminAttributeDefinitionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Code already exists", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_attribute(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Json(body): Json<CreateAdminAttributeRequestDto>,
) -> Result<(StatusCode, Json<AdminAttributeDefinitionDto>), ApiError> {
    ensure_can_write_catalog_schema(&auth, "/api/admin/v1/attributes", "create_attribute")?;
    let input = CreateAttributeDefinitionInput {
        code: body.code,
        label_i18n: body.label_i18n,
        data_type: body.data_type,
        is_translatable: body.is_translatable,
        is_filterable: body.is_filterable,
        is_searchable: body.is_searchable,
        is_variant_axis: body.is_variant_axis,
        is_required: body.is_required,
        display_mode: body.display_mode,
        update_preview_image: body.update_preview_image,
        use_product_image_for_swatch: body.use_product_image_for_swatch,
        show_in_product_list: body.show_in_product_list,
        sort_order: body.sort_order,
        is_filterable_in_search: body.is_filterable_in_search,
        facet_position: body.facet_position,
    };
    let created = create_attribute_definition(&state.db, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/attributes"))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_id = %created.id,
        code = %created.code,
        "admin created attribute definition"
    );
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Update mutable flags/labels on an attribute definition (`super_admin` / `admin` only).
#[utoipa::path(
    patch,
    path = "/api/admin/v1/attributes/{id}",
    operation_id = "updateAdminAttribute",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Attribute definition UUID")),
    request_body = UpdateAdminAttributeRequestDto,
    responses(
        (status = 200, description = "Attribute definition updated", body = AdminAttributeDefinitionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_attribute(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateAdminAttributeRequestDto>,
) -> Result<Json<AdminAttributeDefinitionDto>, ApiError> {
    let inst = format!("/api/admin/v1/attributes/{id}");
    ensure_can_write_catalog_schema(&auth, &inst, "update_attribute")?;
    let input = UpdateAttributeDefinitionInput {
        label_i18n: body.label_i18n,
        is_filterable: body.is_filterable,
        is_searchable: body.is_searchable,
        is_variant_axis: body.is_variant_axis,
        is_required: body.is_required,
        display_mode: body.display_mode,
        update_preview_image: body.update_preview_image,
        use_product_image_for_swatch: body.use_product_image_for_swatch,
        show_in_product_list: body.show_in_product_list,
        sort_order: body.sort_order,
        is_filterable_in_search: body.is_filterable_in_search,
        facet_position: body.facet_position,
    };
    let updated = update_attribute_definition(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_id = %id,
        "admin updated attribute definition"
    );
    Ok(Json(updated.into()))
}

/// Delete an attribute definition (`super_admin` / `admin` only).
#[utoipa::path(
    delete,
    path = "/api/admin/v1/attributes/{id}",
    operation_id = "deleteAdminAttribute",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Attribute definition UUID")),
    responses(
        (status = 204, description = "Attribute definition deleted"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_attribute(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/attributes/{id}");
    ensure_can_write_catalog_schema(&auth, &inst, "delete_attribute")?;
    delete_attribute_definition(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_id = %id,
        "admin deleted attribute definition"
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Create a normalized option on a `select` or `multiselect` attribute (`super_admin` / `admin` only).
#[utoipa::path(
    post,
    path = "/api/admin/v1/attributes/{id}/options",
    operation_id = "createAdminAttributeOption",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Attribute definition UUID")),
    request_body = CreateAdminAttributeOptionRequestDto,
    responses(
        (status = 201, description = "Attribute option created", body = AdminAttributeOptionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Attribute not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Option code already exists", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_attribute_option(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<CreateAdminAttributeOptionRequestDto>,
) -> Result<(StatusCode, Json<AdminAttributeOptionDto>), ApiError> {
    let inst = format!("/api/admin/v1/attributes/{id}/options");
    ensure_can_write_catalog_schema(&auth, &inst, "create_attribute_option")?;
    let input = CreateAttributeOptionInput {
        code: body.code,
        label_i18n: body.label_i18n,
        swatch_type: body.swatch_type,
        swatch_value: body.swatch_value,
        sort_order: body.sort_order,
    };
    let created = create_attribute_option(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_id = %id,
        option_id = %created.id,
        "admin created attribute option"
    );
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Update an existing attribute option (`super_admin` / `admin` only).
#[utoipa::path(
    patch,
    path = "/api/admin/v1/attributes/{id}/options/{option_id}",
    operation_id = "updateAdminAttributeOption",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Attribute definition UUID"),
        ("option_id" = Uuid, Path, description = "Attribute option UUID"),
    ),
    request_body = UpdateAdminAttributeOptionRequestDto,
    responses(
        (status = 200, description = "Attribute option updated", body = AdminAttributeOptionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Option not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_attribute_option(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path((id, option_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<UpdateAdminAttributeOptionRequestDto>,
) -> Result<Json<AdminAttributeOptionDto>, ApiError> {
    let inst = format!("/api/admin/v1/attributes/{id}/options/{option_id}");
    ensure_can_write_catalog_schema(&auth, &inst, "update_attribute_option")?;
    let swatch_value = if body.clear_swatch_value {
        Some(None)
    } else {
        body.swatch_value.map(Some)
    };
    let input = UpdateAttributeOptionInput {
        label_i18n: body.label_i18n,
        swatch_type: body.swatch_type,
        swatch_value,
        sort_order: body.sort_order,
    };
    let updated = update_attribute_option_with_storage(
        &state.db,
        state.registry.media_storage().as_deref(),
        id,
        option_id,
        &input,
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_id = %id,
        option_id = %option_id,
        "admin updated attribute option"
    );
    Ok(Json(updated.into()))
}

/// Delete an attribute option (`super_admin` / `admin` only).
#[utoipa::path(
    delete,
    path = "/api/admin/v1/attributes/{id}/options/{option_id}",
    operation_id = "deleteAdminAttributeOption",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Attribute definition UUID"),
        ("option_id" = Uuid, Path, description = "Attribute option UUID"),
    ),
    responses(
        (status = 204, description = "Attribute option deleted"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Option not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_attribute_option_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path((id, option_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/attributes/{id}/options/{option_id}");
    ensure_can_write_catalog_schema(&auth, &inst, "delete_attribute_option")?;
    delete_attribute_option_with_storage(
        &state.db,
        state.registry.media_storage().as_deref(),
        id,
        option_id,
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_id = %id,
        option_id = %option_id,
        "admin deleted attribute option"
    );
    Ok(StatusCode::NO_CONTENT)
}

/// List all attribute sets and their assigned attributes.
#[utoipa::path(
    get,
    path = "/api/admin/v1/attribute-sets",
    operation_id = "listAdminAttributeSets",
    tag = "admin",
    responses(
        (status = 200, description = "Attribute sets", body = AdminAttributeSetListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_attribute_sets_handler(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
) -> Result<Json<AdminAttributeSetListResponseDto>, ApiError> {
    let items = list_attribute_sets(&state.db)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/attribute-sets"))?;
    let counts = count_attribute_set_product_usage(&state.db)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/attribute-sets"))?;
    Ok(Json(AdminAttributeSetListResponseDto {
        items: items
            .into_iter()
            .map(|item| {
                let mut dto = AdminAttributeSetDto::from(item);
                dto.product_count = Some(*counts.get(&dto.id).unwrap_or(&0));
                dto
            })
            .collect(),
    }))
}

/// Fetch a single attribute set by UUID.
#[utoipa::path(
    get,
    path = "/api/admin/v1/attribute-sets/{id}",
    operation_id = "getAdminAttributeSet",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Attribute set UUID")),
    responses(
        (status = 200, description = "Attribute set", body = AdminAttributeSetDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_attribute_set_handler(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
) -> Result<Json<AdminAttributeSetDto>, ApiError> {
    let item = get_attribute_set(&state.db, id).await.map_err(|err| {
        ApiError::from(err).with_instance(format!("/api/admin/v1/attribute-sets/{id}"))
    })?;
    Ok(Json(item.into()))
}

/// Create a new attribute set (`super_admin` / `admin` only).
#[utoipa::path(
    post,
    path = "/api/admin/v1/attribute-sets",
    operation_id = "createAdminAttributeSet",
    tag = "admin",
    request_body = CreateAdminAttributeSetRequestDto,
    responses(
        (status = 201, description = "Attribute set created", body = AdminAttributeSetDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Code already exists", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_attribute_set(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Json(body): Json<CreateAdminAttributeSetRequestDto>,
) -> Result<(StatusCode, Json<AdminAttributeSetDto>), ApiError> {
    ensure_can_write_catalog_schema(
        &auth,
        "/api/admin/v1/attribute-sets",
        "create_attribute_set",
    )?;
    let input = CreateAttributeSetInput {
        code: body.code,
        name: body.name,
        items: body
            .items
            .into_iter()
            .map(|i| AttributeSetItemInput {
                attribute_id: i.attribute_id,
                group_name: i.group_name,
                sort_order: i.sort_order,
            })
            .collect(),
    };
    let created = create_attribute_set(&state.db, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/attribute-sets"))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_set_id = %created.id,
        code = %created.code,
        "admin created attribute set"
    );
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Update an attribute set's name and/or attribute list (`super_admin` / `admin` only).
#[utoipa::path(
    patch,
    path = "/api/admin/v1/attribute-sets/{id}",
    operation_id = "updateAdminAttributeSet",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Attribute set UUID")),
    request_body = UpdateAdminAttributeSetRequestDto,
    responses(
        (status = 200, description = "Attribute set updated", body = AdminAttributeSetDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_attribute_set(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateAdminAttributeSetRequestDto>,
) -> Result<Json<AdminAttributeSetDto>, ApiError> {
    let inst = format!("/api/admin/v1/attribute-sets/{id}");
    ensure_can_write_catalog_schema(&auth, &inst, "update_attribute_set")?;
    let input = UpdateAttributeSetInput {
        name: body.name,
        items: body.items.map(|list| {
            list.into_iter()
                .map(|i| AttributeSetItemInput {
                    attribute_id: i.attribute_id,
                    group_name: i.group_name,
                    sort_order: i.sort_order,
                })
                .collect()
        }),
    };
    let updated = update_attribute_set(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_set_id = %id,
        "admin updated attribute set"
    );
    Ok(Json(updated.into()))
}

/// Delete an unused attribute set (`super_admin` / `admin` only).
#[utoipa::path(
    delete,
    path = "/api/admin/v1/attribute-sets/{id}",
    operation_id = "deleteAdminAttributeSet",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Attribute set UUID")),
    responses(
        (status = 204, description = "Attribute set deleted"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Attribute set still assigned to products", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_attribute_set_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/attribute-sets/{id}");
    ensure_can_write_catalog_schema(&auth, &inst, "delete_attribute_set")?;
    delete_attribute_set(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_set_id = %id,
        "admin deleted attribute set"
    );
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Categories (`ltree`) & 301 Redirects
// ============================================================================

#[derive(Debug, Deserialize, IntoParams)]
pub struct CategoryTreeQuery {
    /// Target store UUID.
    pub store_id: Uuid,
    /// Include every branch when choosing a store root. Defaults to the current store subtree.
    pub include_all: Option<bool>,
}

/// Fetch the hierarchical `ltree` category tree for a store.
#[utoipa::path(
    get,
    path = "/api/admin/v1/categories/tree",
    operation_id = "getAdminCategoryTree",
    tag = "admin",
    params(CategoryTreeQuery),
    responses(
        (status = 200, description = "Hierarchical category tree", body = AdminCategoryTreeResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Store not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_category_tree_handler(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    Query(query): Query<CategoryTreeQuery>,
) -> Result<Json<AdminCategoryTreeResponseDto>, ApiError> {
    let tree = if query.include_all.unwrap_or(false) {
        get_full_category_tree(&state.db, query.store_id).await
    } else {
        get_category_tree(&state.db, query.store_id).await
    }
    .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/categories/tree"))?;
    Ok(Json(tree.into()))
}

/// Create a new category under `parent_id` (defaults to store root category).
#[utoipa::path(
    post,
    path = "/api/admin/v1/categories",
    operation_id = "createAdminCategory",
    tag = "admin",
    request_body = CreateAdminCategoryRequestDto,
    responses(
        (status = 201, description = "Category created", body = AdminCategoryDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Sibling slug conflict", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_category(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Json(body): Json<CreateAdminCategoryRequestDto>,
) -> Result<(StatusCode, Json<AdminCategoryDetailDto>), ApiError> {
    let input = CreateCategoryInput {
        store_id: body.store_id,
        parent_id: body.parent_id,
        position: body.position,
        is_active: body.is_active,
        include_in_menu: body.include_in_menu,
        name: body.name,
        slug: body.slug,
        description: body.description,
        meta_title: body.meta_title,
        meta_description: body.meta_description,
    };
    let created = create_category(&state.db, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/categories"))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        category_id = %created.id,
        slug = %created.slug,
        "admin created category"
    );
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Update a category's properties and translation (generates automatic 301s on slug rename).
#[utoipa::path(
    patch,
    path = "/api/admin/v1/categories/{id}",
    operation_id = "updateAdminCategory",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Category UUID")),
    request_body = UpdateAdminCategoryRequestDto,
    responses(
        (status = 200, description = "Category updated", body = AdminCategoryDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Category not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Slug conflict", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_category(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateAdminCategoryRequestDto>,
) -> Result<Json<AdminCategoryDetailDto>, ApiError> {
    let inst = format!("/api/admin/v1/categories/{id}");
    let input = UpdateCategoryInput {
        store_id: body.store_id,
        position: body.position,
        is_active: body.is_active,
        include_in_menu: body.include_in_menu,
        name: body.name,
        slug: body.slug,
        description: if body.clear_description {
            Some(None)
        } else {
            body.description.map(Some)
        },
        meta_title: if body.clear_meta_title {
            Some(None)
        } else {
            body.meta_title.map(Some)
        },
        meta_description: if body.clear_meta_description {
            Some(None)
        } else {
            body.meta_description.map(Some)
        },
    };
    let updated = update_category(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        category_id = %id,
        redirects_generated = updated.redirects_generated,
        "admin updated category"
    );
    Ok(Json(updated.into()))
}

/// Move a category under a new parent/position (acquires `a_lock_tree`, updates descendant `ltree`
/// paths, and generates automatic 301 redirects for the category and all descendants).
#[utoipa::path(
    post,
    path = "/api/admin/v1/categories/{id}/move",
    operation_id = "moveAdminCategory",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Category UUID")),
    request_body = MoveAdminCategoryRequestDto,
    responses(
        (status = 200, description = "Category moved", body = AdminCategoryDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Category not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Cycle detected, root category, or sibling slug conflict", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_move_category(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<MoveAdminCategoryRequestDto>,
) -> Result<Json<AdminCategoryDetailDto>, ApiError> {
    let inst = format!("/api/admin/v1/categories/{id}/move");
    let input = MoveCategoryInput {
        store_id: body.store_id,
        new_parent_id: body.new_parent_id,
        new_position: body.new_position,
    };
    let moved = move_category(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        category_id = %id,
        new_parent_id = %body.new_parent_id,
        new_position = body.new_position,
        redirects_generated = moved.redirects_generated,
        "admin moved category"
    );
    Ok(Json(moved.into()))
}

/// Delete a leaf category (blocked if it has child categories or is a store root).
#[utoipa::path(
    delete,
    path = "/api/admin/v1/categories/{id}",
    operation_id = "deleteAdminCategory",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Category UUID")),
    responses(
        (status = 204, description = "Category deleted"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Category not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Category has children or is store root", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_category_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/categories/{id}");
    delete_category(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        category_id = %id,
        "admin deleted category"
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Assign `stores.root_category_id` (`super_admin` / `admin` only).
#[utoipa::path(
    put,
    path = "/api/admin/v1/stores/{store_id}/root-category",
    operation_id = "setAdminStoreRootCategory",
    tag = "admin",
    params(("store_id" = Uuid, Path, description = "Store UUID")),
    request_body = SetStoreRootCategoryRequestDto,
    responses(
        (status = 204, description = "Store root category updated"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Store or category not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_store_root_category(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(store_id): Path<Uuid>,
    Json(body): Json<SetStoreRootCategoryRequestDto>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/stores/{store_id}/root-category");
    ensure_can_write_catalog_schema(&auth, &inst, "set_store_root_category")?;
    set_store_root_category(&state.db, store_id, body.root_category_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %store_id,
        root_category_id = %body.root_category_id,
        "admin updated store root category"
    );
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Simple Products CRUD, Prices, Promotions & Media (Option A: operator read/write)
// ============================================================================

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListAdminProductsQuery {
    pub q: Option<String>,
    pub status: Option<String>,
    /// Filter by product type (`simple`, `virtual`, `configurable`).
    #[param(value_type = Option<crate::catalog_dto::ProductTypeDto>)]
    pub product_type: Option<String>,
    /// Include attached variants (`parent_id IS NOT NULL`) in results (default `true`).
    pub include_variants: Option<bool>,
    pub category_id: Option<Uuid>,
    /// Stock availability filter (`in`, `low`, `out`).
    pub stock_state: Option<AdminProductStockStateDto>,
    /// Filter products that currently have an active promotion (`true` or `false`).
    pub on_sale: Option<bool>,
    /// Filter products that have at least one completeness issue (`true` or `false`).
    pub needs_completion: Option<bool>,
    /// Named view tab (`all`, `active`, `draft`, `archived`, `needs_completion`).
    pub view: Option<AdminProductViewDto>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AdminProductViewCountsQuery {
    pub q: Option<String>,
    pub status: Option<String>,
    #[param(value_type = Option<crate::catalog_dto::ProductTypeDto>)]
    pub product_type: Option<String>,
    pub include_variants: Option<bool>,
    pub needs_completion: Option<bool>,
    pub category_id: Option<Uuid>,
    pub stock_state: Option<AdminProductStockStateDto>,
    pub on_sale: Option<bool>,
}

/// List products with optional search (`q`), `status`, `category_id`, `stock_state`, `on_sale`,
/// `needs_completion`, and named `view` filters.
#[utoipa::path(
    get,
    path = "/api/admin/v1/products",
    operation_id = "listAdminProducts",
    tag = "admin",
    params(ListAdminProductsQuery),
    responses(
        (status = 200, description = "Paginated products list", body = AdminProductListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_products(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<ListAdminProductsQuery>,
) -> Result<Json<AdminProductListResponseDto>, ApiError> {
    let filter = AdminProductListFilter {
        q: query.q,
        status: query.status,
        product_type: query.product_type,
        include_variants: query.include_variants,
        category_id: query.category_id,
        stock_state: query.stock_state.map(Into::into),
        on_sale: query.on_sale,
        needs_completion: query.needs_completion,
        view: query.view.map(Into::into),
        limit: query.limit.unwrap_or(50),
        offset: query.offset.unwrap_or(0),
    };
    let (items, total) = list_admin_products(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/products"))?;
    Ok(Json(AdminProductListResponseDto {
        items: items.into_iter().map(Into::into).collect(),
        total,
    }))
}

/// Return per-view product counts (`all`, `active`, `draft`, `archived`, `needs_completion`)
/// matching the shared completeness and filter CTE.
#[utoipa::path(
    get,
    path = "/api/admin/v1/products/view-counts",
    operation_id = "getAdminProductViewCounts",
    tag = "admin",
    params(AdminProductViewCountsQuery),
    responses(
        (status = 200, description = "Per-view product counts", body = AdminProductViewCountsDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_product_view_counts(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<AdminProductViewCountsQuery>,
) -> Result<Json<AdminProductViewCountsDto>, ApiError> {
    let filter = AdminProductListFilter {
        q: query.q,
        status: query.status,
        product_type: query.product_type,
        include_variants: query.include_variants,
        needs_completion: query.needs_completion,
        category_id: query.category_id,
        stock_state: query.stock_state.map(Into::into),
        on_sale: query.on_sale,
        ..AdminProductListFilter::default()
    };
    let counts = count_admin_product_views(&state.db, &filter)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/products/view-counts"))?;
    Ok(Json(counts.into()))
}

/// Fetch full Admin product detail (attributes, translations, categories, stock, prices,
/// promotions, live Omnibus 30-day reference, and media).
#[derive(Serialize, utoipa::ToSchema)]
pub struct WithdrawalExclusionReasonDto {
    /// Paragraph of Code de la consommation article L221-28.
    article_paragraph: u8,
    /// French text persisted as the reason and shown on the storefront.
    label: &'static str,
}

#[utoipa::path(
    get,
    path = "/api/admin/v1/products/withdrawal-exclusion-reasons",
    operation_id = "listAdminWithdrawalExclusionReasons",
    tag = "admin",
    responses(
        (status = 200, description = "Grounds applicable to the catalog's product-wide exclusion", body = [WithdrawalExclusionReasonDto]),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_withdrawal_exclusion_reasons(
    _auth: AuthenticatedAdmin,
) -> Json<Vec<WithdrawalExclusionReasonDto>> {
    // Grounds dependent on a later customer action (e.g. unsealing hygiene goods) cannot
    // be represented by the unconditional exclusion flag recorded at purchase.
    Json([
        (2, "Bien dont le prix dépend de fluctuations du marché financier hors du contrôle du vendeur pendant le délai de rétractation"),
        (3, "Bien réalisé sur mesure ou nettement personnalisé"),
        (4, "Bien rapidement périssable"),
        (7, "Boisson alcoolisée livrée après plus de trente jours, dont la valeur dépend de fluctuations du marché hors du contrôle du vendeur"),
        (10, "Journal, périodique ou magazine vendu hors abonnement"),
    ].into_iter().map(|(article_paragraph, label)| WithdrawalExclusionReasonDto { article_paragraph, label }).collect())
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AdminProductStoreQuery {
    /// Scope public prices, Omnibus and unit pricing to this store.
    store_id: Option<Uuid>,
}

#[utoipa::path(
    get,
    path = "/api/admin/v1/products/{id}",
    operation_id = "getAdminProduct",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID"), AdminProductStoreQuery),
    responses(
        (status = 200, description = "Full product detail", body = AdminProductDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_product(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminQuery(query): AdminQuery<AdminProductStoreQuery>,
) -> Result<Json<AdminProductDetailDto>, ApiError> {
    let detail = get_admin_product_for_store(&state.db, id, query.store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(format!("/api/admin/v1/products/{id}")))?;
    Ok(Json(detail.into()))
}

/// Create a new simple product.
#[utoipa::path(
    post,
    path = "/api/admin/v1/products",
    operation_id = "createAdminProduct",
    tag = "admin",
    request_body = CreateAdminProductRequestDto,
    responses(
        (status = 201, description = "Product created", body = AdminProductDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "SKU or slug already exists", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_product(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Json(body): Json<CreateAdminProductRequestDto>,
) -> Result<(StatusCode, Json<AdminProductDetailDto>), ApiError> {
    let unit_quantity = match body
        .unit_quantity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_decimal_field(raw, "unit_quantity")?),
        None => None,
    };

    let default_manage_stock = body.product_type.as_deref().map(str::trim) != Some("virtual");
    let inventory = match body.inventory {
        Some(inv) => Some(ProductInventoryInput {
            quantity: parse_decimal_field(&inv.quantity, "inventory.quantity")?,
            manage_stock: inv.manage_stock.unwrap_or(default_manage_stock),
            allow_backorder: inv.allow_backorder,
            low_stock_threshold: match inv
                .low_stock_threshold
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => Some(parse_decimal_field(raw, "inventory.low_stock_threshold")?),
                None => None,
            },
        }),
        None => None,
    };

    let initial_price = match body.initial_price {
        Some(pr) => Some(convert_price_request(pr)?),
        None => None,
    };

    let input = CreateAdminProductInput {
        sku: body.sku,
        product_type: body.product_type,
        attribute_set_id: body.attribute_set_id,
        tax_class_id: body.tax_class_id,
        status: body.status,
        visibility: body.visibility,
        weight_grams: body.weight_grams,
        unit_measure: body.unit_measure,
        unit_quantity,
        rapidly_perishable: body.rapidly_perishable,
        is_withdrawal_excluded: body.is_withdrawal_excluded,
        withdrawal_exclusion_reason: body.withdrawal_exclusion_reason,
        gpsr_manufacturer: body.gpsr_manufacturer,
        gpsr_eu_responsible: body.gpsr_eu_responsible,
        gpsr_safety_warnings_i18n: body.gpsr_safety_warnings_i18n,
        attributes: body.attributes,
        channels: body
            .channels
            .into_iter()
            .map(|c| ProductChannelInput {
                channel_id: c.channel_id,
                is_enabled: c.is_enabled,
            })
            .collect(),
        translations: body
            .translations
            .into_iter()
            .map(|t| ProductTranslationInput {
                store_id: t.store_id,
                name: t.name,
                slug: t.slug,
                short_description: t.short_description,
                description: t.description,
                meta_title: t.meta_title,
                meta_description: t.meta_description,
                attributes_i18n: t.attributes_i18n,
            })
            .collect(),
        category_ids: body.category_ids,
        inventory,
        initial_price,
    };

    let created = create_admin_product(&state.db, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/admin/v1/products"))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %created.id,
        sku = %created.sku,
        status = %created.status,
        "admin created product"
    );
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Partially update an existing product (dirty-only patch; generates 301 redirect on slug rename).
#[utoipa::path(
    patch,
    path = "/api/admin/v1/products/{id}",
    operation_id = "updateAdminProduct",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID")),
    request_body = UpdateAdminProductRequestDto,
    responses(
        (status = 200, description = "Product updated", body = AdminProductDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Slug conflict", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_product(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    AdminJson(body): AdminJson<UpdateAdminProductRequestDto>,
) -> Result<Json<AdminProductDetailDto>, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}");

    let mut changed_fields: Vec<&'static str> = Vec::new();
    if body.sku.is_some() {
        changed_fields.push("sku");
    }
    if body.attribute_set_id.is_some() {
        changed_fields.push("attribute_set_id");
    }
    if body.tax_class_id.is_some() {
        changed_fields.push("tax_class_id");
    }
    if body.status.is_some() {
        changed_fields.push("status");
    }
    if body.visibility.is_some() {
        changed_fields.push("visibility");
    }
    if body.weight_grams.is_some() || body.clear_weight_grams {
        changed_fields.push("weight_grams");
    }
    if body.unit_measure.is_some() || body.unit_quantity.is_some() || body.clear_unit_pricing {
        changed_fields.push("unit_pricing");
    }
    if body.rapidly_perishable.is_some() {
        changed_fields.push("rapidly_perishable");
    }
    if body.is_withdrawal_excluded.is_some()
        || body.withdrawal_exclusion_reason.is_some()
        || body.clear_withdrawal_exclusion_reason
    {
        changed_fields.push("withdrawal_exclusion");
    }
    if body.gpsr_manufacturer.is_some()
        || body.clear_gpsr_manufacturer
        || body.gpsr_eu_responsible.is_some()
        || body.clear_gpsr_eu_responsible
        || body.gpsr_safety_warnings_i18n.is_some()
        || body.clear_gpsr_safety_warnings_i18n
    {
        changed_fields.push("gpsr");
    }
    if body.attributes.is_some() {
        changed_fields.push("attributes");
    }
    if body.channels.is_some() {
        changed_fields.push("channels");
    }
    if body.translations.is_some() {
        changed_fields.push("translations");
    }
    if body.category_ids.is_some() {
        changed_fields.push("category_ids");
    }
    if body.inventory.is_some() {
        changed_fields.push("inventory");
    }

    let unit_measure = if body.clear_unit_pricing {
        Some(None)
    } else {
        body.unit_measure.map(Some)
    };
    let unit_quantity = if body.clear_unit_pricing {
        Some(None)
    } else {
        match body.unit_quantity {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    Some(None)
                } else {
                    Some(Some(parse_decimal_field(trimmed, "unit_quantity")?))
                }
            }
            None => None,
        }
    };

    let inventory = match body.inventory {
        Some(inv) => Some(ProductInventoryInput {
            quantity: parse_decimal_field(&inv.quantity, "inventory.quantity")?,
            manage_stock: inv.manage_stock.unwrap_or(true),
            allow_backorder: inv.allow_backorder,
            low_stock_threshold: match inv
                .low_stock_threshold
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => Some(parse_decimal_field(raw, "inventory.low_stock_threshold")?),
                None => None,
            },
        }),
        None => None,
    };

    let input = UpdateAdminProductInput {
        sku: body.sku,
        attribute_set_id: body.attribute_set_id,
        tax_class_id: body.tax_class_id,
        status: body.status,
        visibility: body.visibility,
        weight_grams: if body.clear_weight_grams {
            Some(None)
        } else {
            body.weight_grams.map(Some)
        },
        unit_measure,
        unit_quantity,
        rapidly_perishable: body.rapidly_perishable,
        is_withdrawal_excluded: body.is_withdrawal_excluded,
        withdrawal_exclusion_reason: if body.clear_withdrawal_exclusion_reason {
            Some(None)
        } else {
            body.withdrawal_exclusion_reason.map(Some)
        },
        gpsr_manufacturer: if body.clear_gpsr_manufacturer {
            Some(None)
        } else {
            body.gpsr_manufacturer.map(Some)
        },
        gpsr_eu_responsible: if body.clear_gpsr_eu_responsible {
            Some(None)
        } else {
            body.gpsr_eu_responsible.map(Some)
        },
        gpsr_safety_warnings_i18n: if body.clear_gpsr_safety_warnings_i18n {
            Some(None)
        } else {
            body.gpsr_safety_warnings_i18n.map(Some)
        },
        attributes: body.attributes,
        channels: body.channels.map(|list| {
            list.into_iter()
                .map(|c| ProductChannelInput {
                    channel_id: c.channel_id,
                    is_enabled: c.is_enabled,
                })
                .collect()
        }),
        translations: body.translations.map(|list| {
            list.into_iter()
                .map(|t| ProductTranslationInput {
                    store_id: t.store_id,
                    name: t.name,
                    slug: t.slug,
                    short_description: t.short_description,
                    description: t.description,
                    meta_title: t.meta_title,
                    meta_description: t.meta_description,
                    attributes_i18n: t.attributes_i18n,
                })
                .collect()
        }),
        category_ids: body.category_ids,
        inventory,
    };

    let updated = update_admin_product(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        fields = ?changed_fields,
        "admin updated product"
    );
    Ok(Json(updated.into()))
}

/// Soft-archive a product (`status = 'archived'`), preserving accounting/price history.
#[utoipa::path(
    post,
    path = "/api/admin/v1/products/{id}/archive",
    operation_id = "archiveAdminProduct",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID")),
    responses(
        (status = 200, description = "Product archived", body = AdminProductDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_archive_product(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
) -> Result<Json<AdminProductDetailDto>, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/archive");
    let archived = archive_admin_product(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        "admin archived product"
    );
    Ok(Json(archived.into()))
}

/// Physically delete a never-activated `draft` product (freeing its SKU); blocked for active/sold products.
#[utoipa::path(
    delete,
    path = "/api/admin/v1/products/{id}",
    operation_id = "deleteAdminDraftProduct",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID")),
    responses(
        (status = 204, description = "Draft product deleted and SKU freed"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Product is active, archived, or has orders/price history", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_product(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}");
    let storage = state.registry.media_storage();
    delete_draft_product(&state.db, storage.as_deref(), id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        "admin deleted draft product"
    );
    Ok(StatusCode::NO_CONTENT)
}

fn convert_price_request(
    body: CreateAdminProductPriceRequestDto,
) -> Result<CreateProductPriceInput, ApiError> {
    let min_qty = parse_decimal_field(&body.min_qty, "min_qty")?;
    let price = parse_decimal_field(&body.price, "price")?;
    let valid_from = match body
        .valid_from
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => parse_rfc3339_field(raw, "valid_from")?,
        None => OffsetDateTime::now_utc(),
    };
    let valid_to = match body
        .valid_to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_rfc3339_field(raw, "valid_to")?),
        None => None,
    };
    Ok(CreateProductPriceInput {
        channel_id: body.channel_id,
        customer_group_id: body.customer_group_id,
        min_qty,
        currency_code: body.currency_code,
        tax_included: body.tax_included,
        price,
        valid_from,
        valid_to,
        close_overlapping_open: body.close_overlapping_open,
    })
}

/// Add a base/tier price to a product (`product_prices`; open `NULL` upper bound, `'infinity'` rejected).
#[utoipa::path(
    post,
    path = "/api/admin/v1/products/{id}/prices",
    operation_id = "createAdminProductPrice",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID")),
    request_body = CreateAdminProductPriceRequestDto,
    responses(
        (status = 201, description = "Product price created", body = AdminProductPriceDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Overlapping validity period", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_product_price(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<CreateAdminProductPriceRequestDto>,
) -> Result<(StatusCode, Json<AdminProductPriceDto>), ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/prices");
    let input = convert_price_request(body).map_err(|e| e.with_instance(&inst))?;
    let created = create_product_price(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        price_id = %created.id,
        "admin added product price"
    );
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Delete a base price row.
#[utoipa::path(
    delete,
    path = "/api/admin/v1/products/{id}/prices/{price_id}",
    operation_id = "deleteAdminProductPrice",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Product UUID"),
        ("price_id" = Uuid, Path, description = "Price UUID"),
    ),
    responses(
        (status = 204, description = "Price deleted (not started yet or draft product) or ended now (currently in effect)"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Price not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Past price period kept as Omnibus evidence (`price_period_locked`)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_product_price_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path((id, price_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/prices/{price_id}");
    delete_product_price(&state.db, id, price_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        price_id = %price_id,
        "admin deleted product price"
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Add a dated promotion (`product_promotions` with PostgreSQL 18 `WITHOUT OVERLAPS`).
#[utoipa::path(
    post,
    path = "/api/admin/v1/products/{id}/promotions",
    operation_id = "createAdminProductPromotion",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID")),
    request_body = CreateAdminProductPromotionRequestDto,
    responses(
        (status = 201, description = "Promotion created", body = AdminProductPromotionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Overlapping promotion period", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_product_promotion(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<CreateAdminProductPromotionRequestDto>,
) -> Result<(StatusCode, Json<AdminProductPromotionDto>), ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/promotions");
    let promotional_price = parse_decimal_field(&body.promotional_price, "promotional_price")
        .map_err(|e| e.with_instance(&inst))?;
    let valid_from = match body
        .valid_from
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => parse_rfc3339_field(raw, "valid_from").map_err(|e| e.with_instance(&inst))?,
        None => OffsetDateTime::now_utc(),
    };
    let valid_to = match body
        .valid_to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            Some(parse_rfc3339_field(raw, "valid_to").map_err(|e| e.with_instance(&inst))?)
        }
        None => None,
    };

    let input = CreateProductPromotionInput {
        channel_id: body.channel_id,
        customer_group_id: body.customer_group_id,
        currency_code: body.currency_code,
        tax_included: body.tax_included,
        promotional_price,
        valid_from,
        valid_to,
    };
    let created = create_product_promotion(&state.db, id, &input)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        promotion_id = %created.id,
        "admin added product promotion"
    );
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Delete a dated promotion row.
#[utoipa::path(
    delete,
    path = "/api/admin/v1/products/{id}/promotions/{promotion_id}",
    operation_id = "deleteAdminProductPromotion",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Product UUID"),
        ("promotion_id" = Uuid, Path, description = "Promotion UUID"),
    ),
    responses(
        (status = 204, description = "Promotion deleted (not started yet or draft product) or ended now (currently in effect)"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Promotion not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Past promotion period kept as Omnibus evidence (`promotion_period_locked`)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_product_promotion_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path((id, promotion_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/promotions/{promotion_id}");
    delete_product_promotion(&state.db, id, promotion_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        promotion_id = %promotion_id,
        "admin deleted product promotion"
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Configured media storage, or `503`.
pub(crate) fn media_storage(
    state: &AppState,
    inst: &str,
) -> Result<std::sync::Arc<dyn gelyan_ext::MediaStorage>, ApiError> {
    state.registry.media_storage().ok_or_else(|| {
        ApiError::from(GelyanError::ServiceUnavailable {
            message: "no MediaStorage backend is configured".to_owned(),
        })
        .with_instance(inst)
    })
}

/// Read the `file` field of an image upload, within [`MAX_MEDIA_UPLOAD_BYTES`].
pub(crate) async fn read_image_upload(
    mut multipart: Multipart,
    inst: &str,
) -> Result<Vec<u8>, ApiError> {
    let read_error = |err: axum::extract::multipart::MultipartError| {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
            return media_too_large_err(inst);
        }
        ApiError::from(GelyanError::Validation {
            code: "invalid_multipart".to_owned(),
            message: format!("failed to read multipart upload: {err}"),
            fields: BTreeMap::new(),
        })
        .with_instance(inst)
    };
    while let Some(field) = multipart.next_field().await.map_err(read_error)? {
        if field.name() != Some("file") {
            continue;
        }
        let bytes = field.bytes().await.map_err(read_error)?;
        if bytes.len() > MAX_MEDIA_UPLOAD_BYTES {
            return Err(media_too_large_err(inst));
        }
        return Ok(bytes.to_vec());
    }
    Err(ApiError::from(GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: "multipart upload must include a 'file' field".to_owned(),
        fields: BTreeMap::from([(
            "file".to_owned(),
            vec!["missing multipart 'file' field".to_owned()],
        )]),
    })
    .with_instance(inst))
}

/// Upload an image for a product (`multipart/form-data`: `file`, optional `role`, optional `alt_i18n` JSON).
/// Automatically resizes and encodes to **lossy WebP** via [`gelyan_ext::MediaStorage`].
#[utoipa::path(
    post,
    path = "/api/admin/v1/products/{id}/media",
    operation_id = "uploadAdminProductMedia",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID")),
    request_body(content = UploadAdminProductMediaFormDto, content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "Media processed to lossy WebP and stored", body = ProductMediaDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid image or metadata", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_product_media(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<ProductMediaDto>), ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/media");
    let storage = state.registry.media_storage().ok_or_else(|| {
        ApiError::from(GelyanError::ServiceUnavailable {
            message: "no MediaStorage backend is configured".to_owned(),
        })
        .with_instance(&inst)
    })?;

    let mut file_bytes: Option<Vec<u8>> = None;
    let mut role = "gallery".to_owned();
    let mut alt_i18n = serde_json::Value::Object(serde_json::Map::new());

    while let Some(field) = multipart.next_field().await.map_err(|err| {
        if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
            return media_too_large_err(&inst);
        }
        ApiError::from(GelyanError::Validation {
            code: "invalid_multipart".to_owned(),
            message: format!("failed to read multipart upload: {err}"),
            fields: BTreeMap::new(),
        })
        .with_instance(&inst)
    })? {
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "file" => {
                let bytes = field.bytes().await.map_err(|err| {
                    if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
                        return media_too_large_err(&inst);
                    }
                    ApiError::from(GelyanError::Validation {
                        code: "invalid_multipart".to_owned(),
                        message: format!("failed to read file bytes: {err}"),
                        fields: BTreeMap::new(),
                    })
                    .with_instance(&inst)
                })?;
                if bytes.len() > MAX_MEDIA_UPLOAD_BYTES {
                    return Err(media_too_large_err(&inst));
                }
                file_bytes = Some(bytes.to_vec());
            }
            "role" => {
                if let Ok(txt) = field.text().await
                    && !txt.trim().is_empty()
                {
                    role = txt.trim().to_owned();
                }
            }
            "alt_i18n" => {
                if let Ok(txt) = field.text().await
                    && !txt.trim().is_empty()
                {
                    alt_i18n = serde_json::from_str(&txt).map_err(|_| {
                        let mut f = BTreeMap::new();
                        f.insert(
                            "alt_i18n".to_owned(),
                            vec!["must be valid JSON object".to_owned()],
                        );
                        ApiError::from(GelyanError::Validation {
                            code: "validation_failed".to_owned(),
                            message: "invalid alt_i18n JSON".to_owned(),
                            fields: f,
                        })
                        .with_instance(&inst)
                    })?;
                }
            }
            "alt_fr" => {
                if let Ok(txt) = field.text().await
                    && !txt.trim().is_empty()
                    && let Some(map) = alt_i18n.as_object_mut()
                {
                    map.insert(
                        "fr".to_owned(),
                        serde_json::Value::String(txt.trim().to_owned()),
                    );
                }
            }
            _ => {}
        }
    }

    let raw = file_bytes.ok_or_else(|| {
        let mut f = BTreeMap::new();
        f.insert(
            "file".to_owned(),
            vec!["missing multipart 'file' field".to_owned()],
        );
        ApiError::from(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "multipart upload must include a 'file' field".to_owned(),
            fields: f,
        })
        .with_instance(&inst)
    })?;

    let created = upload_product_media(&state.db, storage.as_ref(), id, raw, &role, alt_i18n)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        media_id = %created.id,
        role = %created.role,
        "admin uploaded product media"
    );
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Update role and/or localized alt text on an existing product media item.
#[utoipa::path(
    patch,
    path = "/api/admin/v1/products/{id}/media/{media_id}",
    operation_id = "updateAdminProductMedia",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Product UUID"),
        ("media_id" = Uuid, Path, description = "Media UUID"),
    ),
    request_body = UpdateAdminProductMediaRequestDto,
    responses(
        (status = 200, description = "Media updated", body = ProductMediaDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Media not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_product_media(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path((id, media_id)): Path<(Uuid, Uuid)>,
    Json(body): Json<UpdateAdminProductMediaRequestDto>,
) -> Result<Json<ProductMediaDto>, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/media/{media_id}");
    let updated =
        update_product_media(&state.db, id, media_id, body.role.as_deref(), body.alt_i18n)
            .await
            .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        media_id = %media_id,
        "admin updated product media"
    );
    Ok(Json(updated.into()))
}

/// Reorder a product's media items atomically (drag-and-drop gallery ordering).
#[utoipa::path(
    put,
    path = "/api/admin/v1/products/{id}/media/reorder",
    operation_id = "reorderAdminProductMedia",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID")),
    request_body = ReorderAdminProductMediaRequestDto,
    responses(
        (status = 200, description = "Reordered media list", body = AdminProductMediaListResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid media IDs list", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_reorder_product_media(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path(id): Path<Uuid>,
    Json(body): Json<ReorderAdminProductMediaRequestDto>,
) -> Result<Json<AdminProductMediaListResponseDto>, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/media/reorder");
    let items = reorder_product_media(&state.db, id, &body.media_ids)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        count = items.len(),
        "admin reordered product media"
    );
    Ok(Json(AdminProductMediaListResponseDto {
        items: items.into_iter().map(Into::into).collect(),
    }))
}

/// Delete a product media record and remove its binary from [`gelyan_ext::MediaStorage`].
#[utoipa::path(
    delete,
    path = "/api/admin/v1/products/{id}/media/{media_id}",
    operation_id = "deleteAdminProductMedia",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Product UUID"),
        ("media_id" = Uuid, Path, description = "Media UUID"),
    ),
    responses(
        (status = 204, description = "Media deleted"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Media not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_product_media_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    Path((id, media_id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/media/{media_id}");
    let storage = state.registry.media_storage().ok_or_else(|| {
        ApiError::from(GelyanError::ServiceUnavailable {
            message: "no MediaStorage backend is configured".to_owned(),
        })
        .with_instance(&inst)
    })?;
    delete_product_media(&state.db, storage.as_ref(), id, media_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        media_id = %media_id,
        "admin deleted product media"
    );
    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// Attribute Option Swatch Images (Spec §5.1)
// ============================================================================

/// Upload a visual swatch image for an attribute option (`super_admin` / `admin` only).
#[utoipa::path(
    post,
    path = "/api/admin/v1/attributes/{attribute_id}/options/{option_id}/swatch-image",
    operation_id = "uploadAdminAttributeOptionSwatchImage",
    tag = "admin",
    params(
        ("attribute_id" = Uuid, Path, description = "Attribute definition UUID"),
        ("option_id" = Uuid, Path, description = "Attribute option UUID"),
    ),
    request_body(content = UploadSwatchImageFormDto, content_type = "multipart/form-data"),
    responses(
        (status = 200, description = "Swatch image uploaded and resized to 64w & 128w WebP/AVIF", body = AdminAttributeOptionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Attribute option not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid image payload", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_attribute_option_swatch_image(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((attribute_id, option_id)): AdminPath<(Uuid, Uuid)>,
    AdminMultipart(mut multipart): AdminMultipart,
) -> Result<Json<AdminAttributeOptionDto>, ApiError> {
    let inst = format!("/api/admin/v1/attributes/{attribute_id}/options/{option_id}/swatch-image");
    ensure_can_write_catalog_schema(&auth, &inst, "upload_swatch_image")?;
    let storage = state.registry.media_storage().ok_or_else(|| {
        ApiError::from(GelyanError::ServiceUnavailable {
            message: "no MediaStorage backend is configured".to_owned(),
        })
        .with_instance(&inst)
    })?;

    let mut file_bytes: Option<Vec<u8>> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| admin_multipart_error(error, &inst))?
    {
        if field.name() == Some("file") {
            if file_bytes.is_some() {
                return Err(ApiError::from(GelyanError::Validation {
                    code: "invalid_multipart".to_owned(),
                    message: "expected exactly one file field".to_owned(),
                    fields: BTreeMap::new(),
                })
                .with_instance(&inst));
            }
            let bytes = field
                .bytes()
                .await
                .map_err(|error| admin_multipart_error(error, &inst))?;
            if bytes.len() > MAX_MEDIA_UPLOAD_BYTES {
                return Err(ApiError::from(GelyanError::Validation {
                    code: "media_too_large".to_owned(),
                    message: format!(
                        "uploaded image exceeds maximum size of {MAX_MEDIA_UPLOAD_BYTES} bytes"
                    ),
                    fields: BTreeMap::new(),
                })
                .with_instance(&inst));
            }
            file_bytes = Some(bytes.to_vec());
        }
    }

    let raw_bytes = file_bytes.ok_or_else(|| {
        let mut f = BTreeMap::new();
        f.insert("file".to_owned(), vec!["file field is required".to_owned()]);
        ApiError::from(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "missing swatch image file".to_owned(),
            fields: f,
        })
        .with_instance(&inst)
    })?;

    let updated = upload_attribute_option_swatch_image(
        &state.db,
        storage.as_ref(),
        attribute_id,
        option_id,
        raw_bytes,
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&inst))?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_id = %attribute_id,
        option_id = %option_id,
        "admin uploaded attribute option swatch image"
    );
    Ok(Json(updated.into()))
}

/// Remove the uploaded visual swatch image from an attribute option (`super_admin` / `admin` only).
#[utoipa::path(
    delete,
    path = "/api/admin/v1/attributes/{attribute_id}/options/{option_id}/swatch-image",
    operation_id = "deleteAdminAttributeOptionSwatchImage",
    tag = "admin",
    params(
        ("attribute_id" = Uuid, Path, description = "Attribute definition UUID"),
        ("option_id" = Uuid, Path, description = "Attribute option UUID"),
    ),
    responses(
        (status = 200, description = "Swatch image removed", body = AdminAttributeOptionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Attribute option not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_attribute_option_swatch_image_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((attribute_id, option_id)): AdminPath<(Uuid, Uuid)>,
) -> Result<Json<AdminAttributeOptionDto>, ApiError> {
    let inst = format!("/api/admin/v1/attributes/{attribute_id}/options/{option_id}/swatch-image");
    ensure_can_write_catalog_schema(&auth, &inst, "delete_swatch_image")?;
    let storage = state.registry.media_storage().ok_or_else(|| {
        ApiError::from(GelyanError::ServiceUnavailable {
            message: "no MediaStorage backend is configured".to_owned(),
        })
        .with_instance(&inst)
    })?;

    let updated =
        delete_attribute_option_swatch_image(&state.db, storage.as_ref(), attribute_id, option_id)
            .await
            .map_err(|err| ApiError::from(err).with_instance(&inst))?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        attribute_id = %attribute_id,
        option_id = %option_id,
        "admin deleted attribute option swatch image"
    );
    Ok(Json(updated.into()))
}

// ============================================================================
// Configurable Products Axes & Variants Management (Spec §5.3)
// ============================================================================

/// List all concrete variants attached to a configurable product.
#[utoipa::path(
    get,
    path = "/api/admin/v1/products/{id}/variants",
    operation_id = "listAdminProductVariants",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Configurable product UUID")),
    responses(
        (status = 200, description = "Attached variants", body = AdminProductVariantsResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Product is not configurable", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_product_variants(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<AdminProductVariantsResponseDto>, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/variants");
    let items = list_product_variants(&state.db, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    Ok(Json(AdminProductVariantsResponseDto {
        items: items.into_iter().map(Into::into).collect(),
    }))
}

/// Set or reorder the variant axes (1..=4) of a configurable product.
#[utoipa::path(
    put,
    path = "/api/admin/v1/products/{id}/variant-axes",
    operation_id = "setAdminProductVariantAxes",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Configurable product UUID")),
    request_body = SetProductVariantAxesRequestDto,
    responses(
        (status = 200, description = "Updated variant axes", body = AdminVariantAxesResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Axis update causes duplicate variant combinations", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid axes or missing axis value on existing child", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_product_variant_axes(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<SetProductVariantAxesRequestDto>,
) -> Result<Json<AdminVariantAxesResponseDto>, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/variant-axes");
    let axes: Vec<VariantAxisInput> = body
        .axes
        .into_iter()
        .map(|a| VariantAxisInput {
            attribute_id: a.attribute_id,
            position: a.position,
        })
        .collect();
    let updated = set_product_variant_axes(&state.db, id, &axes)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        axes_count = updated.len(),
        "admin updated product variant axes"
    );
    Ok(Json(AdminVariantAxesResponseDto {
        items: updated.into_iter().map(Into::into).collect(),
    }))
}

/// Atomically generate cartesian-product variants for a configurable product (cap 200/request).
#[utoipa::path(
    post,
    path = "/api/admin/v1/products/{id}/variants/generate",
    operation_id = "generateAdminProductVariants",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Configurable product UUID")),
    request_body = GenerateVariantsRequestDto,
    responses(
        (status = 201, description = "Variants generated", body = GenerateVariantsResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Combination or SKU conflict", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error or limit exceeded (>200)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_generate_product_variants(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<GenerateVariantsRequestDto>,
) -> Result<(StatusCode, Json<GenerateVariantsResponseDto>), ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/variants/generate");

    let price_rule = match body.price_rule {
        VariantPriceRuleDto::None => VariantPriceRule::None,
        VariantPriceRuleDto::Single {
            price,
            tax_included,
            currency_code,
        } => VariantPriceRule::Single {
            price: parse_decimal_field(&price, "price_rule.price")
                .map_err(|e| e.with_instance(&inst))?,
            tax_included,
            currency_code,
        },
        VariantPriceRuleDto::ByAttribute {
            attribute_id,
            values,
            tax_included,
            currency_code,
        } => {
            let mut parsed = BTreeMap::new();
            for (k, v) in values {
                parsed.insert(
                    k.clone(),
                    parse_decimal_field(&v, &format!("price_rule.values.{k}"))
                        .map_err(|e| e.with_instance(&inst))?,
                );
            }
            VariantPriceRule::ByAttribute {
                attribute_id,
                values: parsed,
                tax_included,
                currency_code,
            }
        }
    };

    let default_manage_stock = body.variant_product_type.trim() != "virtual";
    let stock_rule = match body.stock_rule {
        VariantStockRuleDto::None => VariantStockRule::None,
        VariantStockRuleDto::Single {
            quantity,
            manage_stock,
            allow_backorder,
            low_stock_threshold,
        } => VariantStockRule::Single {
            quantity: parse_decimal_field(&quantity, "stock_rule.quantity")
                .map_err(|e| e.with_instance(&inst))?,
            manage_stock: manage_stock.unwrap_or(default_manage_stock),
            allow_backorder,
            low_stock_threshold: match low_stock_threshold
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => Some(
                    parse_decimal_field(raw, "stock_rule.low_stock_threshold")
                        .map_err(|e| e.with_instance(&inst))?,
                ),
                None => None,
            },
        },
        VariantStockRuleDto::ByAttribute {
            attribute_id,
            values,
            manage_stock,
            allow_backorder,
            low_stock_threshold,
        } => {
            let mut parsed = BTreeMap::new();
            for (k, v) in values {
                parsed.insert(
                    k.clone(),
                    parse_decimal_field(&v, &format!("stock_rule.values.{k}"))
                        .map_err(|e| e.with_instance(&inst))?,
                );
            }
            VariantStockRule::ByAttribute {
                attribute_id,
                values: parsed,
                manage_stock: manage_stock.unwrap_or(default_manage_stock),
                allow_backorder,
                low_stock_threshold: match low_stock_threshold
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(raw) => Some(
                        parse_decimal_field(raw, "stock_rule.low_stock_threshold")
                            .map_err(|e| e.with_instance(&inst))?,
                    ),
                    None => None,
                },
            }
        }
    };

    let weight_rule = match body.weight_rule {
        VariantWeightRuleDto::None => VariantWeightRule::None,
        VariantWeightRuleDto::Single { weight_grams } => VariantWeightRule::Single { weight_grams },
        VariantWeightRuleDto::ByAttribute {
            attribute_id,
            values,
        } => VariantWeightRule::ByAttribute {
            attribute_id,
            values,
        },
    };

    let image_rule = match body.image_rule {
        VariantImageRuleDto::None => VariantImageRule::None,
        VariantImageRuleDto::Single { source_media_id } => {
            VariantImageRule::Single { source_media_id }
        }
        VariantImageRuleDto::ByAttribute {
            attribute_id,
            values,
        } => VariantImageRule::ByAttribute {
            attribute_id,
            values,
        },
    };

    let mut overrides = Vec::with_capacity(body.overrides.len());
    for (idx, ov) in body.overrides.into_iter().enumerate() {
        overrides.push(VariantGenerationOverride {
            combination: ov.combination,
            sku: ov.sku,
            name: ov.name,
            price: match ov.price.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => Some(
                    parse_decimal_field(raw, &format!("overrides[{idx}].price"))
                        .map_err(|e| e.with_instance(&inst))?,
                ),
                None => None,
            },
            quantity: match ov
                .quantity
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => Some(
                    parse_decimal_field(raw, &format!("overrides[{idx}].quantity"))
                        .map_err(|e| e.with_instance(&inst))?,
                ),
                None => None,
            },
            weight_grams: ov.weight_grams,
            skip: ov.skip,
        });
    }

    let input = GenerateVariantsInput {
        axes: body
            .axes
            .into_iter()
            .map(|a| GenerateVariantAxisInput {
                attribute_id: a.attribute_id,
                position: a.position,
                option_codes: a.option_codes,
            })
            .collect(),
        variant_product_type: body.variant_product_type,
        default_status: body.default_status,
        default_visibility: body.default_visibility,
        price_rule,
        stock_rule,
        weight_rule,
        image_rule,
        overrides,
    };

    let output = generate_product_variants(
        &state.db,
        state.registry.media_storage().as_deref(),
        id,
        &input,
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&inst))?;

    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        created = output.created_variants.len(),
        skipped = output.skipped_existing_count,
        "admin generated product variants"
    );
    Ok((StatusCode::CREATED, Json(output.into())))
}

/// Attach existing standalone `simple` or `virtual` products as variants of a configurable parent.
#[utoipa::path(
    post,
    path = "/api/admin/v1/products/{id}/variants/attach",
    operation_id = "attachAdminProductVariants",
    tag = "admin",
    params(("id" = Uuid, Path, description = "Configurable product UUID")),
    request_body = AttachProductVariantsRequestDto,
    responses(
        (status = 200, description = "Updated list of attached variants", body = AdminProductVariantsResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Variant already attached, attribute set mismatch, or combination conflict", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Validation error or missing axis value", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_attach_product_variants(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<AttachProductVariantsRequestDto>,
) -> Result<Json<AdminProductVariantsResponseDto>, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/variants/attach");
    let variants = attach_product_variants(&state.db, id, &body.product_ids)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        attached = body.product_ids.len(),
        "admin attached existing products as variants"
    );
    Ok(Json(AdminProductVariantsResponseDto {
        items: variants.into_iter().map(Into::into).collect(),
    }))
}

/// Dissociate a variant from its configurable parent (preserving SKU, stock, prices, and order history).
#[utoipa::path(
    delete,
    path = "/api/admin/v1/products/{id}/variants/{variant_id}",
    operation_id = "detachAdminProductVariant",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Configurable product UUID"),
        ("variant_id" = Uuid, Path, description = "Variant product UUID"),
    ),
    responses(
        (status = 204, description = "Variant dissociated"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Variant not found on parent", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_product_variant_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((id, variant_id)): AdminPath<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/variants/{variant_id}");
    detach_product_variant(&state.db, id, variant_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        variant_id = %variant_id,
        "admin dissociated variant from configurable product"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AttachableCandidatesQuery {
    pub q: Option<String>,
    pub limit: Option<i64>,
}

/// Search standalone `simple` / `virtual` products eligible to be attached as variants of a configurable parent.
#[utoipa::path(
    get,
    path = "/api/admin/v1/products/{id}/attachable-candidates",
    operation_id = "listAdminAttachableVariantCandidates",
    tag = "admin",
    params(
        ("id" = Uuid, Path, description = "Configurable product UUID"),
        AttachableCandidatesQuery,
    ),
    responses(
        (status = 200, description = "Attachable standalone product candidates", body = AttachableVariantCandidatesResponseDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_attachable_variant_candidates(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminQuery(query): AdminQuery<AttachableCandidatesQuery>,
) -> Result<Json<AttachableVariantCandidatesResponseDto>, ApiError> {
    let inst = format!("/api/admin/v1/products/{id}/attachable-candidates");
    let items = list_attachable_variant_candidates(
        &state.db,
        id,
        query.q.as_deref(),
        query.limit.unwrap_or(25),
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    Ok(Json(AttachableVariantCandidatesResponseDto {
        items: items.into_iter().map(Into::into).collect(),
    }))
}
