//! Store content (P1.5a): public home page, its Admin editor, category images and « À porter
//! avec » links (`docs/specs/demo-storefront.md` §3).

use axum::Json;
use axum::extract::{Multipart, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use gelyan_core::auth::can_manage_cms;
use gelyan_core::categories::{delete_category_image, upload_category_image};
use gelyan_core::media::StoredImageView;
use gelyan_core::product_links::{AdminProductLinkView, list_product_links, set_product_links};
use gelyan_core::store_home::{
    AdminHomeContent, HomeCampaign, HomeDepartments, HomeEditorial, HomeLink, HomeNewProducts,
    HomeSections, HomeSharing, MainMenuEntry, SaveHomeContentInput, StoreMediaView, StorefrontHome,
    StorefrontHomeDepartment, get_admin_home_content, get_storefront_home, save_home_content,
    upload_home_media,
};
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::admin_catalog::{media_storage, read_image_upload};
use crate::catalog_dto::ProductMediaVariantDto;
use crate::dto::{StorefrontProductSummaryDto, format_rfc3339};
use crate::error::{AdminJson, AdminPath};
use crate::security::AuthenticatedAdmin;
use crate::storefront::{StoreQuery, public_cacheable_json};
use crate::{ApiError, AppState};

// ---------------------------------------------------------------------------
// Shared shapes
// ---------------------------------------------------------------------------

/// A stored image: primary WebP plus responsive WebP and AVIF candidates.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StoredImageDto {
    pub url: String,
    pub width: i32,
    pub height: i32,
    pub variants: Vec<ProductMediaVariantDto>,
}

impl From<StoredImageView> for StoredImageDto {
    fn from(v: StoredImageView) -> Self {
        Self {
            url: v.url,
            width: v.width,
            height: v.height,
            variants: v.variants.into_iter().map(Into::into).collect(),
        }
    }
}

/// Second-level entry of the main menu.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MainMenuChildDto {
    pub label: String,
    /// Canonical category path (without the `/c/` page prefix).
    pub path: String,
}

/// First-level entry of the main menu, with its sub-categories.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MainMenuEntryDto {
    pub label: String,
    /// Canonical category path (without the `/c/` page prefix).
    pub path: String,
    pub children: Vec<MainMenuChildDto>,
}

impl From<MainMenuEntry> for MainMenuEntryDto {
    fn from(v: MainMenuEntry) -> Self {
        Self {
            label: v.label,
            path: v.path,
            children: v
                .children
                .into_iter()
                .map(|child| MainMenuChildDto {
                    label: child.label,
                    path: child.path,
                })
                .collect(),
        }
    }
}

/// Internal link of a home section.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HomeLinkDto {
    pub label: String,
    /// Path on this storefront: `/c/…`, `/p/…` or a published content page.
    #[schema(example = "/c/vetements")]
    pub path: String,
}

impl From<HomeLink> for HomeLinkDto {
    fn from(v: HomeLink) -> Self {
        Self {
            label: v.label,
            path: v.path,
        }
    }
}

impl From<HomeLinkDto> for HomeLink {
    fn from(v: HomeLinkDto) -> Self {
        Self {
            label: v.label,
            path: v.path,
        }
    }
}

