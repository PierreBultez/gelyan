//! OpenAPI 3.1 (`utoipa` 6) DTOs for Sprint 3 Catalog, Pricing/Omnibus, Categories,
//! Media, and Storefront Search endpoints.
//!
//! All monetary amounts remain strictly JSON strings (`Money` / `String`), never JSON numbers.

use std::collections::BTreeMap;

use gelyan_core::{
    AdminInheritedGpsrView, AdminProductActivePromotion, AdminProductDetail,
    AdminProductStockState, AdminProductSummary, AdminProductVariantSummaryView, AdminProductView,
    AdminProductViewCounts, AdminVariantAxisView, AttachableVariantCandidateView,
    AttributeDefinitionView, AttributeOptionView, AttributeSetItemView, AttributeSetView,
    CategoryDetailView, CategoryTreeNode, CategoryTreeResponse, GenerateVariantsOutput,
    OmnibusReferenceView, PriceHistoryView, ProductCategoryLinkView, ProductChannelView,
    ProductCompletenessIssue, ProductInventoryView, ProductMediaView, ProductPriceView,
    ProductPromotionView, ProductTranslationView, StorefrontBreadcrumb, StorefrontCategoryDetail,
    TaxClassView, UnitPriceDisplay,
};
use gelyan_ext::SearchDocument;
use gelyan_types::{CurrencyCode, Money};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::dto::{StorefrontProductCardSwatchesDto, StorefrontProductSummaryDto, format_rfc3339};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProductTypeDto {
    Simple,
    Virtual,
    Configurable,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VariantProductTypeDto {
    Simple,
    Virtual,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProductStatusDto {
    Draft,
    Active,
    Archived,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GeneratedVariantStatusDto {
    Draft,
    Active,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProductVisibilityDto {
    CatalogSearch,
    Catalog,
    Search,
    NotVisible,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SwatchDisplayModeDto {
    Dropdown,
    TextSwatch,
    VisualSwatch,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OptionSwatchTypeDto {
    Text,
    Color,
    Image,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum GallerySwitchStrategyDto {
    Replace,
    Prepend,
}

// ============================================================================
// Shared Omnibus, Unit Price, Media & Search DTOs
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct OmnibusReferenceDto {
    pub is_on_sale: bool,
    pub current_price: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub current_price_display: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_price: Option<Money>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "100,00\u{202F}€")]
    pub reference_price_display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promo_chain_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_start: Option<String>,
    pub show_discount_badge: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discount_percent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compliance_warning: Option<String>,
}

impl From<OmnibusReferenceView> for OmnibusReferenceDto {
    fn from(v: OmnibusReferenceView) -> Self {
        Self {
            is_on_sale: v.is_on_sale,
            current_price: v.current_price,
            current_price_display: v.current_price_display,
            reference_price: v.reference_price,
            reference_price_display: v.reference_price_display,
            promo_chain_start: v.promo_chain_start.map(format_rfc3339),
            window_start: v.window_start.map(format_rfc3339),
            show_discount_badge: v.show_discount_badge,
            discount_percent: v.discount_percent,
            compliance_warning: v.compliance_warning,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UnitPriceDisplayDto {
    pub unit_price: Money,
    #[schema(example = "29,80\u{202F}€ / l")]
    pub unit_price_display: String,
    pub reference_unit: String,
}

impl From<UnitPriceDisplay> for UnitPriceDisplayDto {
    fn from(v: UnitPriceDisplay) -> Self {
        Self {
            unit_price: v.unit_price,
            unit_price_display: v.unit_price_display,
            reference_unit: v.reference_unit,
        }
    }
}

/// One responsive encoding of a product image (`m21`): build `<source srcset>` / `srcset`
/// candidates per `format` from `url` + `width`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProductMediaVariantDto {
    /// `webp` or `avif`.
    #[schema(example = "avif")]
    pub format: String,
    #[schema(example = 800)]
    pub width: i32,
    #[schema(example = 1000)]
    pub height: i32,
    #[schema(
        example = "/media/products/0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b99/0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8c00-800w.avif"
    )]
    pub url: String,
}

impl From<gelyan_ext::MediaImageVariant> for ProductMediaVariantDto {
    fn from(v: gelyan_ext::MediaImageVariant) -> Self {
        Self {
            format: v.format,
            width: v.width,
            height: v.height,
            url: v.url,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProductMediaDto {
    pub id: Uuid,
    pub product_id: Uuid,
    pub storage_key: String,
    pub url: String,
    pub mime_type: String,
    #[schema(value_type = Object)]
    pub alt_i18n: serde_json::Value,
    pub role: String,
    pub position: i32,
    pub created_at: String,
    /// Primary image pixel width (absent for media uploaded before responsive variants).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i32>,
    /// Primary image pixel height (absent for media uploaded before responsive variants).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i32>,
    /// Responsive WebP + AVIF candidates (empty for legacy media: fall back to `url`).
    #[serde(default)]
    pub variants: Vec<ProductMediaVariantDto>,
}

impl From<ProductMediaView> for ProductMediaDto {
    fn from(v: ProductMediaView) -> Self {
        Self {
            id: v.id,
            product_id: v.product_id,
            storage_key: v.storage_key,
            url: v.url,
            mime_type: v.mime_type,
            alt_i18n: v.alt_i18n,
            role: v.role,
            position: v.position,
            created_at: format_rfc3339(v.created_at),
            width: v.width,
            height: v.height,
            variants: v.variants.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontCategoryDetailDto {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub canonical_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_description: Option<String>,
    /// Active ancestor categories, root first (the category itself excluded).
    pub breadcrumbs: Vec<StorefrontBreadcrumbDto>,
    /// Products of page `page` (at most `page_size`).
    pub products: Vec<StorefrontProductSummaryDto>,
    /// Visible products in the whole category subtree (every page).
    pub total_products: i64,
    /// 1-based page number (`/resolve?path=…&page=N`).
    pub page: u32,
    pub page_size: u32,
}

/// One ancestor category (breadcrumb trail and JSON-LD `BreadcrumbList`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontBreadcrumbDto {
    pub name: String,
    /// Canonical category path, without the `/c/` page prefix.
    pub path: String,
}

impl From<StorefrontBreadcrumb> for StorefrontBreadcrumbDto {
    fn from(v: StorefrontBreadcrumb) -> Self {
        Self {
            name: v.name,
            path: v.path,
        }
    }
}

impl From<StorefrontCategoryDetail> for StorefrontCategoryDetailDto {
    fn from(v: StorefrontCategoryDetail) -> Self {
        Self {
            id: v.id,
            name: v.name,
            slug: v.slug,
            canonical_path: v.canonical_path,
            description: v.description,
            meta_title: v.meta_title,
            meta_description: v.meta_description,
            breadcrumbs: v.breadcrumbs.into_iter().map(Into::into).collect(),
            products: v.products.into_iter().map(Into::into).collect(),
            total_products: v.total_products,
            page: v.page,
            page_size: v.page_size,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontSearchHitDto {
    pub product_id: Uuid,
    pub sku: String,
    #[schema(value_type = ProductTypeDto)]
    pub product_type: String,
    pub name: String,
    pub slug: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
    /// Integer minor units for deterministic range filtering and sorting.
    pub price_minor: i64,
    /// Locale-formatted server-side display price (e.g. `79,90\u{202F}€`).
    #[schema(example = "79,90\u{202F}€")]
    pub price_display: String,
    /// Price per litre, kilogram or metre of the offer that supplies `price_display`. Absent for
    /// products sold by the piece or the pair, and until the store index has been rebuilt after
    /// the upgrade that added it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "22,00\u{202F}€ / l")]
    pub unit_price_display: Option<String>,
    pub has_price_range: bool,
    pub currency: String,
    pub in_stock: bool,
    pub category_ids: Vec<Uuid>,
    pub category_names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    /// Responsive WebP + AVIF candidates of `image_url` (empty for legacy media / documents).
    #[serde(default)]
    pub image_variants: Vec<ProductMediaVariantDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_swatches: Option<StorefrontProductCardSwatchesDto>,
    #[schema(value_type = Object)]
    pub attributes: serde_json::Value,
}

impl From<SearchDocument> for StorefrontSearchHitDto {
    fn from(v: SearchDocument) -> Self {
        let list_swatches = v
            .list_swatches
            .and_then(|val| {
                serde_json::from_value::<gelyan_core::StorefrontProductCardSwatches>(val).ok()
            })
            .map(Into::into);
        Self {
            product_id: v.product_id,
            sku: v.sku,
            product_type: v.product_type,
            name: v.name,
            path: if v.path.is_empty() {
                v.slug.clone()
            } else {
                v.path
            },
            slug: v.slug,
            short_description: v.short_description,
            price_minor: v.price_minor,
            price_display: v.price_display,
            unit_price_display: v.unit_price_display,
            has_price_range: v.has_price_range,
            currency: v.currency,
            in_stock: v.in_stock,
            category_ids: v.category_ids,
            category_names: v.category_names,
            image_url: v.image_url,
            image_variants: v.image_variants.into_iter().map(Into::into).collect(),
            list_swatches,
            attributes: v.attributes,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct StorefrontSearchResponseDto {
    /// Normalized search terms.
    pub query: String,
    /// Instant (header) search hits: filled only when `limit` or `offset` is set.
    pub hits: Vec<StorefrontSearchHitDto>,
    pub estimated_total_hits: usize,
    /// Search page listing (`items`, `total`, `facets`, …).
    #[serde(flatten)]
    pub listing: crate::listing::StorefrontListingDto,
}

// ============================================================================
// Admin Tax Classes & Hybrid Attributes DTOs
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminTaxClassDto {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub class_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vat_category_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exemption_mention: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exemption_reason_code: Option<String>,
    /// Number of non-archived products currently assigned to this tax class.
    #[schema(example = 14)]
    pub product_count: i64,
}

impl From<TaxClassView> for AdminTaxClassDto {
    fn from(v: TaxClassView) -> Self {
        Self {
            id: v.id,
            code: v.code,
            name: v.name,
            class_type: v.class_type,
            vat_category_code: v.vat_category_code,
            exemption_mention: v.exemption_mention,
            exemption_reason_code: v.exemption_reason_code,
            product_count: v.product_count,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminTaxClassesResponseDto {
    pub items: Vec<AdminTaxClassDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAttributeOptionDto {
    pub id: Uuid,
    pub attribute_id: Uuid,
    pub code: String,
    #[schema(value_type = Object)]
    pub label_i18n: serde_json::Value,
    #[schema(value_type = OptionSwatchTypeDto)]
    pub swatch_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swatch_value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swatch_image_url: Option<String>,
    #[serde(default)]
    pub swatch_image_variants: Vec<ProductMediaVariantDto>,
    pub sort_order: i32,
}

impl From<AttributeOptionView> for AdminAttributeOptionDto {
    fn from(v: AttributeOptionView) -> Self {
        Self {
            id: v.id,
            attribute_id: v.attribute_id,
            code: v.code,
            label_i18n: v.label_i18n,
            swatch_type: v.swatch_type,
            swatch_value: v.swatch_value,
            swatch_image_url: v.swatch_image_url,
            swatch_image_variants: v
                .swatch_image_variants
                .into_iter()
                .map(Into::into)
                .collect(),
            sort_order: v.sort_order,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAttributeDefinitionDto {
    /// Product usage count, supplied by the list endpoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_count: Option<i64>,
    pub id: Uuid,
    pub code: String,
    #[schema(value_type = Object)]
    pub label_i18n: serde_json::Value,
    pub data_type: String,
    pub is_translatable: bool,
    /// Filter on category pages.
    pub is_filterable: bool,
    /// Filter on the search page (P1.4f).
    pub is_filterable_in_search: bool,
    /// Filter panel position (ascending).
    pub facet_position: i32,
    pub is_searchable: bool,
    pub is_variant_axis: bool,
    pub is_required: bool,
    #[schema(value_type = SwatchDisplayModeDto)]
    pub display_mode: String,
    pub update_preview_image: bool,
    pub use_product_image_for_swatch: bool,
    pub show_in_product_list: bool,
    pub sort_order: i32,
    pub created_at: String,
    pub options: Vec<AdminAttributeOptionDto>,
}

impl From<AttributeDefinitionView> for AdminAttributeDefinitionDto {
    fn from(v: AttributeDefinitionView) -> Self {
        Self {
            product_count: None,
            id: v.id,
            code: v.code,
            label_i18n: v.label_i18n,
            data_type: v.data_type,
            is_translatable: v.is_translatable,
            is_filterable: v.is_filterable,
            is_filterable_in_search: v.is_filterable_in_search,
            facet_position: v.facet_position,
            is_searchable: v.is_searchable,
            is_variant_axis: v.is_variant_axis,
            is_required: v.is_required,
            display_mode: v.display_mode,
            update_preview_image: v.update_preview_image,
            use_product_image_for_swatch: v.use_product_image_for_swatch,
            show_in_product_list: v.show_in_product_list,
            sort_order: v.sort_order,
            created_at: format_rfc3339(v.created_at),
            options: v.options.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAttributeListResponseDto {
    pub items: Vec<AdminAttributeDefinitionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminAttributeRequestDto {
    pub code: String,
    #[schema(value_type = Object)]
    pub label_i18n: serde_json::Value,
    pub data_type: String,
    #[serde(default)]
    pub is_translatable: bool,
    #[serde(default)]
    pub is_filterable: bool,
    #[serde(default)]
    pub is_searchable: bool,
    #[serde(default)]
    pub is_variant_axis: bool,
    #[serde(default)]
    pub is_required: bool,
    #[serde(default)]
    #[schema(value_type = Option<SwatchDisplayModeDto>)]
    pub display_mode: Option<String>,
    #[serde(default)]
    pub update_preview_image: bool,
    #[serde(default)]
    pub use_product_image_for_swatch: bool,
    #[serde(default)]
    pub show_in_product_list: bool,
    #[serde(default)]
    pub sort_order: i32,
    /// Filter on the search page (P1.4f). Absent: same as `is_filterable`. Select, multiselect
    /// and boolean attributes only.
    #[serde(default)]
    pub is_filterable_in_search: Option<bool>,
    /// Filter panel position (0..=10000, ascending). Absent: `sort_order` clamped.
    #[serde(default)]
    pub facet_position: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateAdminAttributeRequestDto {
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub label_i18n: Option<serde_json::Value>,
    #[serde(default)]
    pub is_filterable: Option<bool>,
    #[serde(default)]
    pub is_searchable: Option<bool>,
    #[serde(default)]
    pub is_variant_axis: Option<bool>,
    #[serde(default)]
    pub is_required: Option<bool>,
    #[serde(default)]
    #[schema(value_type = Option<SwatchDisplayModeDto>)]
    pub display_mode: Option<String>,
    #[serde(default)]
    pub update_preview_image: Option<bool>,
    #[serde(default)]
    pub use_product_image_for_swatch: Option<bool>,
    #[serde(default)]
    pub show_in_product_list: Option<bool>,
    #[serde(default)]
    pub sort_order: Option<i32>,
    /// Filter on the search page (P1.4f; select, multiselect and boolean attributes only).
    #[serde(default)]
    pub is_filterable_in_search: Option<bool>,
    /// Filter panel position (0..=10000, ascending).
    #[serde(default)]
    pub facet_position: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminAttributeOptionRequestDto {
    pub code: String,
    #[schema(value_type = Object)]
    pub label_i18n: serde_json::Value,
    #[serde(default = "default_swatch_type")]
    #[schema(value_type = OptionSwatchTypeDto)]
    pub swatch_type: String,
    #[serde(default)]
    pub swatch_value: Option<String>,
    #[serde(default)]
    pub sort_order: i32,
}

fn default_swatch_type() -> String {
    "text".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateAdminAttributeOptionRequestDto {
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub label_i18n: Option<serde_json::Value>,
    #[serde(default)]
    #[schema(value_type = Option<OptionSwatchTypeDto>)]
    pub swatch_type: Option<String>,
    #[serde(default)]
    pub swatch_value: Option<String>,
    #[serde(default)]
    pub clear_swatch_value: bool,
    #[serde(default)]
    pub sort_order: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAttributeSetItemDto {
    pub attribute_id: Uuid,
    pub attribute_code: String,
    pub group_name: String,
    pub sort_order: i32,
    pub attribute: AdminAttributeDefinitionDto,
}

impl From<AttributeSetItemView> for AdminAttributeSetItemDto {
    fn from(v: AttributeSetItemView) -> Self {
        Self {
            attribute_id: v.attribute_id,
            attribute_code: v.attribute_code,
            group_name: v.group_name,
            sort_order: v.sort_order,
            attribute: v.attribute.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAttributeSetDto {
    /// Product usage count, supplied by the list endpoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_count: Option<i64>,
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub created_at: String,
    pub items: Vec<AdminAttributeSetItemDto>,
}

impl From<AttributeSetView> for AdminAttributeSetDto {
    fn from(v: AttributeSetView) -> Self {
        Self {
            product_count: None,
            id: v.id,
            code: v.code,
            name: v.name,
            created_at: format_rfc3339(v.created_at),
            items: v.items.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAttributeSetListResponseDto {
    pub items: Vec<AdminAttributeSetDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAttributeSetItemInputDto {
    pub attribute_id: Uuid,
    #[serde(default = "default_group_name")]
    pub group_name: String,
    #[serde(default)]
    pub sort_order: i32,
}

fn default_group_name() -> String {
    "general".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminAttributeSetRequestDto {
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub items: Vec<AdminAttributeSetItemInputDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateAdminAttributeSetRequestDto {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub items: Option<Vec<AdminAttributeSetItemInputDto>>,
}

// ============================================================================
// Admin Categories (`ltree`) DTOs
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCategoryTreeNodeDto {
    pub id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Uuid>,
    pub ltree_path: String,
    pub depth: i32,
    pub position: i32,
    pub is_active: bool,
    pub include_in_menu: bool,
    pub is_store_root: bool,
    pub name: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_description: Option<String>,
    pub product_count: i64,
    /// Optional image of the category (home page tile).
    pub image: Option<crate::store_home::StoredImageDto>,
    #[schema(no_recursion)]
    pub children: Vec<AdminCategoryTreeNodeDto>,
}

impl From<CategoryTreeNode> for AdminCategoryTreeNodeDto {
    fn from(v: CategoryTreeNode) -> Self {
        Self {
            id: v.id,
            parent_id: v.parent_id,
            ltree_path: v.ltree_path,
            depth: v.depth,
            position: v.position,
            is_active: v.is_active,
            include_in_menu: v.include_in_menu,
            is_store_root: v.is_store_root,
            name: v.name,
            slug: v.slug,
            canonical_path: v.canonical_path,
            description: v.description,
            meta_title: v.meta_title,
            meta_description: v.meta_description,
            product_count: v.product_count,
            image: v.image.map(Into::into),
            children: v.children.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCategoryTreeResponseDto {
    pub store_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_category_id: Option<Uuid>,
    pub roots: Vec<AdminCategoryTreeNodeDto>,
}

impl From<CategoryTreeResponse> for AdminCategoryTreeResponseDto {
    fn from(v: CategoryTreeResponse) -> Self {
        Self {
            store_id: v.store_id,
            root_category_id: v.root_category_id,
            roots: v.roots.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminCategoryDetailDto {
    pub id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Uuid>,
    pub ltree_path: String,
    pub position: i32,
    pub is_active: bool,
    pub include_in_menu: bool,
    pub store_id: Uuid,
    pub name: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub redirects_generated: usize,
}

impl From<CategoryDetailView> for AdminCategoryDetailDto {
    fn from(v: CategoryDetailView) -> Self {
        Self {
            id: v.id,
            parent_id: v.parent_id,
            ltree_path: v.ltree_path,
            position: v.position,
            is_active: v.is_active,
            include_in_menu: v.include_in_menu,
            store_id: v.store_id,
            name: v.name,
            slug: v.slug,
            canonical_path: v.canonical_path,
            description: v.description,
            meta_title: v.meta_title,
            meta_description: v.meta_description,
            created_at: format_rfc3339(v.created_at),
            updated_at: format_rfc3339(v.updated_at),
            redirects_generated: v.redirects_generated,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminCategoryRequestDto {
    pub store_id: Uuid,
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    #[serde(default)]
    pub position: Option<i32>,
    #[serde(default = "default_true")]
    pub is_active: bool,
    #[serde(default = "default_true")]
    pub include_in_menu: bool,
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub meta_title: Option<String>,
    #[serde(default)]
    pub meta_description: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateAdminCategoryRequestDto {
    pub store_id: Uuid,
    #[serde(default)]
    pub position: Option<i32>,
    #[serde(default)]
    pub is_active: Option<bool>,
    #[serde(default)]
    pub include_in_menu: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub clear_description: bool,
    #[serde(default)]
    pub meta_title: Option<String>,
    #[serde(default)]
    pub clear_meta_title: bool,
    #[serde(default)]
    pub meta_description: Option<String>,
    #[serde(default)]
    pub clear_meta_description: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MoveAdminCategoryRequestDto {
    pub store_id: Uuid,
    pub new_parent_id: Uuid,
    #[serde(default)]
    pub new_position: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SetStoreRootCategoryRequestDto {
    pub root_category_id: Uuid,
}

// ============================================================================
// Admin Products, Prices, Promotions & Media DTOs
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductChannelDto {
    pub channel_id: Uuid,
    pub channel_code: String,
    pub channel_name: String,
    pub is_enabled: bool,
}

impl From<ProductChannelView> for AdminProductChannelDto {
    fn from(v: ProductChannelView) -> Self {
        Self {
            channel_id: v.channel_id,
            channel_code: v.channel_code,
            channel_name: v.channel_name,
            is_enabled: v.is_enabled,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductTranslationDto {
    pub store_id: Uuid,
    pub store_code: String,
    pub name: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_description: Option<String>,
    #[schema(value_type = Object)]
    pub attributes_i18n: serde_json::Value,
}

impl From<ProductTranslationView> for AdminProductTranslationDto {
    fn from(v: ProductTranslationView) -> Self {
        Self {
            store_id: v.store_id,
            store_code: v.store_code,
            name: v.name,
            slug: v.slug,
            short_description: v.short_description,
            description: v.description,
            meta_title: v.meta_title,
            meta_description: v.meta_description,
            attributes_i18n: v.attributes_i18n,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductCategoryLinkDto {
    pub category_id: Uuid,
    pub position: i32,
}

impl From<ProductCategoryLinkView> for AdminProductCategoryLinkDto {
    fn from(v: ProductCategoryLinkView) -> Self {
        Self {
            category_id: v.category_id,
            position: v.position,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductInventoryDto {
    pub source_code: String,
    pub quantity: String,
    pub reserved_qty: String,
    pub available_qty: String,
    pub manage_stock: bool,
    pub allow_backorder: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_stock_threshold: Option<String>,
}

impl From<ProductInventoryView> for AdminProductInventoryDto {
    fn from(v: ProductInventoryView) -> Self {
        Self {
            source_code: v.source_code,
            quantity: v.quantity,
            reserved_qty: v.reserved_qty,
            available_qty: v.available_qty,
            manage_stock: v.manage_stock,
            allow_backorder: v.allow_backorder,
            low_stock_threshold: v.low_stock_threshold,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductPriceDto {
    pub id: Uuid,
    pub product_id: Uuid,
    pub channel_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer_group_id: Option<Uuid>,
    pub min_qty: String,
    pub currency_code: CurrencyCode,
    pub tax_included: bool,
    pub price: Money,
    #[schema(example = "74,90\u{202F}€")]
    pub price_display: String,
    /// Server-formatted discount from the matching base price (`min_qty = 1`) when `min_qty > 1`
    /// (e.g. `"-6,3\u{202F}%"`). Active tiers use the current base price. Planned and historical
    /// tiers use the base price at their start date.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "-6,3\u{202F}%")]
    pub discount_display: Option<String>,
    pub valid_from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    pub updated_at: String,
}

impl From<ProductPriceView> for AdminProductPriceDto {
    fn from(v: ProductPriceView) -> Self {
        Self {
            id: v.id,
            product_id: v.product_id,
            channel_id: v.channel_id,
            customer_group_id: v.customer_group_id,
            min_qty: v.min_qty,
            currency_code: v.currency_code,
            tax_included: v.tax_included,
            price: v.price,
            price_display: v.price_display,
            discount_display: v.discount_display,
            valid_from: format_rfc3339(v.valid_from),
            valid_to: v.valid_to.map(format_rfc3339),
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductPromotionDto {
    pub id: Uuid,
    pub product_id: Uuid,
    pub channel_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer_group_id: Option<Uuid>,
    pub currency_code: CurrencyCode,
    pub tax_included: bool,
    pub promotional_price: Money,
    pub promotional_price_display: String,
    pub valid_from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    pub created_at: String,
}

impl From<ProductPromotionView> for AdminProductPromotionDto {
    fn from(v: ProductPromotionView) -> Self {
        Self {
            id: v.id,
            product_id: v.product_id,
            channel_id: v.channel_id,
            customer_group_id: v.customer_group_id,
            currency_code: v.currency_code,
            tax_included: v.tax_included,
            promotional_price: v.promotional_price,
            promotional_price_display: v.promotional_price_display,
            valid_from: format_rfc3339(v.valid_from),
            valid_to: v.valid_to.map(format_rfc3339),
            created_at: format_rfc3339(v.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminPriceHistoryDto {
    pub id: Uuid,
    pub product_id: Uuid,
    pub channel_id: Uuid,
    pub currency_code: CurrencyCode,
    pub tax_included: bool,
    pub effective_price: Money,
    pub effective_price_display: String,
    pub recorded_at: String,
}

impl From<PriceHistoryView> for AdminPriceHistoryDto {
    fn from(v: PriceHistoryView) -> Self {
        Self {
            id: v.id,
            product_id: v.product_id,
            channel_id: v.channel_id,
            currency_code: v.currency_code,
            tax_included: v.tax_included,
            effective_price: v.effective_price,
            effective_price_display: v.effective_price_display,
            recorded_at: format_rfc3339(v.recorded_at),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProductCompletenessIssueDto {
    MissingImage,
    MissingGpsrManufacturer,
    MissingCategory,
    MissingRequiredAttribute,
    MissingActiveVariants,
}

impl From<ProductCompletenessIssue> for ProductCompletenessIssueDto {
    fn from(v: ProductCompletenessIssue) -> Self {
        match v {
            ProductCompletenessIssue::MissingImage => Self::MissingImage,
            ProductCompletenessIssue::MissingGpsrManufacturer => Self::MissingGpsrManufacturer,
            ProductCompletenessIssue::MissingCategory => Self::MissingCategory,
            ProductCompletenessIssue::MissingRequiredAttribute => Self::MissingRequiredAttribute,
            ProductCompletenessIssue::MissingActiveVariants => Self::MissingActiveVariants,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductActivePromotionDto {
    #[schema(example = "69,90\u{202F}€")]
    pub price_display: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "79,90\u{202F}€")]
    pub reference_price_display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compliance_warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub ends_at: Option<String>,
}

impl From<AdminProductActivePromotion> for AdminProductActivePromotionDto {
    fn from(v: AdminProductActivePromotion) -> Self {
        Self {
            price_display: v.price_display,
            reference_price_display: v.reference_price_display,
            compliance_warning: v.compliance_warning,
            ends_at: v.ends_at.map(format_rfc3339),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdminProductStockStateDto {
    In,
    Low,
    Out,
}

impl From<AdminProductStockStateDto> for AdminProductStockState {
    fn from(v: AdminProductStockStateDto) -> Self {
        match v {
            AdminProductStockStateDto::In => Self::In,
            AdminProductStockStateDto::Low => Self::Low,
            AdminProductStockStateDto::Out => Self::Out,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdminProductViewDto {
    All,
    Active,
    Draft,
    Archived,
    NeedsCompletion,
}

impl From<AdminProductViewDto> for AdminProductView {
    fn from(v: AdminProductViewDto) -> Self {
        match v {
            AdminProductViewDto::All => Self::All,
            AdminProductViewDto::Active => Self::Active,
            AdminProductViewDto::Draft => Self::Draft,
            AdminProductViewDto::Archived => Self::Archived,
            AdminProductViewDto::NeedsCompletion => Self::NeedsCompletion,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductViewCountsDto {
    #[schema(example = 24)]
    pub all: i64,
    #[schema(example = 18)]
    pub active: i64,
    #[schema(example = 4)]
    pub draft: i64,
    #[schema(example = 2)]
    pub archived: i64,
    #[schema(example = 3)]
    pub needs_completion: i64,
}

impl From<AdminProductViewCounts> for AdminProductViewCountsDto {
    fn from(v: AdminProductViewCounts) -> Self {
        Self {
            all: v.all,
            active: v.active,
            draft: v.draft,
            archived: v.archived,
            needs_completion: v.needs_completion,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductSummaryDto {
    pub id: Uuid,
    #[schema(example = "HOODIE-ESS-NOIR")]
    pub sku: String,
    #[schema(value_type = ProductTypeDto)]
    pub product_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_name: Option<String>,
    pub variant_count: i64,
    pub active_variant_count: i64,
    pub has_price_range: bool,
    #[schema(example = "active")]
    #[schema(value_type = ProductStatusDto)]
    pub status: String,
    #[schema(value_type = ProductVisibilityDto)]
    pub visibility: String,
    #[schema(example = "Hoodie Essentiel Kopang — Noir")]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "/media/products/hoodie-noir.webp")]
    pub thumbnail_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "Sweats & Hoodies")]
    pub primary_category_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "79,90\u{202F}€")]
    pub price_display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "EUR")]
    pub currency_code: Option<String>,
    /// Whether the stored catalog price includes VAT.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_tax_included: Option<bool>,
    pub is_on_sale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_promotion: Option<AdminProductActivePromotionDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "19,80\u{202F}€ / kg")]
    pub unit_price_display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "12")]
    pub available_qty: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "5")]
    pub low_stock_threshold: Option<String>,
    pub is_low_stock: bool,
    pub manage_stock: bool,
    pub completeness_issues: Vec<ProductCompletenessIssueDto>,
    pub can_delete: bool,
    pub updated_at: String,
}

impl From<AdminProductSummary> for AdminProductSummaryDto {
    fn from(v: AdminProductSummary) -> Self {
        Self {
            id: v.id,
            sku: v.sku,
            product_type: v.product_type,
            parent_id: v.parent_id,
            parent_name: v.parent_name,
            variant_count: v.variant_count,
            active_variant_count: v.active_variant_count,
            has_price_range: v.has_price_range,
            status: v.status,
            visibility: v.visibility,
            name: v.name,
            slug: v.slug,
            thumbnail_url: v.thumbnail_url,
            primary_category_name: v.primary_category_name,
            price_display: v.price_display,
            currency_code: v.currency_code,
            price_tax_included: v.price_tax_included,
            is_on_sale: v.is_on_sale,
            active_promotion: v.active_promotion.map(Into::into),
            unit_price_display: v.unit_price_display,
            available_qty: v.available_qty,
            low_stock_threshold: v.low_stock_threshold,
            is_low_stock: v.is_low_stock,
            manage_stock: v.manage_stock,
            completeness_issues: v.completeness_issues.into_iter().map(Into::into).collect(),
            can_delete: v.can_delete,
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductListResponseDto {
    pub items: Vec<AdminProductSummaryDto>,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminVariantAxisDto {
    pub attribute_id: Uuid,
    pub attribute_code: String,
    #[schema(value_type = Object)]
    pub label_i18n: serde_json::Value,
    #[schema(value_type = SwatchDisplayModeDto)]
    pub display_mode: String,
    pub position: i32,
}

impl From<AdminVariantAxisView> for AdminVariantAxisDto {
    fn from(v: AdminVariantAxisView) -> Self {
        Self {
            attribute_id: v.attribute_id,
            attribute_code: v.attribute_code,
            label_i18n: v.label_i18n,
            display_mode: v.display_mode,
            position: v.position,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductVariantSummaryDto {
    pub id: Uuid,
    pub sku: String,
    #[schema(value_type = ProductTypeDto)]
    pub product_type: String,
    pub name: String,
    #[schema(value_type = ProductStatusDto)]
    pub status: String,
    #[schema(value_type = ProductVisibilityDto)]
    pub visibility: String,
    pub option_values: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_display: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency_code: Option<String>,
    pub is_on_sale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_qty: Option<String>,
    pub manage_stock: bool,
    pub in_stock: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight_grams: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
}

impl From<AdminProductVariantSummaryView> for AdminProductVariantSummaryDto {
    fn from(v: AdminProductVariantSummaryView) -> Self {
        Self {
            id: v.id,
            sku: v.sku,
            product_type: v.product_type,
            name: v.name,
            status: v.status,
            visibility: v.visibility,
            option_values: v.option_values,
            price_display: v.price_display,
            currency_code: v.currency_code,
            is_on_sale: v.is_on_sale,
            available_qty: v.available_qty,
            manage_stock: v.manage_stock,
            in_stock: v.in_stock,
            weight_grams: v.weight_grams,
            thumbnail_url: v.thumbnail_url,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminInheritedGpsrDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub gpsr_manufacturer: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub gpsr_eu_responsible: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub gpsr_safety_warnings_i18n: Option<serde_json::Value>,
    pub is_withdrawal_excluded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdrawal_exclusion_reason: Option<String>,
}

impl From<AdminInheritedGpsrView> for AdminInheritedGpsrDto {
    fn from(v: AdminInheritedGpsrView) -> Self {
        Self {
            gpsr_manufacturer: v.gpsr_manufacturer,
            gpsr_eu_responsible: v.gpsr_eu_responsible,
            gpsr_safety_warnings_i18n: v.gpsr_safety_warnings_i18n,
            is_withdrawal_excluded: v.is_withdrawal_excluded,
            withdrawal_exclusion_reason: v.withdrawal_exclusion_reason,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductDetailDto {
    pub id: Uuid,
    pub sku: String,
    #[schema(value_type = ProductTypeDto)]
    pub product_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_sku: Option<String>,
    #[serde(default)]
    pub variant_axes: Vec<AdminVariantAxisDto>,
    #[serde(default)]
    pub variants: Vec<AdminProductVariantSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherited_gpsr: Option<AdminInheritedGpsrDto>,
    pub attribute_set_id: Uuid,
    pub tax_class_id: Uuid,
    #[schema(value_type = ProductStatusDto)]
    pub status: String,
    #[schema(value_type = ProductVisibilityDto)]
    pub visibility: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight_grams: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_measure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_quantity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_price: Option<UnitPriceDisplayDto>,
    #[serde(default)]
    pub rapidly_perishable: bool,
    pub is_withdrawal_excluded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdrawal_exclusion_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub gpsr_manufacturer: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub gpsr_eu_responsible: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub gpsr_safety_warnings_i18n: Option<serde_json::Value>,
    #[schema(value_type = Object)]
    pub attributes: serde_json::Value,
    pub channels: Vec<AdminProductChannelDto>,
    pub translations: Vec<AdminProductTranslationDto>,
    pub categories: Vec<AdminProductCategoryLinkDto>,
    pub inventory: AdminProductInventoryDto,
    pub prices: Vec<AdminProductPriceDto>,
    pub promotions: Vec<AdminProductPromotionDto>,
    pub price_history: Vec<AdminPriceHistoryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omnibus: Option<OmnibusReferenceDto>,
    /// Lowest effective selling price observed over the last 30 days (server-formatted `fr-FR`,
    /// always populated when a base price exists, even outside an active promotion).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "79,90\u{202F}€")]
    pub lowest_price_30d_display: Option<String>,
    pub completeness_issues: Vec<ProductCompletenessIssueDto>,
    pub media: Vec<ProductMediaDto>,
    pub can_delete: bool,
    pub created_at: String,
    pub updated_at: String,
}

impl From<AdminProductDetail> for AdminProductDetailDto {
    fn from(v: AdminProductDetail) -> Self {
        Self {
            id: v.id,
            sku: v.sku,
            product_type: v.product_type,
            parent_id: v.parent_id,
            parent_name: v.parent_name,
            parent_sku: v.parent_sku,
            variant_axes: v.variant_axes.into_iter().map(Into::into).collect(),
            variants: v.variants.into_iter().map(Into::into).collect(),
            inherited_gpsr: v.inherited_gpsr.map(Into::into),
            attribute_set_id: v.attribute_set_id,
            tax_class_id: v.tax_class_id,
            status: v.status,
            visibility: v.visibility,
            weight_grams: v.weight_grams,
            unit_measure: v.unit_measure,
            unit_quantity: v.unit_quantity,
            unit_price: v.unit_price.map(Into::into),
            rapidly_perishable: v.rapidly_perishable,
            is_withdrawal_excluded: v.is_withdrawal_excluded,
            withdrawal_exclusion_reason: v.withdrawal_exclusion_reason,
            gpsr_manufacturer: v.gpsr_manufacturer,
            gpsr_eu_responsible: v.gpsr_eu_responsible,
            gpsr_safety_warnings_i18n: v.gpsr_safety_warnings_i18n,
            attributes: v.attributes,
            channels: v.channels.into_iter().map(Into::into).collect(),
            translations: v.translations.into_iter().map(Into::into).collect(),
            categories: v.categories.into_iter().map(Into::into).collect(),
            inventory: v.inventory.into(),
            prices: v.prices.into_iter().map(Into::into).collect(),
            promotions: v.promotions.into_iter().map(Into::into).collect(),
            price_history: v.price_history.into_iter().map(Into::into).collect(),
            omnibus: v.omnibus.map(Into::into),
            lowest_price_30d_display: v.lowest_price_30d_display,
            completeness_issues: v.completeness_issues.into_iter().map(Into::into).collect(),
            media: v.media.into_iter().map(Into::into).collect(),
            can_delete: v.can_delete,
            created_at: format_rfc3339(v.created_at),
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductChannelInputDto {
    pub channel_id: Uuid,
    pub is_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductTranslationInputDto {
    pub store_id: Uuid,
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub short_description: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub meta_title: Option<String>,
    #[serde(default)]
    pub meta_description: Option<String>,
    #[serde(default = "empty_json_object")]
    #[schema(value_type = Object)]
    pub attributes_i18n: serde_json::Value,
}

fn empty_json_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductInventoryInputDto {
    /// Decimal string (e.g. `"25"`).
    pub quantity: String,
    #[serde(default)]
    pub manage_stock: Option<bool>,
    #[serde(default)]
    pub allow_backorder: bool,
    #[serde(default)]
    pub low_stock_threshold: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminProductPriceRequestDto {
    pub channel_id: Uuid,
    #[serde(default)]
    pub customer_group_id: Option<Uuid>,
    #[serde(default = "default_one_str")]
    pub min_qty: String,
    pub currency_code: CurrencyCode,
    #[serde(default = "default_true")]
    pub tax_included: bool,
    /// Decimal price string (e.g. `"89.90"` — never a JSON float).
    pub price: String,
    /// RFC 3339 start timestamp (defaults to `now()` when omitted). On a published product it
    /// must not be in the past (`422 period_starts_in_past`, 5-minute clock-skew tolerance).
    #[serde(default)]
    pub valid_from: Option<String>,
    /// Optional RFC 3339 end timestamp (`null` = open-ended; `'infinity'` is forbidden).
    #[serde(default)]
    pub valid_to: Option<String>,
    #[serde(default = "default_true")]
    pub close_overlapping_open: bool,
}

fn default_one_str() -> String {
    "1".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminProductPromotionRequestDto {
    pub channel_id: Uuid,
    #[serde(default)]
    pub customer_group_id: Option<Uuid>,
    pub currency_code: CurrencyCode,
    #[serde(default = "default_true")]
    pub tax_included: bool,
    /// Decimal promotional price string (e.g. `"69.90"`).
    pub promotional_price: String,
    /// RFC 3339 start timestamp (defaults to `now()` when omitted). On a published product it
    /// must not be in the past (`422 period_starts_in_past`, 5-minute clock-skew tolerance).
    #[serde(default)]
    pub valid_from: Option<String>,
    /// Optional RFC 3339 end timestamp (`null` = open-ended).
    #[serde(default)]
    pub valid_to: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminProductRequestDto {
    pub sku: String,
    /// Product type (`simple`, `virtual`, or `configurable`; defaults to `simple`).
    #[serde(default)]
    #[schema(value_type = Option<ProductTypeDto>)]
    pub product_type: Option<String>,
    pub attribute_set_id: Uuid,
    pub tax_class_id: Uuid,
    #[serde(default = "default_draft_status")]
    #[schema(value_type = ProductStatusDto)]
    pub status: String,
    #[serde(default = "default_visibility")]
    #[schema(value_type = ProductVisibilityDto)]
    pub visibility: String,
    #[serde(default)]
    pub weight_grams: Option<i32>,
    #[serde(default)]
    pub unit_measure: Option<String>,
    #[serde(default)]
    pub unit_quantity: Option<String>,
    #[serde(default)]
    pub rapidly_perishable: bool,
    #[serde(default)]
    pub is_withdrawal_excluded: bool,
    #[serde(default)]
    pub withdrawal_exclusion_reason: Option<String>,
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub gpsr_manufacturer: Option<serde_json::Value>,
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub gpsr_eu_responsible: Option<serde_json::Value>,
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub gpsr_safety_warnings_i18n: Option<serde_json::Value>,
    #[serde(default = "empty_json_object")]
    #[schema(value_type = Object)]
    pub attributes: serde_json::Value,
    #[serde(default)]
    pub channels: Vec<AdminProductChannelInputDto>,
    #[serde(default)]
    pub translations: Vec<AdminProductTranslationInputDto>,
    #[serde(default)]
    pub category_ids: Vec<Uuid>,
    #[serde(default, alias = "initial_inventory")]
    pub inventory: Option<AdminProductInventoryInputDto>,
    #[serde(default)]
    pub initial_price: Option<CreateAdminProductPriceRequestDto>,
}

fn default_draft_status() -> String {
    "draft".to_owned()
}

fn default_visibility() -> String {
    "catalog_search".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateAdminProductRequestDto {
    /// SKU can change only on a deletable, never-published draft.
    #[serde(default)]
    pub sku: Option<String>,
    #[serde(default)]
    pub attribute_set_id: Option<Uuid>,
    #[serde(default)]
    pub tax_class_id: Option<Uuid>,
    #[serde(default)]
    #[schema(value_type = Option<ProductStatusDto>)]
    pub status: Option<String>,
    #[serde(default)]
    #[schema(value_type = Option<ProductVisibilityDto>)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub weight_grams: Option<i32>,
    #[serde(default)]
    pub clear_weight_grams: bool,
    #[serde(default)]
    pub unit_measure: Option<String>,
    #[serde(default)]
    pub unit_quantity: Option<String>,
    #[serde(default)]
    pub clear_unit_pricing: bool,
    #[serde(default)]
    pub rapidly_perishable: Option<bool>,
    #[serde(default)]
    pub is_withdrawal_excluded: Option<bool>,
    #[serde(default)]
    pub withdrawal_exclusion_reason: Option<String>,
    #[serde(default)]
    pub clear_withdrawal_exclusion_reason: bool,
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub gpsr_manufacturer: Option<serde_json::Value>,
    #[serde(default)]
    pub clear_gpsr_manufacturer: bool,
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub gpsr_eu_responsible: Option<serde_json::Value>,
    #[serde(default)]
    pub clear_gpsr_eu_responsible: bool,
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub gpsr_safety_warnings_i18n: Option<serde_json::Value>,
    #[serde(default)]
    pub clear_gpsr_safety_warnings_i18n: bool,
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub attributes: Option<serde_json::Value>,
    #[serde(default)]
    pub channels: Option<Vec<AdminProductChannelInputDto>>,
    #[serde(default)]
    pub translations: Option<Vec<AdminProductTranslationInputDto>>,
    #[serde(default)]
    pub category_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    pub inventory: Option<AdminProductInventoryInputDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateAdminProductMediaRequestDto {
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub alt_i18n: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ReorderAdminProductMediaRequestDto {
    pub media_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductMediaListResponseDto {
    pub items: Vec<ProductMediaDto>,
}

#[derive(Debug, ToSchema)]
pub struct UploadAdminProductMediaFormDto {
    /// Image binary (PNG, JPEG, WebP, or GIF; automatically resized and encoded to lossy WebP).
    #[schema(format = Binary, value_type = String)]
    pub file: Vec<u8>,
    /// Optional media role (`main`, `gallery`, `thumbnail`, `swatch`).
    pub role: Option<String>,
    /// Optional JSON-encoded localized alt text object (e.g. `{"fr":"Vue face"}`).
    pub alt_i18n: Option<String>,
    /// Optional French alt text shortcut.
    pub alt_fr: Option<String>,
}

#[derive(Debug, ToSchema)]
pub struct UploadSwatchImageFormDto {
    /// Swatch texture image binary (PNG, JPEG, WebP, or GIF; center-cropped 1:1 to 64w & 128w WebP + AVIF).
    #[schema(format = Binary, value_type = String)]
    pub file: Vec<u8>,
}

// ============================================================================
// Admin Configurable Products & Variants DTOs (Spec §5.3)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminProductVariantsResponseDto {
    pub items: Vec<AdminProductVariantSummaryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminVariantAxesResponseDto {
    pub items: Vec<AdminVariantAxisDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct VariantAxisInputDto {
    pub attribute_id: Uuid,
    #[serde(default)]
    pub position: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SetProductVariantAxesRequestDto {
    pub axes: Vec<VariantAxisInputDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct GenerateVariantAxisInputDto {
    pub attribute_id: Uuid,
    #[serde(default)]
    pub position: i32,
    pub option_codes: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VariantPriceRuleDto {
    #[default]
    None,
    Single {
        price: String,
        #[serde(default = "default_true")]
        tax_included: bool,
        currency_code: CurrencyCode,
    },
    ByAttribute {
        attribute_id: Uuid,
        values: BTreeMap<String, String>,
        #[serde(default = "default_true")]
        tax_included: bool,
        currency_code: CurrencyCode,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VariantStockRuleDto {
    #[default]
    None,
    Single {
        quantity: String,
        #[serde(default)]
        manage_stock: Option<bool>,
        #[serde(default)]
        allow_backorder: bool,
        #[serde(default)]
        low_stock_threshold: Option<String>,
    },
    ByAttribute {
        attribute_id: Uuid,
        values: BTreeMap<String, String>,
        #[serde(default)]
        manage_stock: Option<bool>,
        #[serde(default)]
        allow_backorder: bool,
        #[serde(default)]
        low_stock_threshold: Option<String>,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VariantWeightRuleDto {
    #[default]
    None,
    Single {
        weight_grams: i32,
    },
    ByAttribute {
        attribute_id: Uuid,
        values: BTreeMap<String, i32>,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum VariantImageRuleDto {
    #[default]
    None,
    Single {
        source_media_id: Uuid,
    },
    ByAttribute {
        attribute_id: Uuid,
        values: BTreeMap<String, Uuid>,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct VariantGenerationOverrideDto {
    pub combination: BTreeMap<String, String>,
    #[serde(default)]
    pub sku: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub price: Option<String>,
    #[serde(default)]
    pub quantity: Option<String>,
    #[serde(default)]
    pub weight_grams: Option<i32>,
    #[serde(default)]
    pub skip: bool,
}

fn default_variant_product_type() -> String {
    "simple".to_owned()
}

fn default_not_visible() -> String {
    "not_visible".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct GenerateVariantsRequestDto {
    pub axes: Vec<GenerateVariantAxisInputDto>,
    #[serde(default = "default_variant_product_type")]
    #[schema(value_type = VariantProductTypeDto)]
    pub variant_product_type: String,
    #[serde(default = "default_draft_status")]
    #[schema(value_type = GeneratedVariantStatusDto)]
    pub default_status: String,
    #[serde(default = "default_not_visible")]
    #[schema(value_type = ProductVisibilityDto)]
    pub default_visibility: String,
    #[serde(default)]
    pub price_rule: VariantPriceRuleDto,
    #[serde(default)]
    pub stock_rule: VariantStockRuleDto,
    #[serde(default)]
    pub weight_rule: VariantWeightRuleDto,
    #[serde(default)]
    pub image_rule: VariantImageRuleDto,
    #[serde(default)]
    pub overrides: Vec<VariantGenerationOverrideDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct GenerateVariantsResponseDto {
    pub created_variants: Vec<AdminProductVariantSummaryDto>,
    pub skipped_existing_count: usize,
}

impl From<GenerateVariantsOutput> for GenerateVariantsResponseDto {
    fn from(v: GenerateVariantsOutput) -> Self {
        Self {
            created_variants: v.created_variants.into_iter().map(Into::into).collect(),
            skipped_existing_count: v.skipped_existing_count,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AttachProductVariantsRequestDto {
    pub product_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AttachableVariantCandidateDto {
    pub id: Uuid,
    pub sku: String,
    #[schema(value_type = ProductTypeDto)]
    pub product_type: String,
    pub name: String,
    #[schema(value_type = ProductStatusDto)]
    pub status: String,
    pub has_all_axis_values: bool,
    pub missing_axis_codes: Vec<String>,
    pub combination_available: bool,
    pub option_values: BTreeMap<String, String>,
}

impl From<AttachableVariantCandidateView> for AttachableVariantCandidateDto {
    fn from(v: AttachableVariantCandidateView) -> Self {
        Self {
            id: v.id,
            sku: v.sku,
            product_type: v.product_type,
            name: v.name,
            status: v.status,
            has_all_axis_values: v.has_all_axis_values,
            missing_axis_codes: v.missing_axis_codes,
            combination_available: v.combination_available,
            option_values: v.option_values,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AttachableVariantCandidatesResponseDto {
    pub items: Vec<AttachableVariantCandidateDto>,
}
