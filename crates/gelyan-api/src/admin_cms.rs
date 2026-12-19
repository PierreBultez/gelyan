//! Admin endpoints for the P1.4g legal CMS, seller information, sale terms and contact messages.

use axum::Json;
use axum::extract::State;
use gelyan_core::auth::{
    can_handle_contact_messages, can_manage_cms, can_view_contact_messages, can_write_config,
};
use gelyan_core::cms::{
    CmsDraftInput, CmsPageDetail, CmsPageSummary, CmsPageVersionView, PublishTermsInput,
    SystemPageKey, copy_cms_version_to_draft, create_cms_page, get_cms_page, list_cms_pages,
    publish_cms_version, publish_terms_from_admin, save_cms_draft, update_cms_page_settings,
};
use gelyan_core::contact::{
    ContactMessagePage, ContactMessageView, list_contact_messages, mark_contact_message_handled,
};
use gelyan_core::seller::{
    SellerGap, SellerInfo, UpdateSellerInfoInput, load_admin_seller_info_for_store,
    seller_gaps_admin, update_seller_info,
};
use gelyan_core::terms::{
    MediatorBlock, derive_legacy_source, load_terms_text, terms_document_for_version,
};
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::error::{AdminJson, AdminPath, AdminQuery};
use crate::security::AuthenticatedAdmin;
use crate::{ApiError, AppState};

fn rfc3339(ts: OffsetDateTime) -> String {
    crate::dto::format_rfc3339(ts)
}

fn instance(path: &str) -> impl FnOnce(GelyanError) -> ApiError + '_ {
    move |err| ApiError::from(err).with_instance(path)
}

// ---------------------------------------------------------------------------
// Seller information (`Paramètres › Informations légales`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LegalInfoQuery {
    pub store_id: Uuid,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SellerGapDto {
    pub field: String,
    pub label: String,
}