// ---------------------------------------------------------------------------
// Public home page
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, ToSchema)]
pub struct StorefrontHomeCampaignDto {
    /// Wide image (3:2).
    pub wide_image: Option<StoredImageDto>,
    /// Mobile image (4:5). Without it, crop the wide image.
    pub mobile_image: Option<StoredImageDto>,
    pub alt: String,
    pub overline: Option<String>,
    pub title: String,
    pub text: Option<String>,
    pub links: Vec<HomeLinkDto>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct StorefrontHomeDepartmentDto {
    pub label: String,
    /// Canonical category path (without the `/c/` page prefix).
    pub path: String,
    pub image: Option<StoredImageDto>,
}

impl From<StorefrontHomeDepartment> for StorefrontHomeDepartmentDto {
    fn from(v: StorefrontHomeDepartment) -> Self {
        Self {
            label: v.label,
            path: v.path,
            image: v.image.map(Into::into),
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct StorefrontHomeNewProductsDto {
    pub title: String,
    pub products: Vec<StorefrontProductSummaryDto>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct StorefrontHomeEditorialDto {
    /// Band image (21:9).
    pub image: Option<StoredImageDto>,
    pub alt: String,
    pub title: Option<String>,
    pub text: Option<String>,
    pub link: Option<HomeLinkDto>,
}

/// Home page content. A section that is off or has nothing to show is `null`; the theme orders
/// the others with `layout_key`.
#[derive(Debug, Serialize, ToSchema)]
pub struct StorefrontHomeDto {
    pub store_name: String,
    /// `campaign`, `catalogue`, `story`, or any key saved for another theme. A theme that does
    /// not know the key uses its own default.
    #[schema(example = "campaign")]
    pub layout_key: String,
    pub campaign: Option<StorefrontHomeCampaignDto>,
    pub departments: Option<Vec<StorefrontHomeDepartmentDto>>,
    pub new_products: Option<StorefrontHomeNewProductsDto>,
    pub editorial: Option<StorefrontHomeEditorialDto>,
    /// Every section is off or empty: show `store_name` above `new_products`.
    pub is_fallback: bool,
}

impl From<StorefrontHome> for StorefrontHomeDto {
    fn from(v: StorefrontHome) -> Self {
        Self {
            store_name: v.store_name,
            layout_key: v.layout_key,
            campaign: v.campaign.map(|c| StorefrontHomeCampaignDto {
                wide_image: c.wide_image.map(Into::into),
                mobile_image: c.mobile_image.map(Into::into),
                alt: c.alt,
                overline: c.overline,
                title: c.title,
                text: c.text,
                links: c.links.into_iter().map(Into::into).collect(),
            }),
            departments: v
                .departments
                .map(|items| items.into_iter().map(Into::into).collect()),
            new_products: v.new_products.map(|n| StorefrontHomeNewProductsDto {
                title: n.title,
                products: n.products.into_iter().map(Into::into).collect(),
            }),
            editorial: v.editorial.map(|e| StorefrontHomeEditorialDto {
                image: e.image.map(Into::into),
                alt: e.alt,
                title: e.title,
                text: e.text,
                link: e.link.map(Into::into),
            }),
            is_fallback: v.is_fallback,
        }
    }
}

/// Cookieless home page content, readable by any theme.
#[utoipa::path(
    get, path = "/api/store/v1/home", operation_id = "getStorefrontHome", tag = "storefront",
    params(StoreQuery),
    responses(
        (status = 200, description = "Home page content (strong SHA-256 `ETag`; public cache, `no-cache` while it carries a dated price reduction)", body = StorefrontHomeDto),
        (status = 304, description = "Not Modified: `If-None-Match` matches the current `ETag` (empty body)"),
        (status = 404, description = "Store not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_home(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StoreQuery>,
) -> Result<Response, ApiError> {
    let home = get_storefront_home(&state.db, query.store.as_deref())
        .await
        .map_err(|err| ApiError::from(err).with_instance("/api/store/v1/home"))?;
    public_cacheable_json(&headers, &StorefrontHomeDto::from(home))
}

// ---------------------------------------------------------------------------
// Admin home page editor
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HomeCampaignDto {
    pub enabled: bool,
    /// Wide image (3:2), uploaded beforehand.
    #[serde(default)]
    pub wide_media_id: Option<Uuid>,
    /// Optional mobile image (4:5).
    #[serde(default)]
    pub mobile_media_id: Option<Uuid>,
    pub alt: String,
    pub overline: String,
    /// Required when the section is enabled.
    pub title: String,
    pub text: String,
    /// At most two links.
    pub links: Vec<HomeLinkDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HomeDepartmentsDto {
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HomeNewProductsDto {
    pub enabled: bool,
    pub title: String,
    /// 4 or 8.
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HomeEditorialDto {
    pub enabled: bool,
    /// Band image (21:9), uploaded beforehand.
    #[serde(default)]
    pub media_id: Option<Uuid>,
    pub alt: String,
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub link: Option<HomeLinkDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HomeSharingDto {
    /// Image shown when a page is shared (40:21, 2400 × 1260 px), uploaded beforehand.
    #[serde(default)]
    pub media_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HomeSectionsDto {
    pub campaign: HomeCampaignDto,
    pub departments: HomeDepartmentsDto,
    pub new_products: HomeNewProductsDto,
    pub editorial: HomeEditorialDto,
    /// Not shown on the home page. Left out of a save, the saved image stays; `media_id: null`
    /// removes it.
    #[serde(default)]
    pub sharing: Option<HomeSharingDto>,
}

impl From<HomeSections> for HomeSectionsDto {
    fn from(v: HomeSections) -> Self {
        Self {
            campaign: HomeCampaignDto {
                enabled: v.campaign.enabled,
                wide_media_id: v.campaign.wide_media_id,
                mobile_media_id: v.campaign.mobile_media_id,
                alt: v.campaign.alt,
                overline: v.campaign.overline,
                title: v.campaign.title,
                text: v.campaign.text,
                links: v.campaign.links.into_iter().map(Into::into).collect(),
            },
            departments: HomeDepartmentsDto {
                enabled: v.departments.enabled,
            },
            new_products: HomeNewProductsDto {
                enabled: v.new_products.enabled,
                title: v.new_products.title,
                count: v.new_products.count,
            },
            editorial: HomeEditorialDto {
                enabled: v.editorial.enabled,
                media_id: v.editorial.media_id,
                alt: v.editorial.alt,
                title: v.editorial.title,
                text: v.editorial.text,
                link: v.editorial.link.map(Into::into),
            },
            sharing: Some(HomeSharingDto {
                media_id: v.sharing.media_id,
            }),
        }
    }
}

impl From<HomeSectionsDto> for HomeSections {
    fn from(v: HomeSectionsDto) -> Self {
        Self {
            campaign: HomeCampaign {
                enabled: v.campaign.enabled,
                wide_media_id: v.campaign.wide_media_id,
                mobile_media_id: v.campaign.mobile_media_id,
                alt: v.campaign.alt,
                overline: v.campaign.overline,
                title: v.campaign.title,
                text: v.campaign.text,
                links: v.campaign.links.into_iter().map(Into::into).collect(),
            },
            departments: HomeDepartments {
                enabled: v.departments.enabled,
            },
            new_products: HomeNewProducts {
                enabled: v.new_products.enabled,
                title: v.new_products.title,
                count: v.new_products.count,
            },
            editorial: HomeEditorial {
                enabled: v.editorial.enabled,
                media_id: v.editorial.media_id,
                alt: v.editorial.alt,
                title: v.editorial.title,
                text: v.editorial.text,
                link: v.editorial.link.map(Into::into),
            },
            sharing: HomeSharing {
                media_id: v.sharing.and_then(|sharing| sharing.media_id),
            },
        }
    }
}

/// Image uploaded for the home page.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct StoreMediaDto {
    pub id: Uuid,
    pub image: StoredImageDto,
}

impl From<StoreMediaView> for StoreMediaDto {
    fn from(v: StoreMediaView) -> Self {
        Self {
            id: v.id,
            image: v.image.into(),
        }
    }
}

/// Home page of a store as edited in the Admin.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminHomeContentDto {
    pub store_id: Uuid,
    /// Sent back as `expected_revision`. `0` before the first save.
    pub revision: i64,
    pub layout_key: String,
    pub sections: HomeSectionsDto,
    /// Images used by the sections.
    pub media: Vec<StoreMediaDto>,
    /// Saved link paths that no longer lead to a public page: the storefront hides these links.
    pub broken_link_paths: Vec<String>,
    /// Automatic content of the departments section, for the preview.
    pub preview_departments: Vec<StorefrontHomeDepartmentDto>,
    /// The eight newest products, for the preview.
    pub preview_products: Vec<StorefrontProductSummaryDto>,
    #[schema(format = DateTime)]
    pub updated_at: Option<String>,
}

impl From<AdminHomeContent> for AdminHomeContentDto {
    fn from(v: AdminHomeContent) -> Self {
        Self {
            store_id: v.store_id,
            revision: v.revision,
            layout_key: v.layout_key,
            sections: v.sections.into(),
            media: v.media.into_iter().map(Into::into).collect(),
            broken_link_paths: v.broken_link_paths,
            preview_departments: v.preview_departments.into_iter().map(Into::into).collect(),
            preview_products: v.preview_products.into_iter().map(Into::into).collect(),
            updated_at: v.updated_at.map(format_rfc3339),
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveHomeContentRequestDto {
    /// `revision` the edit started from (`0` for the first save).
    pub expected_revision: i64,
    pub layout_key: String,
    pub sections: HomeSectionsDto,
}

/// Image file of a home page section or a category.
#[derive(Debug, ToSchema)]
pub struct UploadStoreImageFormDto {
    #[schema(value_type = String, format = Binary)]
    pub file: String,
}

fn require_content_write(auth: &AuthenticatedAdmin, instance: &str) -> Result<(), ApiError> {
    if can_manage_cms(&auth.session.admin.role_code) {
        return Ok(());
    }
    Err(ApiError::from(GelyanError::ForbiddenCode {
        code: "insufficient_role".to_owned(),
        message: "editing the home page requires the content permission".to_owned(),
    })
    .with_instance(instance))
}

/// Home page content of a store, with its broken links and preview data.
#[utoipa::path(
    get, path = "/api/admin/v1/stores/{store_id}/home", operation_id = "getAdminStoreHome", tag = "admin",
    params(("store_id" = Uuid, Path, description = "Store UUID")),
    responses(
        (status = 200, description = "Home page content", body = AdminHomeContentDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Store not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_admin_store_home(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(store_id): AdminPath<Uuid>,
) -> Result<Json<AdminHomeContentDto>, ApiError> {
    let content = get_admin_home_content(&state.db, store_id)
        .await
        .map_err(|err| {
            ApiError::from(err).with_instance(format!("/api/admin/v1/stores/{store_id}/home"))
        })?;
    Ok(Json(content.into()))
}

/// Save the home page of a store (content permission).
#[utoipa::path(
    put, path = "/api/admin/v1/stores/{store_id}/home", operation_id = "saveAdminStoreHome", tag = "admin",
    params(("store_id" = Uuid, Path, description = "Store UUID")),
    request_body = SaveHomeContentRequestDto,
    responses(
        (status = 200, description = "Saved home page content with its new revision", body = AdminHomeContentDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Store not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "urn:gelyan:error:home_content_conflict: saved by someone else since; nothing was overwritten", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "urn:gelyan:error:invalid_internal_link, unknown_home_media or validation_failed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_admin_store_home(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(store_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<SaveHomeContentRequestDto>,
) -> Result<Json<AdminHomeContentDto>, ApiError> {
    let inst = format!("/api/admin/v1/stores/{store_id}/home");
    require_content_write(&auth, &inst)?;
    let saved = save_home_content(
        &state.db,
        store_id,
        SaveHomeContentInput {
            expected_revision: body.expected_revision,
            layout_key: body.layout_key,
            keep_sharing: body.sections.sharing.is_none(),
            sections: body.sections.into(),
        },
    )
    .await
    .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %store_id,
        revision = saved.revision,
        "admin saved home page content"
    );
    Ok(Json(saved.into()))
}

/// Upload an image for the home page (content permission). A saved section then refers to it.
#[utoipa::path(
    post, path = "/api/admin/v1/stores/{store_id}/home/media", operation_id = "uploadAdminStoreHomeMedia", tag = "admin",
    params(("store_id" = Uuid, Path, description = "Store UUID")),
    request_body(content = UploadStoreImageFormDto, content_type = "multipart/form-data"),
    responses(
        (status = 201, description = "Image resized to fit 2520 × 1600 and stored", body = StoreMediaDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Store not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid image", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_admin_store_home_media(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(store_id): AdminPath<Uuid>,
    multipart: Multipart,
) -> Result<(StatusCode, Json<StoreMediaDto>), ApiError> {
    let inst = format!("/api/admin/v1/stores/{store_id}/home/media");
    require_content_write(&auth, &inst)?;
    let storage = media_storage(&state, &inst)?;
    let raw = read_image_upload(multipart, &inst).await?;
    let media = upload_home_media(&state.db, storage.as_ref(), store_id, raw)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %store_id,
        media_id = %media.id,
        "admin uploaded home page image"
    );
    Ok((StatusCode::CREATED, Json(media.into())))
}

// ---------------------------------------------------------------------------
// Category image
// ---------------------------------------------------------------------------

/// Upload or replace the image of a category.
#[utoipa::path(
    put, path = "/api/admin/v1/categories/{id}/image", operation_id = "uploadAdminCategoryImage", tag = "admin",
    params(("id" = Uuid, Path, description = "Category UUID")),
    request_body(content = UploadStoreImageFormDto, content_type = "multipart/form-data"),
    responses(
        (status = 200, description = "Stored category image", body = StoredImageDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Category not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid image", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_category_image(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    multipart: Multipart,
) -> Result<Json<StoredImageDto>, ApiError> {
    let inst = format!("/api/admin/v1/categories/{id}/image");
    let storage = media_storage(&state, &inst)?;
    let raw = read_image_upload(multipart, &inst).await?;
    let image = upload_category_image(&state.db, storage.as_ref(), id, raw)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        category_id = %id,
        "admin uploaded category image"
    );
    Ok(Json(image.into()))
}

/// Remove the image of a category.
#[utoipa::path(
    delete, path = "/api/admin/v1/categories/{id}/image", operation_id = "deleteAdminCategoryImage", tag = "admin",
    params(("id" = Uuid, Path, description = "Category UUID")),
    responses(
        (status = 204, description = "Category image removed"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Category or image not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_category_image_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<StatusCode, ApiError> {
    delete_category_image(&state.db, id).await.map_err(|err| {
        ApiError::from(err).with_instance(format!("/api/admin/v1/categories/{id}/image"))
    })?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        category_id = %id,
        "admin removed category image"
    );
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// « À porter avec »
// ---------------------------------------------------------------------------

/// Product linked by « À porter avec ».
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminProductLinkDto {
    pub product_id: Uuid,
    pub sku: String,
    pub name: String,
    pub status: String,
    pub visibility: String,
    /// The product became a variant since: the storefront no longer shows it.
    pub is_variant: bool,
    pub image_url: Option<String>,
}

impl From<AdminProductLinkView> for AdminProductLinkDto {
    fn from(v: AdminProductLinkView) -> Self {
        Self {
            product_id: v.product_id,
            sku: v.sku,
            name: v.name,
            status: v.status,
            visibility: v.visibility,
            is_variant: v.is_variant,
            image_url: v.image_url,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SetProductLinksRequestDto {
    /// Complete ordered list, at most eight products.
    pub linked_product_ids: Vec<Uuid>,
}

/// Ordered « À porter avec » links of a product.
#[utoipa::path(
    get, path = "/api/admin/v1/products/{id}/links", operation_id = "getAdminProductLinks", tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID")),
    responses(
        (status = 200, description = "Linked products in display order", body = [AdminProductLinkDto]),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_product_links(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<Vec<AdminProductLinkDto>>, ApiError> {
    let links = list_product_links(&state.db, id).await.map_err(|err| {
        ApiError::from(err).with_instance(format!("/api/admin/v1/products/{id}/links"))
    })?;
    Ok(Json(links.into_iter().map(Into::into).collect()))
}

/// Replace the « À porter avec » links of a product.
#[utoipa::path(
    put, path = "/api/admin/v1/products/{id}/links", operation_id = "setAdminProductLinks", tag = "admin",
    params(("id" = Uuid, Path, description = "Product UUID")),
    request_body = SetProductLinksRequestDto,
    responses(
        (status = 200, description = "Saved links in display order", body = [AdminProductLinkDto]),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Product not found", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "urn:gelyan:error:product_link_requires_listed_product (variant as source or target) or validation_failed", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_product_links(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<SetProductLinksRequestDto>,
) -> Result<Json<Vec<AdminProductLinkDto>>, ApiError> {
    let links = set_product_links(&state.db, id, &body.linked_product_ids)
        .await
        .map_err(|err| {
            ApiError::from(err).with_instance(format!("/api/admin/v1/products/{id}/links"))
        })?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        product_id = %id,
        links = links.len(),
        "admin updated linked products"
    );
    Ok(Json(links.into_iter().map(Into::into).collect()))
}