impl From<SellerGap> for SellerGapDto {
    fn from(g: SellerGap) -> Self {
        Self {
            field: g.field,
            label: g.label,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SellerInfoDto {
    pub legal_entity_id: Uuid,
    pub legal_name: String,
    pub legal_form: Option<String>,
    pub share_capital_display: Option<String>,
    pub siren: Option<String>,
    pub siret: Option<String>,
    pub vat_number: Option<String>,
    pub registration: Option<String>,
    pub public_phone: Option<String>,
    pub publication_director: Option<String>,
    pub hosting_provider: Option<String>,
    pub hosting_address: Option<String>,
    pub hosting_phone: Option<String>,
    pub dpo_contact: Option<String>,
    pub privacy_recipients: Option<String>,
    pub privacy_transfers: Option<String>,
    pub contact_email: String,
    pub street_line1: Option<String>,
    pub street_line2: Option<String>,
    pub postcode: Option<String>,
    pub city: Option<String>,
    pub country_code: Option<String>,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
    /// Fields the generated legal blocks still need (empty when complete).
    pub missing_fields: Vec<SellerGapDto>,
}

impl SellerInfoDto {
    fn from_info(info: SellerInfo, gaps: Vec<SellerGap>) -> Self {
        Self {
            legal_entity_id: info.legal_entity_id,
            legal_name: info.legal_name,
            legal_form: info.legal_form,
            share_capital_display: info.share_capital_display,
            siren: info.siren,
            siret: info.siret,
            vat_number: info.vat_number,
            registration: info.registration,
            public_phone: info.public_phone,
            publication_director: info.publication_director,
            hosting_provider: info.hosting_provider,
            hosting_address: info.hosting_address,
            hosting_phone: info.hosting_phone,
            dpo_contact: info.dpo_contact,
            privacy_recipients: info.privacy_recipients,
            privacy_transfers: info.privacy_transfers,
            contact_email: info.contact_email,
            street_line1: info.street_line1,
            street_line2: info.street_line2,
            postcode: info.postcode,
            city: info.city,
            country_code: info.country_code,
            is_vat_exempt: info.is_vat_exempt,
            vat_exemption_mention: info.vat_exemption_mention,
            missing_fields: gaps.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateSellerInfoRequestDto {
    pub store_id: Uuid,
    pub legal_name: String,
    #[serde(default)]
    pub legal_form: Option<String>,
    #[serde(default)]
    pub share_capital_display: Option<String>,
    #[serde(default)]
    pub siren: Option<String>,
    #[serde(default)]
    pub siret: Option<String>,
    #[serde(default)]
    pub vat_number: Option<String>,
    #[serde(default)]
    pub registration: Option<String>,
    #[serde(default)]
    pub public_phone: Option<String>,
    #[serde(default)]
    pub publication_director: Option<String>,
    #[serde(default)]
    pub hosting_provider: Option<String>,
    #[serde(default)]
    pub hosting_address: Option<String>,
    #[serde(default)]
    pub hosting_phone: Option<String>,
    #[serde(default)]
    pub dpo_contact: Option<String>,
    #[serde(default)]
    pub privacy_recipients: Option<String>,
    #[serde(default)]
    pub privacy_transfers: Option<String>,
    pub contact_email: String,
    #[serde(default)]
    pub street_line1: Option<String>,
    #[serde(default)]
    pub street_line2: Option<String>,
    #[serde(default)]
    pub postcode: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub country_code: Option<String>,
}

/// Read the seller information of the legal entity behind a store.
#[utoipa::path(
    get, path = "/api/admin/v1/legal-info", operation_id = "getAdminLegalInfo", tag = "admin",
    params(LegalInfoQuery),
    responses(
        (status = 200, description = "Seller information and missing fields", body = SellerInfoDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Store or legal entity not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_legal_info(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<LegalInfoQuery>,
) -> Result<Json<SellerInfoDto>, ApiError> {
    let path = "/api/admin/v1/legal-info";
    let info = load_admin_seller_info_for_store(&state.db, query.store_id)
        .await
        .map_err(instance(path))?;
    let gaps = seller_gaps_admin(&state.db, info.legal_entity_id)
        .await
        .map_err(instance(path))?;
    Ok(Json(SellerInfoDto::from_info(info, gaps)))
}

/// Update the seller information (settings permission; every change is logged with the actor).
#[utoipa::path(
    put, path = "/api/admin/v1/legal-info", operation_id = "updateAdminLegalInfo", tag = "admin",
    request_body = UpdateSellerInfoRequestDto,
    responses(
        (status = 200, description = "Updated seller information and missing fields", body = SellerInfoDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid seller field", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_legal_info(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(body): AdminJson<UpdateSellerInfoRequestDto>,
) -> Result<Json<SellerInfoDto>, ApiError> {
    let path = "/api/admin/v1/legal-info";
    let admin = &auth.session.admin;
    if !can_write_config(&admin.role_code) {
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: "modifying seller information requires the settings permission".to_owned(),
        })
        .with_instance(path));
    }
    let info = load_admin_seller_info_for_store(&state.db, body.store_id)
        .await
        .map_err(instance(path))?;
    let input = UpdateSellerInfoInput {
        legal_name: body.legal_name,
        legal_form: body.legal_form,
        share_capital_display: body.share_capital_display,
        siren: body.siren,
        siret: body.siret,
        vat_number: body.vat_number,
        registration: body.registration,
        public_phone: body.public_phone,
        publication_director: body.publication_director,
        hosting_provider: body.hosting_provider,
        hosting_address: body.hosting_address,
        hosting_phone: body.hosting_phone,
        dpo_contact: body.dpo_contact,
        privacy_recipients: body.privacy_recipients,
        privacy_transfers: body.privacy_transfers,
        contact_email: body.contact_email,
        street_line1: body.street_line1,
        street_line2: body.street_line2,
        postcode: body.postcode,
        city: body.city,
        country_code: body.country_code,
    };
    let updated = update_seller_info(
        &state.db,
        info.legal_entity_id,
        &input,
        Some(admin.id),
        state.demo_mode || state.terms_checkout_closed,
    )
    .await
    .map_err(instance(path))?;
    if !updated.changed_fields.is_empty() {
        tracing::info!(
            target: "gelyan::audit",
            admin_id = %admin.id,
            role = %admin.role_code,
            legal_entity_id = %info.legal_entity_id,
            fields = ?updated.changed_fields,
            "admin updated legal entity information"
        );
    }
    let gaps = seller_gaps_admin(&state.db, info.legal_entity_id)
        .await
        .map_err(instance(path))?;
    Ok(Json(SellerInfoDto::from_info(updated.info, gaps)))
}

// ---------------------------------------------------------------------------
// CMS pages
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CmsStoreQuery {
    pub store_id: Uuid,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CmsPageSummaryDto {
    pub id: Uuid,
    pub store_id: Uuid,
    pub page_key: Option<String>,
    pub is_system: bool,
    pub is_terms_page: bool,
    pub status: String,
    pub current_version_id: Option<Uuid>,
    pub noindex: bool,
    pub slug: Option<String>,
    pub display_title: String,
    pub display_version_number: Option<i32>,
    #[schema(format = DateTime)]
    pub current_published_at: Option<String>,
    #[schema(format = DateTime)]
    pub last_modified_at: String,
    pub last_author_name: Option<String>,
}

impl From<CmsPageSummary> for CmsPageSummaryDto {
    fn from(p: CmsPageSummary) -> Self {
        Self {
            id: p.id,
            store_id: p.store_id,
            page_key: p.page_key,
            is_system: p.is_system,
            is_terms_page: p.is_terms_page,
            status: p.status,
            current_version_id: p.current_version_id,
            noindex: p.noindex,
            slug: p.slug,
            display_title: p.display_title,
            display_version_number: p.display_version_number,
            current_published_at: p.current_published_at.map(rfc3339),
            last_modified_at: rfc3339(p.last_modified_at),
            last_author_name: p.last_author_name,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CmsPageVersionDto {
    pub id: Uuid,
    pub page_id: Uuid,
    pub version_number: i32,
    pub title: String,
    pub body_html: Option<String>,
    pub body_text: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub created_by_admin_id: Option<Uuid>,
    pub created_by_name: Option<String>,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[schema(format = DateTime)]
    pub published_at: Option<String>,
    pub contract_document_id: Option<Uuid>,
    pub is_current: bool,
}

impl From<CmsPageVersionView> for CmsPageVersionDto {
    fn from(v: CmsPageVersionView) -> Self {
        Self {
            id: v.id,
            page_id: v.page_id,
            version_number: v.version_number,
            title: v.title,
            body_html: v.body_html,
            body_text: v.body_text,
            meta_title: v.meta_title,
            meta_description: v.meta_description,
            created_by_admin_id: v.created_by_admin_id,
            created_by_name: v.created_by_name,
            created_at: rfc3339(v.created_at),
            published_at: v.published_at.map(rfc3339),
            contract_document_id: v.contract_document_id,
            is_current: v.is_current,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CmsPageDetailDto {
    pub summary: CmsPageSummaryDto,
    pub versions: Vec<CmsPageVersionDto>,
}

impl From<CmsPageDetail> for CmsPageDetailDto {
    fn from(d: CmsPageDetail) -> Self {
        Self {
            summary: d.summary.into(),
            versions: d.versions.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateCmsPageRequestDto {
    pub store_id: Uuid,
    pub slug: String,
    pub title: String,
    pub body_html: String,
    #[serde(default)]
    pub meta_title: Option<String>,
    #[serde(default)]
    pub meta_description: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsDraftRequestDto {
    pub title: String,
    pub body_html: String,
    #[serde(default)]
    pub meta_title: Option<String>,
    #[serde(default)]
    pub meta_description: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CmsPublishRequestDto {
    /// Current version the editor loaded; a different value means a concurrent publication.
    #[serde(default)]
    pub expected_current_version_id: Option<Uuid>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateCmsPageSettingsRequestDto {
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub noindex: Option<bool>,
}

fn require_cms_write(auth: &AuthenticatedAdmin, path: &str) -> Result<(), ApiError> {
    if !can_manage_cms(&auth.session.admin.role_code) {
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: "managing CMS content requires the CMS content permission".to_owned(),
        })
        .with_instance(path));
    }
    Ok(())
}

async fn enqueue_sitemap_best_effort(state: &AppState, store_id: Uuid) {
    if let Err(err) =
        gelyan_core::sitemap::enqueue_sitemap_build(&state.db, store_id, OffsetDateTime::now_utc())
            .await
    {
        tracing::warn!(error = %err, %store_id, "could not enqueue the storefront sitemap build");
    }
}

/// List the CMS pages of a store (system and free pages).
#[utoipa::path(
    get, path = "/api/admin/v1/cms/pages", operation_id = "listAdminCmsPages", tag = "admin",
    params(CmsStoreQuery),
    responses(
        (status = 200, description = "Pages of the store", body = [CmsPageSummaryDto]),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_cms_pages(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<CmsStoreQuery>,
) -> Result<Json<Vec<CmsPageSummaryDto>>, ApiError> {
    let pages = list_cms_pages(&state.db, query.store_id)
        .await
        .map_err(instance("/api/admin/v1/cms/pages"))?;
    Ok(Json(pages.into_iter().map(Into::into).collect()))
}

/// Create a free CMS page with its first draft version.
#[utoipa::path(
    post, path = "/api/admin/v1/cms/pages", operation_id = "createAdminCmsPage", tag = "admin",
    request_body = CreateCmsPageRequestDto,
    responses(
        (status = 201, description = "Created page", body = CmsPageDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Slug already used", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid slug or content", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_cms_page(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(body): AdminJson<CreateCmsPageRequestDto>,
) -> Result<(axum::http::StatusCode, Json<CmsPageDetailDto>), ApiError> {
    let path = "/api/admin/v1/cms/pages";
    require_cms_write(&auth, path)?;
    let input = CmsDraftInput {
        title: body.title,
        body_html: body.body_html,
        meta_title: body.meta_title,
        meta_description: body.meta_description,
    };
    let detail = create_cms_page(
        &state.db,
        body.store_id,
        &body.slug,
        &input,
        auth.session.admin.id,
    )
    .await
    .map_err(instance(path))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        page_id = %detail.summary.id,
        "admin created a CMS page"
    );
    Ok((axum::http::StatusCode::CREATED, Json(detail.into())))
}

/// Open one CMS page with its version history.
#[utoipa::path(
    get, path = "/api/admin/v1/cms/pages/{id}", operation_id = "getAdminCmsPage", tag = "admin",
    params(("id" = Uuid, Path, description = "CMS page id")),
    responses(
        (status = 200, description = "Page detail", body = CmsPageDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Page not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_cms_page_detail(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
) -> Result<Json<CmsPageDetailDto>, ApiError> {
    let path = format!("/api/admin/v1/cms/pages/{id}");
    let detail = get_cms_page(&state.db, id).await.map_err(instance(&path))?;
    Ok(Json(detail.into()))
}

/// Save a new draft version of a page (never rewrites history).
#[utoipa::path(
    post, path = "/api/admin/v1/cms/pages/{id}/versions", operation_id = "createAdminCmsDraft", tag = "admin",
    params(("id" = Uuid, Path, description = "CMS page id")),
    request_body = CmsDraftRequestDto,
    responses(
        (status = 201, description = "New draft version", body = CmsPageVersionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "The terms page has its own publication screen", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid content", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_cms_draft(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<CmsDraftRequestDto>,
) -> Result<(axum::http::StatusCode, Json<CmsPageVersionDto>), ApiError> {
    let path = format!("/api/admin/v1/cms/pages/{id}/versions");
    require_cms_write(&auth, &path)?;
    let input = CmsDraftInput {
        title: body.title,
        body_html: body.body_html,
        meta_title: body.meta_title,
        meta_description: body.meta_description,
    };
    let version = save_cms_draft(&state.db, id, &input, auth.session.admin.id)
        .await
        .map_err(instance(&path))?;
    Ok((axum::http::StatusCode::CREATED, Json(version.into())))
}

/// Publish a draft as the page's current version.
#[utoipa::path(
    post, path = "/api/admin/v1/cms/pages/{id}/versions/{version_id}/publish", operation_id = "publishAdminCmsVersion", tag = "admin",
    params(
        ("id" = Uuid, Path, description = "CMS page id"),
        ("version_id" = Uuid, Path, description = "CMS version id"),
    ),
    request_body = CmsPublishRequestDto,
    responses(
        (status = 200, description = "Published page detail", body = CmsPageDetailDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Stale publication (cms_publish_conflict) or already published version", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Not a draft version", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_cms_publish(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((id, version_id)): AdminPath<(Uuid, Uuid)>,
    AdminJson(body): AdminJson<CmsPublishRequestDto>,
) -> Result<Json<CmsPageDetailDto>, ApiError> {
    let path = format!("/api/admin/v1/cms/pages/{id}/versions/{version_id}/publish");
    require_cms_write(&auth, &path)?;
    let detail = publish_cms_version(&state.db, id, version_id, body.expected_current_version_id)
        .await
        .map_err(instance(&path))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        page_id = %id,
        version_id = %version_id,
        "admin published a CMS version"
    );
    enqueue_sitemap_best_effort(&state, detail.summary.store_id).await;
    Ok(Json(detail.into()))
}

/// Copy an older version into a new draft.
#[utoipa::path(
    post, path = "/api/admin/v1/cms/pages/{id}/versions/{version_id}/copy", operation_id = "copyAdminCmsVersion", tag = "admin",
    params(
        ("id" = Uuid, Path, description = "CMS page id"),
        ("version_id" = Uuid, Path, description = "CMS version id"),
    ),
    responses(
        (status = 201, description = "New draft copied from the version", body = CmsPageVersionDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Page or version not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_cms_copy(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((id, version_id)): AdminPath<(Uuid, Uuid)>,
) -> Result<(axum::http::StatusCode, Json<CmsPageVersionDto>), ApiError> {
    let path = format!("/api/admin/v1/cms/pages/{id}/versions/{version_id}/copy");
    require_cms_write(&auth, &path)?;
    let page = get_cms_page(&state.db, id).await.map_err(instance(&path))?;
    if page.versions.iter().all(|version| version.id != version_id) {
        return Err(ApiError::from(GelyanError::NotFound {
            resource: format!("CMS version '{version_id}'"),
        })
        .with_instance(&path));
    }
    let version = copy_cms_version_to_draft(&state.db, version_id, auth.session.admin.id)
        .await
        .map_err(instance(&path))?;
    Ok((axum::http::StatusCode::CREATED, Json(version.into())))
}

/// Change the slug (creating the 301 alias) and/or the noindex flag.
#[utoipa::path(
    patch, path = "/api/admin/v1/cms/pages/{id}", operation_id = "updateAdminCmsPage", tag = "admin",
    params(("id" = Uuid, Path, description = "CMS page id")),
    request_body = UpdateCmsPageSettingsRequestDto,
    responses(
        (status = 200, description = "Updated page summary", body = CmsPageSummaryDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "Slug already used", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid slug", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn patch_cms_page(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<UpdateCmsPageSettingsRequestDto>,
) -> Result<Json<CmsPageSummaryDto>, ApiError> {
    let path = format!("/api/admin/v1/cms/pages/{id}");
    require_cms_write(&auth, &path)?;
    let summary = update_cms_page_settings(&state.db, id, body.slug.as_deref(), body.noindex)
        .await
        .map_err(instance(&path))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        page_id = %id,
        "admin updated CMS page settings"
    );
    enqueue_sitemap_best_effort(&state, summary.store_id).await;
    Ok(Json(summary.into()))
}

// ---------------------------------------------------------------------------
// Sale terms (CGV)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TermsStoreQuery {
    pub store_id: Uuid,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AdminTermsDto {
    /// Current published version, `null` when no terms are registered.
    pub version: Option<String>,
    /// Merchant text editable in the Admin (mediation block removed), or the frozen text when
    /// it cannot be split safely.
    pub text: Option<String>,
    /// Full frozen contract text (includes the generated mediation block).
    pub frozen_text: Option<String>,
    /// `true` when `GELYAN_TERMS_VERSION` (or demo synthetic terms) wins.
    pub managed_by_deployment: bool,
    /// `true` when no terms can be published by the Admin.
    pub read_only: bool,
    #[schema(format = DateTime)]
    pub published_at: Option<String>,
    pub cms_version_number: Option<i32>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PublishTermsRequestDto {
    pub store_id: Uuid,
    pub version: String,
    pub text: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PublishedTermsDto {
    pub version: String,
    pub contract_document_id: Uuid,
    pub page_version_id: Uuid,
    pub version_number: i32,
}

fn mediator_block(state: &AppState) -> Option<MediatorBlock> {
    state.mediator.as_ref().map(|m| MediatorBlock {
        name: m.name.clone(),
        contact: m.contact.clone(),
        website: m.website.clone(),
    })
}

/// Read the current terms and the merchant text of the store's terms page.
#[utoipa::path(
    get, path = "/api/admin/v1/terms", operation_id = "getAdminTerms", tag = "admin",
    params(TermsStoreQuery),
    responses(
        (status = 200, description = "Current terms and edit state", body = AdminTermsDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Store not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_admin_terms(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<TermsStoreQuery>,
) -> Result<Json<AdminTermsDto>, ApiError> {
    let path = "/api/admin/v1/terms";
    let store_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM stores WHERE id = $1)")
            .bind(query.store_id)
            .fetch_one(&state.db)
            .await
            .map_err(|err| {
                ApiError::from(GelyanError::Internal {
                    message: format!("store lookup failed: {err}"),
                })
                .with_instance(path)
            })?;
    if !store_exists {
        return Err(ApiError::from(GelyanError::NotFound {
            resource: format!("store '{}'", query.store_id),
        })
        .with_instance(path));
    }
    let version = state
        .current_admin_terms_version_for_store(query.store_id)
        .await
        .map_err(instance(path))?;
    let active = match version.as_deref() {
        Some(version) => terms_document_for_version(&state.db, version)
            .await
            .map_err(instance(path))?,
        None => None,
    };
    let frozen_text = match active.as_ref() {
        Some(document) => Some(document.frozen_text.clone()),
        None => match version.as_deref() {
            Some(version) => load_terms_text(&state.db, version)
                .await
                .map_err(instance(path))?,
            None => None,
        },
    };
    let page_version: Option<(Option<i32>, Option<OffsetDateTime>)> = sqlx::query_as(
        "SELECT v.version_number, v.published_at
         FROM cms_pages p LEFT JOIN cms_page_versions v ON v.id = p.current_version_id
         WHERE p.store_id = $1 AND p.page_key = 'terms_of_sale'",
    )
    .bind(query.store_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|err| {
        ApiError::from(GelyanError::Internal {
            message: format!("terms page lookup failed: {err}"),
        })
        .with_instance(path)
    })?;
    let (cms_version, page_published_at) = match page_version {
        Some((number, published)) => (number, published),
        None => (None, None),
    };
    // The source text is tied to the active contract document. Never substitute another
    // document's CMS text: a deployment document can be newer than the last Admin edition.
    let text = active.as_ref().and_then(|document| {
        document.source_text.clone().or_else(|| {
            mediator_block(&state)
                .and_then(|mediator| derive_legacy_source(&document.frozen_text, &mediator))
        })
    });
    let published_at = page_published_at.or_else(|| active.as_ref().map(|d| d.published_at));
    let read_only = state.terms_managed_by_deployment;
    Ok(Json(AdminTermsDto {
        version,
        text,
        frozen_text,
        managed_by_deployment: state.terms_managed_by_deployment,
        read_only,
        published_at: published_at.map(rfc3339),
        cms_version_number: cms_version,
    }))
}

/// Publish a new terms version from the Admin: freezes a new `contract_documents` row and
/// publishes the CMS terms version in one transaction. Refused with `409
/// terms_managed_by_deployment` when the deployment manages the terms.
#[utoipa::path(
    post, path = "/api/admin/v1/terms/publications", operation_id = "publishAdminTerms", tag = "admin",
    request_body = PublishTermsRequestDto,
    responses(
        (status = 201, description = "New terms version published", body = PublishedTermsDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "terms_managed_by_deployment, or contract_document_version_reused", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "Invalid version or text", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_terms_publication(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminJson(body): AdminJson<PublishTermsRequestDto>,
) -> Result<(axum::http::StatusCode, Json<PublishedTermsDto>), ApiError> {
    let path = "/api/admin/v1/terms/publications";
    if !can_write_config(&auth.session.admin.role_code) {
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: "publishing the terms requires the settings permission".to_owned(),
        })
        .with_instance(path));
    }
    let Some(mediator) = mediator_block(&state) else {
        return Err(ApiError::from(GelyanError::Conflict {
            code: "terms_mediator_not_configured".to_owned(),
            message: "the consumption mediator is not configured on this server".to_owned(),
        })
        .with_instance(path));
    };
    let published = publish_terms_from_admin(
        &state.db,
        &PublishTermsInput {
            store_id: body.store_id,
            version: body.version,
            text: body.text,
        },
        auth.session.admin.id,
        &mediator,
        state.terms_managed_by_deployment,
    )
    .await
    .map_err(instance(path))?;
    state.invalidate_terms_cache(body.store_id);
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %body.store_id,
        version = %published.version,
        "admin published the sale terms"
    );
    enqueue_sitemap_best_effort(&state, body.store_id).await;
    Ok((
        axum::http::StatusCode::CREATED,
        Json(PublishedTermsDto {
            version: published.version,
            contract_document_id: published.contract_document_id,
            page_version_id: published.page_version_id,
            version_number: published.version_number,
        }),
    ))
}

// ---------------------------------------------------------------------------
// Contact messages (`Ventes › Messages`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AdminContactMessagesQuery {
    pub store_id: Uuid,
    pub page: Option<i64>,
    pub handled: Option<bool>,
    pub q: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ContactMessageDto {
    pub id: Uuid,
    pub store_id: Uuid,
    pub name: String,
    pub email: String,
    pub email_masked: bool,
    pub subject: String,
    pub subject_label: String,
    pub order_reference: Option<String>,
    pub order_id: Option<Uuid>,
    pub message: String,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[schema(format = DateTime)]
    pub handled_at: Option<String>,
    pub handled_by_admin_id: Option<Uuid>,
    pub handled_by_name: Option<String>,
}

impl From<ContactMessageView> for ContactMessageDto {
    fn from(v: ContactMessageView) -> Self {
        Self {
            id: v.id,
            store_id: v.store_id,
            name: v.name,
            email: v.email,
            email_masked: v.email_masked,
            subject: v.subject,
            subject_label: v.subject_label,
            order_reference: v.order_reference,
            order_id: v.order_id,
            message: v.message,
            created_at: rfc3339(v.created_at),
            handled_at: v.handled_at.map(rfc3339),
            handled_by_admin_id: v.handled_by_admin_id,
            handled_by_name: v.handled_by_name,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ContactMessagePageDto {
    pub messages: Vec<ContactMessageDto>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
    pub can_see_addresses: bool,
}

impl From<ContactMessagePage> for ContactMessagePageDto {
    fn from(p: ContactMessagePage) -> Self {
        Self {
            messages: p.messages.into_iter().map(Into::into).collect(),
            total: p.total,
            page: p.page,
            page_size: p.page_size,
            can_see_addresses: p.can_see_addresses,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ContactHandledRequestDto {
    pub store_id: Uuid,
    pub handled: bool,
}

/// List the contact messages of a store; addresses are masked without the customer-data
/// permission.
#[utoipa::path(
    get, path = "/api/admin/v1/contact-messages", operation_id = "listAdminContactMessages", tag = "admin",
    params(AdminContactMessagesQuery),
    responses(
        (status = 200, description = "Contact messages, newest first", body = ContactMessagePageDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_contact_messages(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminQuery(query): AdminQuery<AdminContactMessagesQuery>,
) -> Result<Json<ContactMessagePageDto>, ApiError> {
    let path = "/api/admin/v1/contact-messages";
    let role = auth.session.admin.role_code.as_str();
    if !can_view_contact_messages(role) {
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: "role cannot read contact messages".to_owned(),
        })
        .with_instance(path));
    }
    let page = list_contact_messages(
        &state.db,
        query.store_id,
        role,
        query.page.unwrap_or(1),
        query.handled,
        query.q.as_deref(),
    )
    .await
    .map_err(instance(path))?;
    Ok(Json(page.into()))
}

/// Mark a contact message handled or undo it (logged with the actor).
#[utoipa::path(
    post, path = "/api/admin/v1/contact-messages/{id}/handled", operation_id = "markAdminContactMessageHandled", tag = "admin",
    params(("id" = Uuid, Path, description = "Contact message id")),
    request_body = ContactHandledRequestDto,
    responses(
        (status = 200, description = "Updated message", body = ContactMessageDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "urn:gelyan:error:insufficient_role, or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Message not found", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_contact_message_handled(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<ContactHandledRequestDto>,
) -> Result<Json<ContactMessageDto>, ApiError> {
    let path = format!("/api/admin/v1/contact-messages/{id}/handled");
    let role = auth.session.admin.role_code.as_str();
    if !can_handle_contact_messages(role) {
        return Err(ApiError::from(GelyanError::ForbiddenCode {
            code: "insufficient_role".to_owned(),
            message: "role cannot manage contact messages".to_owned(),
        })
        .with_instance(&path));
    }
    let view = mark_contact_message_handled(
        &state.db,
        body.store_id,
        id,
        body.handled,
        auth.session.admin.id,
        role,
    )
    .await
    .map_err(instance(&path))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        message_id = %id,
        handled = body.handled,
        "admin updated a contact message"
    );
    Ok(Json(view.into()))
}

/// Keep the key list available to the OpenAPI tests and the Admin without presenting the
/// system page editor for the terms page.
#[must_use]
pub fn terms_page_key() -> &'static str {
    SystemPageKey::TermsOfSale.as_str()
}
