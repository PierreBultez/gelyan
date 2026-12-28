//! OpenAPI 3.1 (`utoipa` 6) DTOs for Storefront and Admin Sprint 1 APIs.
//!
//! All monetary amounts are serialized strictly as [`Money`] or formatted decimal `String`s
//! (never JSON floats), and all timestamps are RFC 3339 UTC strings.

use gelyan_core::{
    AdminDashboardActivity7d, AdminDashboardIncompleteProduct, AdminDashboardLowStockItem,
    AdminDashboardSearchService, AdminDashboardServices, AdminDashboardTodoItem,
    AdminDashboardView, AdminDashboardWorkerService, AdminOrderDetail, AdminOrderItemView,
    AdminOrderPaymentView, AdminOrderSort, AdminOrderStatusHistoryView, AdminOrderSummary,
    AdminOrderView, AdminOrderViewCounts, AdminPaymentAlertView, AdminPaymentRefundView,
    AdminScopeChannel, AdminScopeStore, AdminUserView, CartItemView, CartView, CartWithToken,
    ConfigValueSource, ConfigValueUpdate, LegalEntityTaxRegimeView, OssAlertLevel,
    OssLegalEntityStatusView, PaymentAlertReason, PaymentAlertStatusFilter, PaymentAttemptOutput,
    PlaceOrderOutput, ResolvedConfigEntry, ResolvedStorefrontRoute, ScheduledTaxRateChangeView,
    SearchServiceStatus, SelectedVariantOption, ShippingRateOptionView, StorefrontBootstrap,
    StorefrontCardSwatchOption, StorefrontConfigurableData, StorefrontCountry,
    StorefrontProductCardSwatches, StorefrontProductDetail, StorefrontProductSummary,
    StorefrontProductVariant, StorefrontSwatchConfig, StorefrontSwatchVisual,
    StorefrontVariantAxis, StorefrontVariantAxisOption, StripeServiceMode, TaxBreakdownEntry,
    TaxRuleView, WorkerServiceStatus,
};
use gelyan_ext::BankTransferInstructions;
use gelyan_types::{
    Address, ConfigFieldType, ConfigSectionSchemaWithMetadata, CurrencyCode, FulfillmentStatus,
    Money, OrderNextAction, OrderPaymentStatus, OrderStatus, PaymentRefundStatus, PaymentStatus,
    ScopeLevel, VatCategoryCode,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::catalog_dto::{
    OmnibusReferenceDto, ProductCompletenessIssueDto, ProductMediaDto, StorefrontBreadcrumbDto,
    StorefrontCategoryDetailDto, UnitPriceDisplayDto,
};

pub(crate) fn format_rfc3339(ts: OffsetDateTime) -> String {
    ts.format(&Rfc3339).unwrap_or_else(|_| ts.to_string())
}

// ============================================================================
// Storefront DTOs
// ============================================================================

use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontSwatchConfigDto {
    pub show_out_of_stock_variants: bool,
    pub show_swatches_in_product_list: bool,
    pub swatches_per_product: u32,
    pub show_swatch_tooltip: bool,
    #[schema(example = "replace")]
    #[schema(value_type = crate::catalog_dto::GallerySwitchStrategyDto)]
    pub gallery_switch_strategy: String,
}

impl From<StorefrontSwatchConfig> for StorefrontSwatchConfigDto {
    fn from(v: StorefrontSwatchConfig) -> Self {
        Self {
            show_out_of_stock_variants: v.show_out_of_stock_variants,
            show_swatches_in_product_list: v.show_swatches_in_product_list,
            swatches_per_product: v.swatches_per_product,
            show_swatch_tooltip: v.show_swatch_tooltip,
            gallery_switch_strategy: v.gallery_switch_strategy,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontSwatchVisualDto {
    /// `"dropdown" | "text" | "color" | "image" | "product_image"`
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default)]
    pub image_variants: Vec<crate::catalog_dto::ProductMediaVariantDto>,
}

impl From<StorefrontSwatchVisual> for StorefrontSwatchVisualDto {
    fn from(v: StorefrontSwatchVisual) -> Self {
        Self {
            kind: v.kind,
            text: v.text,
            hex: v.hex,
            image_url: v.image_url,
            image_variants: v.image_variants.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontCardSwatchOptionDto {
    pub code: String,
    pub label: String,
    pub visual: StorefrontSwatchVisualDto,
    pub in_stock: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_image_url: Option<String>,
    #[serde(default)]
    pub preview_image_variants: Vec<crate::catalog_dto::ProductMediaVariantDto>,
    pub target_query: String,
}

impl From<StorefrontCardSwatchOption> for StorefrontCardSwatchOptionDto {
    fn from(v: StorefrontCardSwatchOption) -> Self {
        Self {
            code: v.code,
            label: v.label,
            visual: v.visual.into(),
            in_stock: v.in_stock,
            preview_image_url: v.preview_image_url,
            preview_image_variants: v
                .preview_image_variants
                .into_iter()
                .map(Into::into)
                .collect(),
            target_query: v.target_query,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontProductCardSwatchesDto {
    pub attribute_code: String,
    pub attribute_label: String,
    #[schema(value_type = crate::catalog_dto::SwatchDisplayModeDto)]
    pub display_mode: String,
    pub options: Vec<StorefrontCardSwatchOptionDto>,
    pub overflow_count: u32,
}

impl From<StorefrontProductCardSwatches> for StorefrontProductCardSwatchesDto {
    fn from(v: StorefrontProductCardSwatches) -> Self {
        Self {
            attribute_code: v.attribute_code,
            attribute_label: v.attribute_label,
            display_mode: v.display_mode,
            options: v.options.into_iter().map(Into::into).collect(),
            overflow_count: v.overflow_count,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontProductSummaryDto {
    pub id: Uuid,
    pub sku: String,
    #[schema(value_type = crate::catalog_dto::ProductTypeDto)]
    pub product_type: String,
    pub name: String,
    pub slug: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
    pub price: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub price_display: String,
    /// Price per litre, kilogram or metre of the offer that supplies `price`. Absent for products
    /// sold by the piece or the pair, whose unit price would repeat `price_display`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "29,80\u{202F}€ / l")]
    pub unit_price_display: Option<String>,
    pub has_price_range: bool,
    pub tax_included: bool,
    pub in_stock: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    /// Responsive WebP + AVIF candidates of `image_url` (`m21`; empty for legacy media).
    #[serde(default)]
    pub image_variants: Vec<crate::catalog_dto::ProductMediaVariantDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omnibus: Option<OmnibusReferenceDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_swatches: Option<StorefrontProductCardSwatchesDto>,
    /// URL-encoded axes of the variant that supplied a filtered card's price.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant_query: Option<String>,
}

impl From<StorefrontProductSummary> for StorefrontProductSummaryDto {
    fn from(v: StorefrontProductSummary) -> Self {
        Self {
            id: v.id,
            sku: v.sku,
            product_type: v.product_type,
            name: v.name,
            slug: v.slug,
            path: v.path,
            short_description: v.short_description,
            price: v.price,
            price_display: v.price_display,
            unit_price_display: v.unit_price_display,
            has_price_range: v.has_price_range,
            tax_included: v.tax_included,
            in_stock: v.in_stock,
            image_url: v.image_url,
            image_variants: v.image_variants.into_iter().map(Into::into).collect(),
            omnibus: v.omnibus.map(Into::into),
            list_swatches: v.list_swatches.map(Into::into),
            variant_query: v.variant_query,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontCountryDto {
    pub code: String,
    pub name_fr: String,
    pub name_en: String,
    pub is_eu_vat_territory: bool,
}

impl From<StorefrontCountry> for StorefrontCountryDto {
    fn from(v: StorefrontCountry) -> Self {
        Self {
            code: v.code,
            name_fr: v.name_fr,
            name_en: v.name_en,
            is_eu_vat_territory: v.is_eu_vat_territory,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MediatorDto {
    pub name: String,
    pub contact: String,
    pub website: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontTermsDto {
    pub version: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, sqlx::FromRow)]
pub struct SellerNoticeDto {
    pub legal_form: Option<String>,
    pub share_capital_display: Option<String>,
    pub registration: Option<String>,
    pub vat_number: Option<String>,
    pub public_phone: Option<String>,
    pub publication_director: Option<String>,
    pub hosting_provider: Option<String>,
    pub hosting_address: Option<String>,
    pub hosting_phone: Option<String>,
    pub dpo_contact: Option<String>,
    pub privacy_recipients: Option<String>,
    pub privacy_transfers: Option<String>,
    pub decided_days: i32,
    pub unmatched_days: i32,
    pub privacy_days: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontBootstrapDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seller_notice: Option<SellerNoticeDto>,
    pub guarantee_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mediator: Option<MediatorDto>,
    pub store_id: Uuid,
    pub store_code: String,
    pub store_name: String,
    pub locale: String,
    /// Public storefront origin (`stores.base_url`, no trailing slash) for absolute SSR URLs
    /// (canonical link, JSON-LD), independent of the request host and proxy scheme.
    #[schema(example = "https://boutique.example.fr")]
    pub base_url: String,
    pub channel_id: Uuid,
    pub channel_code: String,
    pub currency_code: CurrencyCode,
    pub currency_symbol: String,
    pub currency_minor_units: u32,
    pub default_country: String,
    pub default_tax_included: bool,
    pub legal_entity_name: String,
    pub is_vat_exempt: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vat_exemption_mention: Option<String>,
    pub demo_mode: bool,
    /// Payment modules enabled for this channel / store, in registration order: the only methods
    /// the checkout may offer (`place-order` rejects any other).
    pub payment_methods: Vec<StorefrontPaymentMethodDto>,
    /// Version of the published general terms of sale (CGV) the shopper accepts at checkout, sent
    /// back as `terms_version`. `null` = no published CGV: the storefront must not take orders.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terms_version: Option<String>,
    /// Absolute `https://` URL of the merchant's external online withdrawal page (Art. D221-5 du
    /// Code de la consommation) the permanent « Renoncer au contrat ici » link must open. `null` =
    /// none configured: the link stays on the storefront `/retractation` page.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "https://boutique.example.fr/retractation-en-ligne")]
    pub withdrawal_url: Option<String>,
    #[serde(default)]
    pub native_withdrawal: bool,
    pub withdrawal_contact_email: Option<String>,
    /// Public registered office for the legal notice. Never the raw address JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registered_office: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seller_siren: Option<String>,
    pub swatch_config: StorefrontSwatchConfigDto,
    pub countries: Vec<StorefrontCountryDto>,
    /// Attribute filters of listings (P1.4f): the storefront forwards only these URL parameters.
    pub listing_filters: StorefrontListingFiltersDto,
    /// Top-level categories of the store (P1.4f), read without the search engine: the links the
    /// storefront offers while search is unavailable.
    #[serde(default)]
    pub main_categories: Vec<crate::listing::ListingCategoryLinkDto>,
    /// Main menu (P1.5a): active categories shown in the menu, on two levels, by position.
    #[serde(default)]
    pub main_menu: Vec<crate::store_home::MainMenuEntryDto>,
    /// Sharing image chosen by the merchant (P1.5d), for pages without an image of their own.
    /// Absent until one is uploaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sharing_image: Option<crate::store_home::StoredImageDto>,
    /// Path of the published size guide (P1.5d): the content page `guide-des-tailles`, or its new
    /// address once renamed. Absent without such a page.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "/guide-des-tailles")]
    pub size_guide_path: Option<String>,
    /// Contact message retention used by the GDPR notice under the form (P1.4g).
    #[serde(default)]
    pub contact_retention_handled_days: i64,
    #[serde(default)]
    pub contact_retention_unhandled_days: i64,
    /// Enabled relay carriers as recipients of contact/order data (only activated ones).
    #[serde(default)]
    pub enabled_relay_carriers: Vec<String>,
    /// Enabled shipping methods and destination countries for the generated delivery block.
    #[serde(default)]
    pub shipping_methods: Vec<StorefrontShippingMethodDto>,
}

/// One enabled shipping method listed in the generated delivery and returns page.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct StorefrontShippingMethodDto {
    pub title: String,
    pub countries: Vec<String>,
}

/// Attribute codes usable as listing filters: URL parameter `<code>` on the storefront, API
/// parameter `f.<code>`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct StorefrontListingFiltersDto {
    /// Filterable on category pages.
    pub category: Vec<String>,
    /// Filterable on the search page.
    pub search: Vec<String>,
}

/// Enabled payment module offered at checkout.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontPaymentMethodDto {
    /// Module code sent as `payment_provider_code` (`bank_transfer`, `stripe`).
    pub code: String,
    /// Merchant-configured title for this scope.
    pub title: String,
}

impl StorefrontBootstrapDto {
    #[must_use]
    pub fn from_core(
        v: StorefrontBootstrap,
        demo_mode: bool,
        payment_methods: Vec<StorefrontPaymentMethodDto>,
        terms_version: Option<String>,
        withdrawal_url: Option<String>,
    ) -> Self {
        Self {
            store_id: v.store_id,
            store_code: v.store_code,
            store_name: v.store_name,
            locale: v.locale,
            base_url: v.base_url,
            channel_id: v.channel_id,
            channel_code: v.channel_code,
            currency_code: v.currency_code,
            currency_symbol: v.currency_symbol,
            currency_minor_units: v.currency_minor_units,
            default_country: v.default_country,
            default_tax_included: v.default_tax_included,
            legal_entity_name: v.legal_entity_name,
            is_vat_exempt: v.is_vat_exempt,
            vat_exemption_mention: v.vat_exemption_mention,
            demo_mode,
            payment_methods,
            terms_version,
            withdrawal_url,
            mediator: None,
            seller_notice: None,
            guarantee_text: gelyan_core::mail::contract::GUARANTEE_TEXT.to_owned(),
            native_withdrawal: false,
            listing_filters: StorefrontListingFiltersDto::default(),
            main_categories: Vec::new(),
            main_menu: Vec::new(),
            sharing_image: None,
            size_guide_path: None,
            contact_retention_handled_days: 365,
            contact_retention_unhandled_days: 548,
            enabled_relay_carriers: Vec::new(),
            shipping_methods: Vec::new(),
            withdrawal_contact_email: None,
            registered_office: None,
            seller_siren: None,
            swatch_config: v.swatch_config.into(),
            countries: v.countries.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontProductDetailDto {
    pub id: Uuid,
    pub sku: String,
    #[schema(value_type = crate::catalog_dto::ProductTypeDto)]
    pub product_type: String,
    pub name: String,
    pub slug: String,
    pub path: String,
    /// Primary category trail, root first (primary category included); empty when uncategorised.
    pub breadcrumbs: Vec<StorefrontBreadcrumbDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short_description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_description: Option<String>,
    pub price: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub price_display: String,
    pub tax_included: bool,
    pub tax_rate_percent: String,
    pub in_stock: bool,
    pub manage_stock: bool,
    pub allow_backorder: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight_grams: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_measure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_quantity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_price: Option<UnitPriceDisplayDto>,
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
    #[serde(default)]
    #[schema(value_type = Object)]
    pub attributes: serde_json::Value,
    #[serde(default)]
    #[schema(value_type = Object)]
    pub attributes_i18n: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omnibus: Option<OmnibusReferenceDto>,
    #[serde(default)]
    pub media: Vec<ProductMediaDto>,
    /// Quantity price breaks (degressive pricing), ascending `min_qty`; the unit price is the one
    /// the cart charges from that quantity.
    #[serde(default)]
    pub tier_prices: Vec<StorefrontTierPriceDto>,
    /// Present iff `product_type == "configurable"` (Spec §6.3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configurable: Option<StorefrontConfigurableDataDto>,
    /// « À porter avec » (P1.5a): at most four cards, in the merchant's order.
    #[serde(default)]
    pub related_products: Vec<StorefrontProductSummaryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontVariantAxisOptionDto {
    pub code: String,
    pub label: String,
    pub visual: StorefrontSwatchVisualDto,
    pub has_in_stock_variant: bool,
}

impl From<StorefrontVariantAxisOption> for StorefrontVariantAxisOptionDto {
    fn from(v: StorefrontVariantAxisOption) -> Self {
        Self {
            code: v.code,
            label: v.label,
            visual: v.visual.into(),
            has_in_stock_variant: v.has_in_stock_variant,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontVariantAxisDto {
    pub attribute_id: Uuid,
    pub code: String,
    pub label: String,
    #[schema(value_type = crate::catalog_dto::SwatchDisplayModeDto)]
    pub display_mode: String,
    pub update_preview_image: bool,
    pub use_product_image_for_swatch: bool,
    pub options: Vec<StorefrontVariantAxisOptionDto>,
}

impl From<StorefrontVariantAxis> for StorefrontVariantAxisDto {
    fn from(v: StorefrontVariantAxis) -> Self {
        Self {
            attribute_id: v.attribute_id,
            code: v.code,
            label: v.label,
            display_mode: v.display_mode,
            update_preview_image: v.update_preview_image,
            use_product_image_for_swatch: v.use_product_image_for_swatch,
            options: v.options.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontProductVariantDto {
    pub id: Uuid,
    pub sku: String,
    #[schema(value_type = crate::catalog_dto::ProductTypeDto)]
    pub product_type: String,
    pub option_values: BTreeMap<String, String>,
    pub price: Money,
    pub price_display: String,
    pub tax_included: bool,
    pub tax_rate_percent: String,
    pub in_stock: bool,
    pub manage_stock: bool,
    pub allow_backorder: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight_grams: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_measure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_quantity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit_price: Option<UnitPriceDisplayDto>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omnibus: Option<OmnibusReferenceDto>,
    #[serde(default)]
    pub tier_prices: Vec<StorefrontTierPriceDto>,
    #[serde(default)]
    pub media: Vec<ProductMediaDto>,
}

impl From<StorefrontProductVariant> for StorefrontProductVariantDto {
    fn from(v: StorefrontProductVariant) -> Self {
        Self {
            id: v.id,
            sku: v.sku,
            product_type: v.product_type,
            option_values: v.option_values,
            price: v.price,
            price_display: v.price_display,
            tax_included: v.tax_included,
            tax_rate_percent: v.tax_rate_percent,
            in_stock: v.in_stock,
            manage_stock: v.manage_stock,
            allow_backorder: v.allow_backorder,
            weight_grams: v.weight_grams,
            unit_measure: v.unit_measure,
            unit_quantity: v.unit_quantity,
            unit_price: v.unit_price.map(Into::into),
            is_withdrawal_excluded: v.is_withdrawal_excluded,
            withdrawal_exclusion_reason: v.withdrawal_exclusion_reason,
            gpsr_manufacturer: v.gpsr_manufacturer,
            gpsr_eu_responsible: v.gpsr_eu_responsible,
            gpsr_safety_warnings_i18n: v.gpsr_safety_warnings_i18n,
            omnibus: v.omnibus.map(Into::into),
            tier_prices: v.tier_prices.into_iter().map(Into::into).collect(),
            media: v.media.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontConfigurableDataDto {
    pub has_price_range: bool,
    pub axes: Vec<StorefrontVariantAxisDto>,
    pub variants: Vec<StorefrontProductVariantDto>,
}

impl From<StorefrontConfigurableData> for StorefrontConfigurableDataDto {
    fn from(v: StorefrontConfigurableData) -> Self {
        Self {
            has_price_range: v.has_price_range,
            axes: v.axes.into_iter().map(Into::into).collect(),
            variants: v.variants.into_iter().map(Into::into).collect(),
        }
    }
}

/// "From `min_qty` units: `unit_price_display` each".
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontTierPriceDto {
    /// Minimum quantity (decimal string, e.g. `"5"`).
    #[schema(example = "5")]
    pub min_qty: String,
    pub unit_price: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub unit_price_display: String,
    /// Price per unit of measure at this break (e.g. `"29,80\u{202F}€ / l"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "29,80\u{202F}€ / l")]
    pub unit_measure_price_display: Option<String>,
}

impl From<gelyan_core::StorefrontTierPrice> for StorefrontTierPriceDto {
    fn from(v: gelyan_core::StorefrontTierPrice) -> Self {
        Self {
            min_qty: v.min_qty,
            unit_price: v.unit_price,
            unit_price_display: v.unit_price_display,
            unit_measure_price_display: v.unit_measure_price_display,
        }
    }
}

impl From<StorefrontProductDetail> for StorefrontProductDetailDto {
    fn from(v: StorefrontProductDetail) -> Self {
        Self {
            id: v.id,
            sku: v.sku,
            product_type: v.product_type,
            name: v.name,
            slug: v.slug,
            path: v.path,
            breadcrumbs: v.breadcrumbs.into_iter().map(Into::into).collect(),
            short_description: v.short_description,
            description: v.description,
            meta_title: v.meta_title,
            meta_description: v.meta_description,
            price: v.price,
            price_display: v.price_display,
            tax_included: v.tax_included,
            tax_rate_percent: v.tax_rate_percent,
            in_stock: v.in_stock,
            manage_stock: v.manage_stock,
            allow_backorder: v.allow_backorder,
            weight_grams: v.weight_grams,
            unit_measure: v.unit_measure,
            unit_quantity: v.unit_quantity,
            unit_price: v.unit_price.map(Into::into),
            is_withdrawal_excluded: v.is_withdrawal_excluded,
            withdrawal_exclusion_reason: v.withdrawal_exclusion_reason,
            gpsr_manufacturer: v.gpsr_manufacturer,
            gpsr_eu_responsible: v.gpsr_eu_responsible,
            gpsr_safety_warnings_i18n: v.gpsr_safety_warnings_i18n,
            attributes: v.attributes,
            attributes_i18n: v.attributes_i18n,
            omnibus: v.omnibus.map(Into::into),
            media: v.media.into_iter().map(Into::into).collect(),
            tier_prices: v.tier_prices.into_iter().map(Into::into).collect(),
            configurable: v.configurable.map(Into::into),
            related_products: v.related_products.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ResolveRouteResponseDto {
    /// Route resolution kind: `"product"`, `"category"`, or `"redirect"`.
    #[schema(example = "product")]
    pub kind: String,
    pub http_status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_to: Option<String>,
    /// For `kind = "redirect"`: entity type of the redirect target (`"product"`, `"category"`),
    /// used by storefronts to build the target URL prefix.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "product")]
    pub redirect_target_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product: Option<StorefrontProductDetailDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<StorefrontCategoryDetailDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cms_page: Option<StorefrontCmsPageDto>,
}

/// Public representation of a resolved CMS page (never a draft).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontCmsPageDto {
    pub id: Uuid,
    /// Fixed system page key (`legal_notice`, `terms_of_sale`, …) or `null` for a free page.
    pub page_key: Option<String>,
    pub title: String,
    /// Sanitized merchant rich text (absent for a system page without merchant text or for
    /// the terms page, whose frozen text is served by `/terms`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_html: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta_description: Option<String>,
    pub noindex: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub published_at: Option<String>,
}

impl From<gelyan_core::cms::CmsRenderPage> for StorefrontCmsPageDto {
    fn from(v: gelyan_core::cms::CmsRenderPage) -> Self {
        Self {
            id: v.id,
            page_key: v.page_key,
            title: v.title,
            body_html: v.body_html,
            body_text: v.body_text,
            meta_title: v.meta_title,
            meta_description: v.meta_description,
            noindex: v.noindex,
            version_number: v.version_number,
            published_at: v.published_at.map(format_rfc3339),
        }
    }
}

impl From<ResolvedStorefrontRoute> for ResolveRouteResponseDto {
    fn from(v: ResolvedStorefrontRoute) -> Self {
        match v {
            ResolvedStorefrontRoute::Product {
                http_status,
                canonical_path,
                product,
            } => Self {
                kind: "product".to_owned(),
                http_status,
                canonical_path: Some(canonical_path),
                redirect_to: None,
                redirect_target_type: None,
                product: Some((*product).into()),
                category: None,
                cms_page: None,
            },
            ResolvedStorefrontRoute::Category {
                http_status,
                canonical_path,
                category,
            } => Self {
                kind: "category".to_owned(),
                http_status,
                canonical_path: Some(canonical_path),
                redirect_to: None,
                redirect_target_type: None,
                product: None,
                category: Some((*category).into()),
                cms_page: None,
            },
            ResolvedStorefrontRoute::CmsPage {
                http_status,
                canonical_path,
                page,
            } => Self {
                kind: "cms_page".to_owned(),
                http_status,
                canonical_path: Some(canonical_path),
                redirect_to: None,
                redirect_target_type: None,
                product: None,
                category: None,
                cms_page: Some((*page).into()),
            },
            ResolvedStorefrontRoute::Redirect {
                http_status,
                redirect_to,
                target_type,
            } => Self {
                kind: "redirect".to_owned(),
                http_status,
                canonical_path: None,
                redirect_to: Some(redirect_to),
                redirect_target_type: Some(target_type),
                product: None,
                category: None,
                cms_page: None,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TaxBreakdownEntryDto {
    pub vat_category_code: VatCategoryCode,
    #[schema(example = "20.0000")]
    pub rate: String,
    pub name: String,
    #[schema(example = "74.92")]
    pub taxable_amount: String,
    #[schema(example = "14.98")]
    pub vat_amount: String,
    #[schema(example = "89.90")]
    pub gross_total: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exemption_reason_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exemption_mention: Option<String>,
}

impl From<TaxBreakdownEntry> for TaxBreakdownEntryDto {
    fn from(v: TaxBreakdownEntry) -> Self {
        Self {
            vat_category_code: v.vat_category_code,
            rate: v.rate,
            name: v.name,
            taxable_amount: v.taxable_amount,
            vat_amount: v.vat_amount,
            gross_total: v.gross_total,
            exemption_reason_code: v.exemption_reason_code,
            exemption_mention: v.exemption_mention,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderTaxBreakdownEntryDto {
    pub vat_category_code: VatCategoryCode,
    pub rate: String,
    pub rate_display: String,
    pub name: String,
    pub taxable_amount: String,
    pub taxable_amount_display: String,
    pub vat_amount: String,
    pub vat_amount_display: String,
    pub gross_total: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exemption_reason_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exemption_mention: Option<String>,
}

impl From<gelyan_core::orders::AdminOrderTaxBreakdownEntry> for AdminOrderTaxBreakdownEntryDto {
    fn from(entry: gelyan_core::orders::AdminOrderTaxBreakdownEntry) -> Self {
        Self {
            vat_category_code: entry.snapshot.vat_category_code,
            rate: entry.snapshot.rate,
            rate_display: entry.rate_display,
            name: entry.snapshot.name,
            taxable_amount: entry.snapshot.taxable_amount,
            taxable_amount_display: entry.taxable_amount_display,
            vat_amount: entry.snapshot.vat_amount,
            vat_amount_display: entry.vat_amount_display,
            gross_total: entry.snapshot.gross_total,
            exemption_reason_code: entry.snapshot.exemption_reason_code,
            exemption_mention: entry.snapshot.exemption_mention,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SelectedVariantOptionDto {
    pub attribute_code: String,
    pub attribute_label: String,
    pub option_code: String,
    pub option_label: String,
    pub swatch_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swatch_value: Option<String>,
}

impl From<SelectedVariantOption> for SelectedVariantOptionDto {
    fn from(v: SelectedVariantOption) -> Self {
        Self {
            attribute_code: v.attribute_code,
            attribute_label: v.attribute_label,
            option_code: v.option_code,
            option_label: v.option_label,
            swatch_type: v.swatch_type,
            swatch_value: v.swatch_value,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CartItemDto {
    pub id: Uuid,
    pub product_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_product_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_path: Option<String>,
    #[serde(default)]
    pub selected_options: Vec<SelectedVariantOptionDto>,
    pub sku: String,
    pub product_name: String,
    pub slug: String,
    #[schema(example = "1")]
    pub qty: String,
    /// `false` if the product was archived or disabled on this channel after being added to the cart.
    pub is_available: bool,
    #[schema(value_type = Object)]
    pub custom_options: serde_json::Value,
    pub unit_price_excl_tax: Money,
    #[schema(example = "66,58\u{202F}€")]
    pub unit_price_excl_tax_display: String,
    pub unit_price_incl_tax: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub unit_price_incl_tax_display: String,
    #[schema(example = "20.00")]
    pub tax_rate_percent: String,
    pub row_discount_amount: Money,
    #[schema(example = "0,00\u{202F}€")]
    pub row_discount_amount_display: String,
    pub row_tax_amount: Money,
    #[schema(example = "13,32\u{202F}€")]
    pub row_tax_amount_display: String,
    pub row_total_excl_tax: Money,
    #[schema(example = "66,58\u{202F}€")]
    pub row_total_excl_tax_display: String,
    pub row_total_incl_tax: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub row_total_incl_tax_display: String,
    /// Art. L221-28 Code de la consommation: no withdrawal right for this item, whatever the ground
    /// (personalised, perishable, sealed hygiene goods…); the ground is `withdrawal_exclusion_reason`.
    pub is_withdrawal_excluded: bool,
    pub withdrawal_exclusion_reason: Option<String>,
    /// `false` for `virtual` / `downloadable` products.
    pub requires_shipping: bool,
    /// Public URL of the main product image (`/media/...`), if any.
    pub image_url: Option<String>,
    /// EU Omnibus 30-day reference of the product (available lines only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omnibus: Option<OmnibusReferenceDto>,
    /// Announced reductions applied to this line, with the 30-day prior price they start from, in
    /// the order they applied. Empty for any other line.
    pub cart_reductions: Vec<crate::promotions_dto::CartReductionDto>,
}

impl From<CartItemView> for CartItemDto {
    fn from(v: CartItemView) -> Self {
        Self {
            id: v.id,
            product_id: v.product_id,
            parent_product_id: v.parent_product_id,
            parent_name: v.parent_name,
            parent_path: v.parent_path,
            selected_options: v.selected_options.into_iter().map(Into::into).collect(),
            sku: v.sku,
            product_name: v.product_name,
            slug: v.slug,
            qty: v.qty,
            is_available: v.is_available,
            custom_options: v.custom_options,
            unit_price_excl_tax: v.unit_price_excl_tax,
            unit_price_excl_tax_display: v.unit_price_excl_tax_display,
            unit_price_incl_tax: v.unit_price_incl_tax,
            unit_price_incl_tax_display: v.unit_price_incl_tax_display,
            tax_rate_percent: v.tax_rate_percent,
            row_discount_amount: v.row_discount_amount,
            row_discount_amount_display: v.row_discount_amount_display,
            row_tax_amount: v.row_tax_amount,
            row_tax_amount_display: v.row_tax_amount_display,
            row_total_excl_tax: v.row_total_excl_tax,
            row_total_excl_tax_display: v.row_total_excl_tax_display,
            row_total_incl_tax: v.row_total_incl_tax,
            row_total_incl_tax_display: v.row_total_incl_tax_display,
            is_withdrawal_excluded: v.is_withdrawal_excluded,
            withdrawal_exclusion_reason: v.withdrawal_exclusion_reason,
            requires_shipping: v.requires_shipping,
            image_url: v.image_url,
            omnibus: v.omnibus.map(Into::into),
            cart_reductions: v.cart_reductions.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CartDto {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub status: String,
    pub currency_code: CurrencyCode,
    pub currency_minor_units: u32,
    pub destination_country: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_postcode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shipping_carrier_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shipping_method_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickup_point_snapshot: Option<PickupPointSnapshotDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coupon_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coupon_status: Option<crate::promotions_dto::CartCouponStatusDto>,
    pub applied_rules: Vec<crate::promotions_dto::AppliedRuleDto>,
    pub is_vat_exempt: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vat_exemption_mention: Option<String>,
    /// `true` when at least one cart line is no longer active/enabled and must be removed before checkout.
    pub has_unavailable_items: bool,
    /// `true` when a shipping method must be selected (`PATCH /cart/shipping`) before `place-order`
    /// (else `422 shipping_method_required`): at least one available line is a physical good AND
    /// at least one shipping carrier is enabled — the exact `place-order` rule.
    pub requires_shipping: bool,
    pub items: Vec<CartItemDto>,
    pub subtotal_excl_tax: Money,
    #[schema(example = "66,58\u{202F}€")]
    pub subtotal_excl_tax_display: String,
    pub subtotal_incl_tax: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub subtotal_incl_tax_display: String,
    pub discount_amount: Money,
    #[schema(example = "0,00\u{202F}€")]
    pub discount_amount_display: String,
    pub shipping_excl_tax: Money,
    #[schema(example = "0,00\u{202F}€")]
    pub shipping_excl_tax_display: String,
    pub shipping_incl_tax: Money,
    #[schema(example = "0,00\u{202F}€")]
    pub shipping_incl_tax_display: String,
    pub tax_amount: Money,
    #[schema(example = "13,32\u{202F}€")]
    pub tax_amount_display: String,
    pub grand_total: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub grand_total_display: String,
    pub tax_breakdown: Vec<TaxBreakdownEntryDto>,
    // `extension_data` is intentionally NOT exposed on the public Storefront cart: modules may
    // store internal data there (fraud scores, ERP ids…). It stays server-side / Admin-only.
    #[schema(format = DateTime)]
    pub expires_at: String,
    /// Opaque fingerprint of the quoted prices. Send it back as `pricing_revision` with
    /// `place-order`: required when the cart holds an announced reduction.
    pub pricing_revision: String,
}

impl From<CartView> for CartDto {
    fn from(v: CartView) -> Self {
        Self {
            id: v.id,
            channel_id: v.channel_id,
            store_id: v.store_id,
            status: v.status,
            currency_code: v.currency_code,
            currency_minor_units: v.currency_minor_units,
            destination_country: v.destination_country,
            destination_postcode: v.destination_postcode,
            shipping_carrier_code: v.shipping_carrier_code,
            shipping_method_code: v.shipping_method_code,
            pickup_point_snapshot: v.pickup_point_snapshot.map(Into::into),
            coupon_code: v.coupon_code,
            coupon_status: v.coupon_status.map(Into::into),
            applied_rules: v.applied_rules.into_iter().map(Into::into).collect(),
            is_vat_exempt: v.is_vat_exempt,
            vat_exemption_mention: v.vat_exemption_mention,
            has_unavailable_items: v.has_unavailable_items,
            requires_shipping: v.requires_shipping,
            items: v.items.into_iter().map(Into::into).collect(),
            subtotal_excl_tax: v.subtotal_excl_tax,
            subtotal_excl_tax_display: v.subtotal_excl_tax_display,
            subtotal_incl_tax: v.subtotal_incl_tax,
            subtotal_incl_tax_display: v.subtotal_incl_tax_display,
            discount_amount: v.discount_amount,
            discount_amount_display: v.discount_amount_display,
            shipping_excl_tax: v.shipping_excl_tax,
            shipping_excl_tax_display: v.shipping_excl_tax_display,
            shipping_incl_tax: v.shipping_incl_tax,
            shipping_incl_tax_display: v.shipping_incl_tax_display,
            tax_amount: v.tax_amount,
            tax_amount_display: v.tax_amount_display,
            grand_total: v.grand_total,
            grand_total_display: v.grand_total_display,
            tax_breakdown: v.tax_breakdown.into_iter().map(Into::into).collect(),
            expires_at: format_rfc3339(v.expires_at),
            pricing_revision: v.pricing_revision,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CartResponseDto {
    /// Opaque guest cart token to pass back via `X-Cart-Token` on subsequent mutations.
    /// Omitted when `GET /api/store/v1/cart` returns an ephemeral empty cart without DB writes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cart_token: Option<String>,
    pub cart: CartDto,
}

impl From<CartWithToken> for CartResponseDto {
    fn from(v: CartWithToken) -> Self {
        Self {
            cart_token: v.cart_token,
            cart: v.cart.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateCartDestinationRequestDto {
    /// ISO 3166-1 alpha-2 country code present in active `countries` (e.g. `"FR"`, `"GP"`, `"US"`).
    #[schema(example = "FR")]
    pub country_code: String,
    /// Optional destination postcode (used for EU special-territory VAT rules such as Canary Islands / Büsingen).
    #[serde(default)]
    pub postcode: Option<String>,
    #[serde(default)]
    pub store_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ShippingRateOptionDto {
    #[schema(example = "standard")]
    pub carrier_code: String,
    #[schema(example = "flat_rate")]
    pub method_code: String,
    pub carrier_title: String,
    pub method_title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub amount: Money,
    #[schema(example = "6,90\u{202F}€")]
    pub amount_display: String,
    pub price_tax_included: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_days_min: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_days_max: Option<u16>,
    /// `true` when selecting this method requires choosing a pick-up point.
    pub is_pickup_point: bool,
    /// For pick-up methods: ISO 3166-1 alpha-2 countries where a point can be searched for this
    /// cart (mode and country enabled, weight band available). Empty for home delivery.
    #[schema(example = json!(["FR", "BE"]))]
    pub pickup_countries: Vec<String>,
}

impl From<ShippingRateOptionView> for ShippingRateOptionDto {
    fn from(v: ShippingRateOptionView) -> Self {
        Self {
            carrier_code: v.carrier_code,
            method_code: v.method_code,
            carrier_title: v.carrier_title,
            method_title: v.method_title,
            description: v.description,
            amount: v.amount,
            amount_display: v.amount_display,
            price_tax_included: v.price_tax_included,
            estimated_days_min: v.estimated_days_min,
            estimated_days_max: v.estimated_days_max,
            is_pickup_point: v.is_pickup_point,
            pickup_countries: v.pickup_countries,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CartShippingRatesResponseDto {
    pub rates: Vec<ShippingRateOptionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SelectCartShippingRequestDto {
    #[schema(example = "standard")]
    pub carrier_code: String,
    #[schema(example = "flat_rate")]
    pub method_code: String,
    /// Carrier-opaque pick-up point identifier (only accepted for pick-up shipping methods).
    #[serde(default)]
    pub pickup_point_id: Option<String>,
    /// ISO 3166-1 alpha-2 country code of the selected pick-up point (`FR`, `BE`, `LU`).
    #[serde(default)]
    pub pickup_country_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct FormattedOpeningDayDto {
    pub weekday: u8,
    pub day_label: String,
    pub hours_display: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct FormattedClosureDto {
    pub from: String,
    pub to: String,
    pub display: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PickupPointSnapshotDto {
    pub schema: u32,
    pub carrier_code: String,
    pub method_code: String,
    pub point_id: String,
    pub name: String,
    pub street_lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    pub country_code: String,
    pub opening_hours: Vec<FormattedOpeningDayDto>,
    #[schema(format = DateTime)]
    pub selected_at: String,
    pub selected_at_display: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub checked_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at_display: Option<String>,
    /// `true` when PlaceOrder proceeded during a carrier outage within 24 h (`checked_at == null`).
    pub is_unverified: bool,
}

impl From<gelyan_core::PickupPointSnapshot> for PickupPointSnapshotDto {
    fn from(v: gelyan_core::PickupPointSnapshot) -> Self {
        let opening_hours = gelyan_core::format_snapshot_opening_hours_fr(&v.opening_hours)
            .into_iter()
            .map(|d| FormattedOpeningDayDto {
                weekday: d.weekday,
                day_label: d.day_label,
                hours_display: d.hours_display,
            })
            .collect();
        let selected_at_display = gelyan_core::format_datetime_fr_paris(v.selected_at);
        let checked_at_display = v.checked_at.map(gelyan_core::format_datetime_fr_paris);
        let is_unverified = v.checked_at.is_none();
        Self {
            schema: v.schema,
            carrier_code: v.carrier_code,
            method_code: v.method_code,
            point_id: v.point_id,
            name: v.name,
            street_lines: v.street_lines,
            postcode: v.postcode,
            city: v.city,
            country_code: v.country_code,
            opening_hours,
            selected_at: format_rfc3339(v.selected_at),
            selected_at_display,
            checked_at: v.checked_at.map(format_rfc3339),
            checked_at_display,
            is_unverified,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PickupPointSearchItemDto {
    pub id: String,
    pub carrier_code: String,
    pub method_code: String,
    pub name: String,
    pub street_lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    pub country_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_meters: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_display: Option<String>,
    pub point_kind: String,
    pub point_kind_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wheelchair_accessible: Option<bool>,
    pub opening_hours: Vec<FormattedOpeningDayDto>,
    pub closures: Vec<FormattedClosureDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PickupPointSearchResponseDto {
    pub carrier_code: String,
    pub method_code: String,
    pub country_code: String,
    pub postcode: String,
    pub points: Vec<PickupPointSearchItemDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PickupRecipientDto {
    pub first_name: String,
    pub last_name: String,
    /// Mobile phone number for carrier pick-up notifications (validated & normalized to E.164).
    pub phone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminPickupCarrierStatusDto {
    pub carrier_code: String,
    pub carrier_title: String,
    /// Settings module (`config_values.module_id`) whose section hosts this carrier's connection
    /// panel, declared by the carrier module itself (no carrier-specific Admin branch).
    pub config_module_id: Option<String>,
    /// `disabled`, `missing_credentials`, `invalid_credentials`, `credentials_refused`,
    /// `missing_product_code`, `product_code_refused`, `request_refused`, `network_disabled`, `ready`, or
    /// `unavailable`. Only `ready` offers the carrier at checkout.
    pub status: String,
    pub message: String,
    pub can_test_connection: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminPickupCarriersStatusResponseDto {
    pub carriers: Vec<AdminPickupCarrierStatusDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminPickupCarrierTestResponseDto {
    pub carrier_code: String,
    /// `true` only for `ready`: the carrier accepted the stored account and returned at least one
    /// point. An accepted account with no point (`no_points`) and a service that answers without
    /// account (`reachable_without_account`) are `false`: read `status`.
    pub ok: bool,
    /// `ready`, `no_points`, `credentials_refused`, `account_required`, `reachable_without_account`,
    /// `product_code_refused`, `rejected`, `unavailable`, `network_disabled`, or the carrier
    /// status when the configuration does not allow a test.
    pub status: String,
    pub points_found: usize,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AddCartItemRequestDto {
    pub product_id: Uuid,
    /// Whole positive integer quantity represented as a decimal string (e.g. `"1"`).
    #[schema(example = "1")]
    pub qty: String,
    /// Optional custom options JSON object. P0 only accepts `{}` (or `null`); product options
    /// arrive with a declarative schema in P1.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub custom_options: Option<serde_json::Value>,
    #[serde(default)]
    pub store_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateCartItemRequestDto {
    /// New positive integer quantity represented as a decimal string (e.g. `"2"`).
    #[schema(example = "2")]
    pub qty: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PlaceOrderRequestDto {
    pub customer_email: String,
    pub customer_first_name: String,
    pub customer_last_name: String,
    pub billing_address: Address,
    #[serde(default)]
    pub shipping_address: Option<Address>,
    /// Recipient details required when delivering to a carrier pick-up point.
    #[serde(default)]
    pub pickup_recipient: Option<PickupRecipientDto>,
    /// Pick-up point id shown as confirmed when the buyer submitted. A mismatch with the cart's
    /// selection (newer choice in another tab, selection still in flight) is refused with
    /// `409 cart_changed`.
    #[serde(default)]
    pub expected_pickup_point_id: Option<String>,
    /// Country (ISO 3166-1 alpha-2) of the pick-up point shown as confirmed. Point ids are only
    /// unique per country; a mismatch is refused with `409 cart_changed`.
    #[serde(default)]
    pub expected_pickup_country_code: Option<String>,
    /// Optional B2B buyer company legal name (2027 French e-invoicing readiness).
    #[serde(default)]
    pub buyer_company_name: Option<String>,
    /// Optional 9-digit French B2B buyer SIREN.
    #[serde(default)]
    pub buyer_siren: Option<String>,
    /// Optional EU B2B buyer VAT number.
    #[serde(default)]
    pub buyer_vat_number: Option<String>,
    /// Optional shipping carrier override (defaults to the carrier selected on the cart).
    #[serde(default)]
    pub shipping_carrier_code: Option<String>,
    /// Optional shipping method override (must be paired with `shipping_carrier_code`).
    #[serde(default)]
    pub shipping_method_code: Option<String>,
    /// Payment provider code (`"bank_transfer"` or `"stripe"`).
    #[schema(example = "bank_transfer")]
    pub payment_provider_code: String,
    /// Explicit acceptance of Terms & Conditions (French Art. L221-14).
    pub terms_accepted: bool,
    /// Version identifier of the accepted CGV / Terms & Conditions.
    #[schema(example = "v1.0-fr")]
    pub terms_version: String,
    /// Client-verified grand total; rejected with `409 urn:gelyan:error:price_changed` on drift.
    pub expected_grand_total: Money,
    /// `pricing_revision` of the cart shown to the buyer. Required when the cart holds an announced
    /// reduction; `409 cart_changed` when it is missing or no longer current.
    #[serde(default)]
    pub pricing_revision: Option<String>,
    /// Signed-in customers only: save the entered shipping (else billing) address to the
    /// address book once the order is placed. Ignored for guests.
    #[serde(default)]
    pub save_address: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BankTransferInstructionsDto {
    pub account_holder: String,
    pub bank_name: String,
    pub iban: String,
    pub bic: String,
    pub reference: String,
    #[schema(example = "79,90\u{202F}€")]
    pub amount_display: String,
    pub currency: String,
    pub instructions: String,
}

impl From<BankTransferInstructions> for BankTransferInstructionsDto {
    fn from(v: BankTransferInstructions) -> Self {
        Self {
            account_holder: v.account_holder,
            bank_name: v.bank_name,
            iban: v.iban,
            bic: v.bic,
            reference: v.reference,
            amount_display: v.amount_display,
            currency: v.currency,
            instructions: v.instructions,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PlaceOrderResponseDto {
    pub order_id: Uuid,
    pub order_number: String,
    pub order_status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub fulfillment_status: FulfillmentStatus,
    pub grand_total: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub grand_total_display: String,
    /// One-time opaque guest order tracking token (stored hashed in PostgreSQL).
    pub tracking_token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub expires_at: Option<String>,
    /// Hosted PSP redirect URL (populated for Stripe Checkout Sessions; omitted for offline Bank Transfer).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bank_transfer_instructions: Option<BankTransferInstructionsDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shipping_description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickup_point_snapshot: Option<PickupPointSnapshotDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coupon_code: Option<String>,
    pub applied_rules: Vec<crate::promotions_dto::AppliedRuleDto>,
}

impl From<PlaceOrderOutput> for PlaceOrderResponseDto {
    fn from(v: PlaceOrderOutput) -> Self {
        Self {
            order_id: v.order_id,
            order_number: v.order_number,
            order_status: v.order_status,
            payment_status: v.payment_status,
            fulfillment_status: v.fulfillment_status,
            grand_total: v.grand_total,
            grand_total_display: v.grand_total_display,
            tracking_token: v.tracking_token,
            expires_at: v.expires_at.map(format_rfc3339),
            redirect_url: v.redirect_url,
            bank_transfer_instructions: v.bank_transfer_instructions.map(Into::into),
            shipping_description: v.shipping_description,
            pickup_point_snapshot: v.pickup_point_snapshot.map(Into::into),
            coupon_code: v.coupon_code,
            applied_rules: v.applied_rules.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreatePaymentAttemptRequestDto {
    /// Guest order tracking token returned by `POST /api/store/v1/checkout/place-order`.
    pub tracking_token: String,
    /// Payment provider code (`"stripe"`).
    #[schema(example = "stripe")]
    pub payment_provider_code: String,
    /// Optional explicit success redirect URL (defaults to the store's confirmation route).
    #[serde(default)]
    pub success_url: Option<String>,
    /// Optional explicit cancel redirect URL (defaults to the store's checkout retry route).
    #[serde(default)]
    pub cancel_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PaymentAttemptResponseDto {
    pub order_id: Uuid,
    pub order_number: String,
    pub order_payment_id: Uuid,
    pub attempt_number: i32,
    pub provider_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_transaction_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub session_expires_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub order_expires_at: Option<String>,
}

impl From<PaymentAttemptOutput> for PaymentAttemptResponseDto {
    fn from(v: PaymentAttemptOutput) -> Self {
        Self {
            order_id: v.order_id,
            order_number: v.order_number,
            order_payment_id: v.order_payment_id,
            attempt_number: v.attempt_number,
            provider_code: v.provider_code,
            provider_transaction_id: v.provider_transaction_id,
            redirect_url: v.redirect_url,
            session_expires_at: v.session_expires_at.map(format_rfc3339),
            order_expires_at: v.order_expires_at.map(format_rfc3339),
        }
    }
}

// ============================================================================
// Admin DTOs
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdminOrderViewDto {
    All,
    NeedsAction,
    AwaitingPayment,
    ToShip,
    OnHold,
    Canceled,
}

impl From<AdminOrderViewDto> for AdminOrderView {
    fn from(v: AdminOrderViewDto) -> Self {
        match v {
            AdminOrderViewDto::All => Self::All,
            AdminOrderViewDto::NeedsAction => Self::NeedsAction,
            AdminOrderViewDto::AwaitingPayment => Self::AwaitingPayment,
            AdminOrderViewDto::ToShip => Self::ToShip,
            AdminOrderViewDto::OnHold => Self::OnHold,
            AdminOrderViewDto::Canceled => Self::Canceled,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdminOrderSortDto {
    Newest,
    Oldest,
    TotalDesc,
    TotalAsc,
}

impl From<AdminOrderSortDto> for AdminOrderSort {
    fn from(v: AdminOrderSortDto) -> Self {
        match v {
            AdminOrderSortDto::Newest => Self::Newest,
            AdminOrderSortDto::Oldest => Self::Oldest,
            AdminOrderSortDto::TotalDesc => Self::TotalDesc,
            AdminOrderSortDto::TotalAsc => Self::TotalAsc,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderViewCountsDto {
    #[schema(example = 42)]
    pub all: i64,
    #[schema(example = 4)]
    pub needs_action: i64,
    #[schema(example = 3)]
    pub awaiting_payment: i64,
    #[schema(example = 1)]
    pub to_ship: i64,
    #[schema(example = 1)]
    pub on_hold: i64,
    #[schema(example = 2)]
    pub canceled: i64,
}

impl From<AdminOrderViewCounts> for AdminOrderViewCountsDto {
    fn from(v: AdminOrderViewCounts) -> Self {
        Self {
            all: v.all,
            needs_action: v.needs_action,
            awaiting_payment: v.awaiting_payment,
            to_ship: v.to_ship,
            on_hold: v.on_hold,
            canceled: v.canceled,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderSummaryDto {
    pub id: Uuid,
    #[schema(example = "ORD-2026-000124")]
    pub order_number: String,
    #[schema(example = "camille.laurent@exemple.fr")]
    pub customer_email: String,
    #[schema(example = "Camille")]
    pub customer_first_name: String,
    #[schema(example = "Laurent")]
    pub customer_last_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "Atelier Nord SAS")]
    pub buyer_company_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "892345678")]
    pub buyer_siren: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "Virement bancaire")]
    pub payment_method_title: Option<String>,
    pub order_status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub fulfillment_status: FulfillmentStatus,
    pub next_action: OrderNextAction,
    pub grand_total: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub grand_total_display: String,
    pub total_paid: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub total_paid_display: String,
    /// `true` when at least one `payment_refunds` anomaly/refund record exists for this order.
    pub has_payment_anomaly: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub expires_at: Option<String>,
    #[schema(format = DateTime)]
    pub created_at: String,
}

impl From<AdminOrderSummary> for AdminOrderSummaryDto {
    fn from(v: AdminOrderSummary) -> Self {
        Self {
            id: v.id,
            order_number: v.order_number,
            customer_email: v.customer_email,
            customer_first_name: v.customer_first_name,
            customer_last_name: v.customer_last_name,
            buyer_company_name: v.buyer_company_name,
            buyer_siren: v.buyer_siren,
            payment_method_title: v.payment_method_title,
            order_status: v.order_status,
            payment_status: v.payment_status,
            fulfillment_status: v.fulfillment_status,
            next_action: v.next_action,
            grand_total: v.grand_total,
            grand_total_display: v.grand_total_display,
            total_paid: v.total_paid,
            total_paid_display: v.total_paid_display,
            has_payment_anomaly: v.has_payment_anomaly,
            expires_at: v.expires_at.map(format_rfc3339),
            created_at: format_rfc3339(v.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderListResponseDto {
    pub items: Vec<AdminOrderSummaryDto>,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderItemDto {
    pub id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_id: Option<Uuid>,
    #[schema(value_type = crate::catalog_dto::ProductTypeDto)]
    pub product_type: String,
    pub sku: String,
    pub product_name: String,
    pub qty_ordered: String,
    pub qty_invoiced: String,
    pub qty_shipped: String,
    pub qty_refunded: String,
    pub qty_canceled: String,
    /// Physical quantity still eligible for shipment after credit memo stock releases.
    pub qty_shippable: String,
    pub unit_price_excl_tax: Money,
    pub unit_price_incl_tax: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub unit_price_incl_tax_display: String,
    pub tax_rate_percent: String,
    #[schema(example = "5,5\u{202F}%")]
    pub rate_display: String,
    pub row_discount_amount: Money,
    pub row_tax_amount: Money,
    pub row_total_excl_tax: Money,
    pub row_total_incl_tax: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub row_total_incl_tax_display: String,
    pub selected_options: Vec<SelectedVariantOptionDto>,
    /// Announced reductions frozen on this line, with the 30-day prior price they start from, in
    /// the order they applied. Empty for any other line.
    pub cart_reductions: Vec<crate::promotions_dto::CartReductionDto>,
    /// Photo frozen with the line; absent once the merchant deleted it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
}

impl From<AdminOrderItemView> for AdminOrderItemDto {
    fn from(v: AdminOrderItemView) -> Self {
        Self {
            id: v.id,
            product_id: v.product_id,
            product_type: v.product_type,
            sku: v.sku,
            product_name: v.product_name,
            qty_ordered: v.qty_ordered,
            qty_invoiced: v.qty_invoiced,
            qty_shipped: v.qty_shipped,
            qty_refunded: v.qty_refunded,
            qty_canceled: v.qty_canceled,
            qty_shippable: v.qty_shippable,
            unit_price_excl_tax: v.unit_price_excl_tax,
            unit_price_incl_tax: v.unit_price_incl_tax,
            unit_price_incl_tax_display: v.unit_price_incl_tax_display,
            tax_rate_percent: v.tax_rate_percent,
            rate_display: v.rate_display,
            row_discount_amount: v.row_discount_amount,
            row_tax_amount: v.row_tax_amount,
            row_total_excl_tax: v.row_total_excl_tax,
            row_total_incl_tax: v.row_total_incl_tax,
            row_total_incl_tax_display: v.row_total_incl_tax_display,
            selected_options: v.selected_options.into_iter().map(Into::into).collect(),
            cart_reductions: v.cart_reductions.into_iter().map(Into::into).collect(),
            image_url: v.image_url,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderPaymentDto {
    pub id: Uuid,
    pub attempt_number: i32,
    pub provider_code: String,
    pub method_title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_transaction_id: Option<String>,
    pub currency_code: CurrencyCode,
    pub amount_authorized: Money,
    pub amount_captured: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub amount_captured_display: String,
    pub amount_refunded: Money,
    pub status: OrderPaymentStatus,
    #[schema(format = DateTime)]
    pub created_at: String,
}

impl From<AdminOrderPaymentView> for AdminOrderPaymentDto {
    fn from(v: AdminOrderPaymentView) -> Self {
        Self {
            id: v.id,
            attempt_number: v.attempt_number,
            provider_code: v.provider_code,
            method_title: v.method_title,
            provider_transaction_id: v.provider_transaction_id,
            currency_code: v.currency_code,
            amount_authorized: v.amount_authorized,
            amount_captured: v.amount_captured,
            amount_captured_display: v.amount_captured_display,
            amount_refunded: v.amount_refunded,
            status: v.status,
            created_at: format_rfc3339(v.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderStatusHistoryDto {
    pub id: Uuid,
    pub order_status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub fulfillment_status: FulfillmentStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by_admin_id: Option<Uuid>,
    /// Human-readable actor name (`"Camille Dupont"`, `"Boutique"`, or `"Système"`).
    #[schema(example = "Système")]
    pub actor_display: String,
    #[schema(format = DateTime)]
    pub created_at: String,
}

impl From<AdminOrderStatusHistoryView> for AdminOrderStatusHistoryDto {
    fn from(v: AdminOrderStatusHistoryView) -> Self {
        Self {
            id: v.id,
            order_status: v.order_status,
            payment_status: v.payment_status,
            fulfillment_status: v.fulfillment_status,
            comment: v.comment,
            created_by_admin_id: v.created_by_admin_id,
            actor_display: v.actor_display,
            created_at: format_rfc3339(v.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminPaymentRefundDto {
    pub id: Uuid,
    pub order_payment_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credit_memo_id: Option<Uuid>,
    pub provider_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_refund_id: Option<String>,
    pub currency_code: CurrencyCode,
    pub amount: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub amount_display: String,
    #[schema(example = "pending")]
    pub status: PaymentRefundStatus,
    /// Whether `POST /payment-refunds/{id}/mark-succeeded` is allowed: bank-transfer refunds that
    /// are not yet settled, and PSP refunds the worker marked `failed`. A PSP refund still
    /// `pending` is being executed by the worker and returns `409 refund_in_progress_at_provider`.
    pub can_mark_succeeded: bool,
    #[schema(value_type = Object)]
    pub metadata: serde_json::Value,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[schema(format = DateTime)]
    pub updated_at: String,
}

impl From<AdminPaymentRefundView> for AdminPaymentRefundDto {
    fn from(v: AdminPaymentRefundView) -> Self {
        Self {
            id: v.id,
            order_payment_id: v.order_payment_id,
            credit_memo_id: v.credit_memo_id,
            provider_code: v.provider_code,
            provider_refund_id: v.provider_refund_id,
            currency_code: v.currency_code,
            amount: v.amount,
            amount_display: v.amount_display,
            status: v.status,
            can_mark_succeeded: v.can_mark_succeeded,
            metadata: v.metadata,
            created_at: format_rfc3339(v.created_at),
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOrderDetailDto {
    pub id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdrawal_references: Option<Vec<Uuid>>,
    #[schema(example = "ORD-2026-000124")]
    pub order_number: String,
    #[schema(example = "Boutique France")]
    pub store_name: String,
    pub is_guest_order: bool,
    pub customer_email: String,
    pub customer_first_name: String,
    pub customer_last_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buyer_company_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buyer_siren: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buyer_vat_number: Option<String>,
    pub order_status: OrderStatus,
    pub payment_status: PaymentStatus,
    pub fulfillment_status: FulfillmentStatus,
    pub next_action: OrderNextAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub expires_at: Option<String>,
    #[schema(format = DateTime)]
    pub terms_accepted_at: String,
    pub terms_version: String,
    #[schema(format = DateTime)]
    pub retention_until: String,
    pub currency_code: CurrencyCode,
    #[schema(value_type = Object)]
    pub billing_address_snapshot: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<Object>)]
    pub shipping_address_snapshot: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shipping_carrier_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shipping_method_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shipping_description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickup_point_snapshot: Option<PickupPointSnapshotDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coupon_code: Option<String>,
    pub applied_rules: Vec<crate::promotions_dto::AppliedRuleDto>,
    #[schema(value_type = Object)]
    pub contract_snapshot: serde_json::Value,
    pub tax_breakdown_snapshot: Vec<AdminOrderTaxBreakdownEntryDto>,
    pub subtotal_excl_tax: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub subtotal_excl_tax_display: String,
    pub subtotal_incl_tax: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub subtotal_incl_tax_display: String,
    pub discount_amount: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub discount_amount_display: String,
    pub shipping_excl_tax: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub shipping_excl_tax_display: String,
    pub shipping_incl_tax: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub shipping_incl_tax_display: String,
    pub tax_amount: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub tax_amount_display: String,
    pub grand_total: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub grand_total_display: String,
    pub total_paid: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub total_paid_display: String,
    #[schema(example = "79,90\u{202F}€")]
    pub amount_due_display: String,
    pub total_refunded: Money,
    #[schema(example = "79,90\u{202F}€")]
    pub total_refunded_display: String,
    pub has_payment_anomaly: bool,
    #[serde(default)]
    #[schema(value_type = Object)]
    pub extension_data: serde_json::Value,
    pub items: Vec<AdminOrderItemDto>,
    pub payments: Vec<AdminOrderPaymentDto>,
    pub refunds: Vec<AdminPaymentRefundDto>,
    pub history: Vec<AdminOrderStatusHistoryDto>,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[schema(format = DateTime)]
    pub updated_at: String,
}

impl From<AdminOrderDetail> for AdminOrderDetailDto {
    fn from(v: AdminOrderDetail) -> Self {
        Self {
            id: v.id,
            withdrawal_references: None,
            order_number: v.order_number,
            store_name: v.store_name,
            is_guest_order: v.is_guest_order,
            customer_email: v.customer_email,
            customer_first_name: v.customer_first_name,
            customer_last_name: v.customer_last_name,
            buyer_company_name: v.buyer_company_name,
            buyer_siren: v.buyer_siren,
            buyer_vat_number: v.buyer_vat_number,
            order_status: v.order_status,
            payment_status: v.payment_status,
            fulfillment_status: v.fulfillment_status,
            next_action: v.next_action,
            expires_at: v.expires_at.map(format_rfc3339),
            terms_accepted_at: format_rfc3339(v.terms_accepted_at),
            terms_version: v.terms_version,
            retention_until: format_rfc3339(v.retention_until),
            currency_code: v.currency_code,
            billing_address_snapshot: v.billing_address_snapshot,
            shipping_address_snapshot: v.shipping_address_snapshot,
            shipping_carrier_code: v.shipping_carrier_code,
            shipping_method_code: v.shipping_method_code,
            shipping_description: v.shipping_description,
            pickup_point_snapshot: v.pickup_point_snapshot.map(Into::into),
            coupon_code: v.coupon_code,
            applied_rules: v.applied_rules.into_iter().map(Into::into).collect(),
            contract_snapshot: v.contract_snapshot,
            tax_breakdown_snapshot: v
                .tax_breakdown_snapshot
                .into_iter()
                .map(Into::into)
                .collect(),
            subtotal_excl_tax: v.subtotal_excl_tax,
            subtotal_excl_tax_display: v.subtotal_excl_tax_display,
            subtotal_incl_tax: v.subtotal_incl_tax,
            subtotal_incl_tax_display: v.subtotal_incl_tax_display,
            discount_amount: v.discount_amount,
            discount_amount_display: v.discount_amount_display,
            shipping_excl_tax: v.shipping_excl_tax,
            shipping_excl_tax_display: v.shipping_excl_tax_display,
            shipping_incl_tax: v.shipping_incl_tax,
            shipping_incl_tax_display: v.shipping_incl_tax_display,
            tax_amount: v.tax_amount,
            tax_amount_display: v.tax_amount_display,
            grand_total: v.grand_total,
            grand_total_display: v.grand_total_display,
            total_paid: v.total_paid,
            total_paid_display: v.total_paid_display,
            amount_due_display: v.amount_due_display,
            total_refunded: v.total_refunded,
            total_refunded_display: v.total_refunded_display,
            has_payment_anomaly: v.has_payment_anomaly,
            extension_data: v.extension_data,
            items: v.items.into_iter().map(Into::into).collect(),
            payments: v.payments.into_iter().map(Into::into).collect(),
            refunds: v.refunds.into_iter().map(Into::into).collect(),
            history: v.history.into_iter().map(Into::into).collect(),
            created_at: format_rfc3339(v.created_at),
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ConfirmBankTransferRequestDto {
    /// Exact amount received on the merchant bank account (must match `order.grand_total`).
    pub received_amount: Money,
    /// Optional bank statement wire reference.
    #[serde(default)]
    pub bank_reference: Option<String>,
    /// Optional RFC 3339 timestamp when funds were received.
    #[serde(default)]
    #[schema(format = DateTime)]
    pub received_at: Option<String>,
    /// Optional audit comment appended to `order_status_history`.
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct CancelOrderRequestDto {
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct HoldOrderRequestDto {
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct TransitionOrderAxesRequestDto {
    #[serde(default)]
    pub order_status: Option<OrderStatus>,
    #[serde(default)]
    pub fulfillment_status: Option<FulfillmentStatus>,
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AddOrderCommentRequestDto {
    pub comment: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RecordLateWireRefundRequestDto {
    pub received_amount: Money,
    /// Mandatory bank statement reference of the late wire (idempotency key per order, `C4`).
    pub bank_reference: String,
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct MarkPaymentRefundSucceededRequestDto {
    #[serde(default)]
    pub provider_refund_id: Option<String>,
    #[serde(default)]
    pub comment: Option<String>,
}

// ============================================================================
// Sprint 2 Admin Auth, Scopes & Declarative Config DTOs
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminLoginRequestDto {
    #[schema(example = "admin@gelyan.local")]
    pub email: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminUserDto {
    pub id: Uuid,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub role_code: String,
    pub is_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub last_login_at: Option<String>,
    #[schema(format = DateTime)]
    pub created_at: String,
}

impl From<AdminUserView> for AdminUserDto {
    fn from(v: AdminUserView) -> Self {
        Self {
            id: v.id,
            email: v.email,
            first_name: v.first_name,
            last_name: v.last_name,
            role_code: v.role_code,
            is_active: v.is_active,
            last_login_at: v.last_login_at.map(format_rfc3339),
            created_at: format_rfc3339(v.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminAuthResponseDto {
    pub admin: AdminUserDto,
    #[schema(format = DateTime)]
    pub session_expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminScopeStoreDto {
    pub id: Uuid,
    pub channel_id: Uuid,
    #[schema(example = "fr")]
    pub code: String,
    #[schema(example = "Boutique France")]
    pub name: String,
    #[schema(example = "fr-FR")]
    pub locale: String,
    #[schema(example = "https://boutique.exemple.fr")]
    pub base_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_category_id: Option<Uuid>,
    pub is_default: bool,
    pub is_active: bool,
}

impl From<AdminScopeStore> for AdminScopeStoreDto {
    fn from(v: AdminScopeStore) -> Self {
        Self {
            id: v.id,
            channel_id: v.channel_id,
            code: v.code,
            name: v.name,
            locale: v.locale,
            base_url: v.base_url,
            root_category_id: v.root_category_id,
            is_default: v.is_default,
            is_active: v.is_active,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminScopeChannelDto {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub base_currency: String,
    pub default_country: String,
    pub is_active: bool,
    /// Whether the channel's catalogue prices include VAT.
    pub default_tax_included: bool,
    /// IANA time zone of the channel's legal entity (Admin wall-clock dates are entered in it).
    #[schema(example = "Europe/Paris")]
    pub timezone: String,
    pub stores: Vec<AdminScopeStoreDto>,
}

impl From<AdminScopeChannel> for AdminScopeChannelDto {
    fn from(v: AdminScopeChannel) -> Self {
        Self {
            id: v.id,
            code: v.code,
            name: v.name,
            base_currency: v.base_currency,
            default_country: v.default_country,
            is_active: v.is_active,
            default_tax_included: v.default_tax_included,
            timezone: v.timezone,
            stores: v.stores.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminScopesResponseDto {
    pub channels: Vec<AdminScopeChannelDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminConfigSchemaResponseDto {
    pub sections: Vec<ConfigSectionSchemaWithMetadata>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConfigValueSourceDto {
    Store,
    Channel,
    Global,
    Default,
    Unset,
}

impl From<ConfigValueSource> for ConfigValueSourceDto {
    fn from(v: ConfigValueSource) -> Self {
        match v {
            ConfigValueSource::Store => Self::Store,
            ConfigValueSource::Channel => Self::Channel,
            ConfigValueSource::Global => Self::Global,
            ConfigValueSource::Default => Self::Default,
            ConfigValueSource::Unset => Self::Unset,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ResolvedConfigEntryDto {
    pub module_id: String,
    pub path: String,
    pub field_type: ConfigFieldType,
    /// Effective non-secret value (always omitted/`null` for `Secret` fields).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    pub is_secret: bool,
    /// Indicates whether an encrypted secret is stored at the effective scope.
    pub secret_configured: bool,
    pub source: ConfigValueSourceDto,
    pub is_inherited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub updated_at: Option<String>,
}

impl From<ResolvedConfigEntry> for ResolvedConfigEntryDto {
    fn from(v: ResolvedConfigEntry) -> Self {
        Self {
            module_id: v.module_id,
            path: v.path,
            field_type: v.field_type,
            value: v.value,
            is_secret: v.is_secret,
            secret_configured: v.secret_configured,
            source: v.source.into(),
            is_inherited: v.is_inherited,
            updated_at: v.updated_at.map(format_rfc3339),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminConfigValuesResponseDto {
    pub scope_type: ScopeLevel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<Uuid>,
    pub values: Vec<ResolvedConfigEntryDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ConfigValueUpdateDto {
    pub module_id: String,
    pub path: String,
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    /// When `true`, deletes the override at the target scope so it inherits from parent/default.
    #[serde(default)]
    pub inherit: bool,
}

impl From<ConfigValueUpdateDto> for ConfigValueUpdate {
    fn from(v: ConfigValueUpdateDto) -> Self {
        Self {
            module_id: v.module_id,
            path: v.path,
            value: v.value,
            inherit: v.inherit,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateAdminConfigValuesRequestDto {
    pub scope_type: ScopeLevel,
    #[serde(default)]
    pub scope_id: Option<Uuid>,
    pub updates: Vec<ConfigValueUpdateDto>,
}

// ============================================================================
// Sprint 4 EN 16931 VAT Rules, EU OSS Tracker & Art. 293 B DTOs
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminTaxRuleDto {
    pub id: Uuid,
    pub product_tax_class_id: Uuid,
    pub product_tax_class_code: String,
    pub product_tax_class_name: String,
    pub customer_tax_class_id: Uuid,
    pub customer_tax_class_code: String,
    pub customer_tax_class_name: String,
    #[schema(example = "FR")]
    pub country_code: String,
    pub region_code: String,
    pub postcode_pattern: String,
    /// VAT rate percentage serialized strictly as 4-decimal string (e.g. `"20.0000"`).
    #[schema(example = "20.0000")]
    pub rate: String,
    /// Server-formatted `fr-FR` VAT rate display string (e.g. `"20\u{202F}%"`, `"5,5\u{202F}%"`).
    #[schema(example = "5,5\u{202F}%")]
    pub rate_display: String,
    /// Number of non-archived products currently assigned to this rule's product tax class.
    #[schema(example = 14)]
    pub product_count: i64,
    pub name: String,
    pub priority: i32,
    #[schema(format = DateTime)]
    pub valid_from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub valid_to: Option<String>,
    #[schema(format = DateTime)]
    pub created_at: String,
}

impl From<TaxRuleView> for AdminTaxRuleDto {
    fn from(v: TaxRuleView) -> Self {
        Self {
            id: v.id,
            product_tax_class_id: v.product_tax_class_id,
            product_tax_class_code: v.product_tax_class_code,
            product_tax_class_name: v.product_tax_class_name,
            customer_tax_class_id: v.customer_tax_class_id,
            customer_tax_class_code: v.customer_tax_class_code,
            customer_tax_class_name: v.customer_tax_class_name,
            country_code: v.country_code,
            region_code: v.region_code,
            postcode_pattern: v.postcode_pattern,
            rate: v.rate,
            rate_display: v.rate_display,
            product_count: v.product_count,
            name: v.name,
            priority: v.priority,
            valid_from: format_rfc3339(v.valid_from),
            valid_to: v.valid_to.map(format_rfc3339),
            created_at: format_rfc3339(v.created_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminTaxRulesResponseDto {
    pub items: Vec<AdminTaxRuleDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateAdminTaxRuleRequestDto {
    pub product_tax_class_id: Uuid,
    pub customer_tax_class_id: Uuid,
    #[schema(example = "DE")]
    pub country_code: String,
    #[serde(default)]
    pub region_code: String,
    #[serde(default)]
    pub postcode_pattern: String,
    /// VAT rate percentage as decimal string (e.g. `"19.0000"`).
    #[schema(example = "19.0000")]
    pub rate: String,
    #[schema(example = "DE MwSt Standard 19%")]
    pub name: String,
    #[serde(default)]
    pub priority: i32,
    #[schema(format = DateTime)]
    pub valid_from: String,
    #[serde(default)]
    #[schema(format = DateTime)]
    pub valid_to: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateAdminTaxRuleRequestDto {
    #[serde(default)]
    pub rate: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub priority: Option<i32>,
    #[serde(default)]
    #[schema(format = DateTime)]
    pub valid_from: Option<String>,
    #[serde(default)]
    #[schema(format = DateTime)]
    pub valid_to: Option<String>,
    #[serde(default)]
    pub clear_valid_to: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OssAlertLevelDto {
    None,
    Warning80,
    Exceeded100,
}

impl From<OssAlertLevel> for OssAlertLevelDto {
    fn from(v: OssAlertLevel) -> Self {
        match v {
            OssAlertLevel::None => Self::None,
            OssAlertLevel::Warning80 => Self::Warning80,
            OssAlertLevel::Exceeded100 => Self::Exceeded100,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOssLegalEntityStatusDto {
    pub legal_entity_id: Uuid,
    pub legal_entity_code: String,
    pub legal_entity_name: String,
    pub origin_country: String,
    pub timezone: String,
    pub is_vat_exempt: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vat_exemption_mention: Option<String>,
    pub oss_opted_in: bool,
    pub current_year: i16,
    pub previous_year: i16,
    pub previous_year_total_eur: Money,
    pub previous_year_total_display: String,
    pub current_year_total_eur: Money,
    pub current_year_total_display: String,
    pub threshold_eur: Money,
    pub threshold_display: String,
    #[schema(example = "42.50")]
    pub percent_of_threshold: String,
    pub alert_level: OssAlertLevelDto,
    pub oss_active: bool,
    pub qualifying_orders_previous_year: i64,
    pub qualifying_orders_current_year: i64,
}

impl From<OssLegalEntityStatusView> for AdminOssLegalEntityStatusDto {
    fn from(v: OssLegalEntityStatusView) -> Self {
        Self {
            legal_entity_id: v.legal_entity_id,
            legal_entity_code: v.legal_entity_code,
            legal_entity_name: v.legal_entity_name,
            origin_country: v.origin_country,
            timezone: v.timezone,
            is_vat_exempt: v.is_vat_exempt,
            vat_exemption_mention: v.vat_exemption_mention,
            oss_opted_in: v.oss_opted_in,
            current_year: v.current_year,
            previous_year: v.previous_year,
            previous_year_total_eur: v.previous_year_total_eur,
            previous_year_total_display: v.previous_year_total_display,
            current_year_total_eur: v.current_year_total_eur,
            current_year_total_display: v.current_year_total_display,
            threshold_eur: v.threshold_eur,
            threshold_display: v.threshold_display,
            percent_of_threshold: v.percent_of_threshold,
            alert_level: v.alert_level.into(),
            oss_active: v.oss_active,
            qualifying_orders_previous_year: v.qualifying_orders_previous_year,
            qualifying_orders_current_year: v.qualifying_orders_current_year,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminOssStatusResponseDto {
    pub items: Vec<AdminOssLegalEntityStatusDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateLegalEntityTaxRegimeRequestDto {
    pub is_vat_exempt: bool,
    #[serde(default)]
    pub vat_exemption_mention: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminLegalEntityTaxRegimeDto {
    pub id: Uuid,
    pub code: String,
    pub legal_name: String,
    pub is_vat_exempt: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vat_exemption_mention: Option<String>,
    #[schema(format = DateTime)]
    pub updated_at: String,
}

impl From<LegalEntityTaxRegimeView> for AdminLegalEntityTaxRegimeDto {
    fn from(v: LegalEntityTaxRegimeView) -> Self {
        Self {
            id: v.id,
            code: v.code,
            legal_name: v.legal_name,
            is_vat_exempt: v.is_vat_exempt,
            vat_exemption_mention: v.vat_exemption_mention,
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ScheduleTaxRateChangeRequestDto {
    /// New VAT rate percentage as a decimal string (e.g. `"7.0000"` or `"7"`).
    #[schema(example = "7.0000")]
    pub new_rate: String,
    /// Local calendar date (`YYYY-MM-DD`) in `Europe/Paris` when the new rate takes effect at `00:00:00`.
    #[schema(format = Date, example = "2028-01-01")]
    pub effective_from: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ScheduledTaxRateChangeResponseDto {
    pub closed_rule: AdminTaxRuleDto,
    pub scheduled_rule: AdminTaxRuleDto,
}

impl From<ScheduledTaxRateChangeView> for ScheduledTaxRateChangeResponseDto {
    fn from(v: ScheduledTaxRateChangeView) -> Self {
        Self {
            closed_rule: v.closed_rule.into(),
            scheduled_rule: v.scheduled_rule.into(),
        }
    }
}

// ============================================================================
// Sprint 5 Admin Dashboard DTOs (`GET /api/admin/v1/dashboard`)
// ============================================================================

/// Why a payment anomaly alert was raised (`docs/specs/checkout-and-payment-state-machine.md §6.6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaymentAlertReasonDto {
    LateWebhookAfterExpiry,
    Overpayment,
    CurrencyMismatch,
    UnsupportedSettledCurrency,
    UntrackedProviderRefund,
    RefundFailed,
    CreditMemoRefundUnknown,
    PaidOrderItemsCanceled,
    Other,
}

impl From<PaymentAlertReason> for PaymentAlertReasonDto {
    fn from(v: PaymentAlertReason) -> Self {
        match v {
            PaymentAlertReason::LateWebhookAfterExpiry => Self::LateWebhookAfterExpiry,
            PaymentAlertReason::Overpayment => Self::Overpayment,
            PaymentAlertReason::CurrencyMismatch => Self::CurrencyMismatch,
            PaymentAlertReason::UnsupportedSettledCurrency => Self::UnsupportedSettledCurrency,
            PaymentAlertReason::UntrackedProviderRefund => Self::UntrackedProviderRefund,
            PaymentAlertReason::RefundFailed => Self::RefundFailed,
            PaymentAlertReason::CreditMemoRefundUnknown => Self::CreditMemoRefundUnknown,
            PaymentAlertReason::PaidOrderItemsCanceled => Self::PaidOrderItemsCanceled,
            PaymentAlertReason::Other => Self::Other,
        }
    }
}

/// Persisted payment anomaly alert, acknowledgeable from the Admin.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminPaymentAlertDto {
    pub id: Uuid,
    pub reason: PaymentAlertReasonDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "ORD-2026-000042")]
    pub order_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payment_refund_id: Option<Uuid>,
    /// Amount of the linked refund, formatted for the order's store locale.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "95,80\u{202F}€")]
    pub amount_display: Option<String>,
    #[schema(format = DateTime)]
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub acknowledged_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "Claire Moreau")]
    pub acknowledged_by_display: Option<String>,
}

impl From<AdminPaymentAlertView> for AdminPaymentAlertDto {
    fn from(v: AdminPaymentAlertView) -> Self {
        Self {
            id: v.id,
            reason: v.reason.into(),
            order_id: v.order_id,
            order_number: v.order_number,
            payment_refund_id: v.payment_refund_id,
            amount_display: v.amount_display,
            created_at: format_rfc3339(v.created_at),
            acknowledged_at: v.acknowledged_at.map(format_rfc3339),
            acknowledged_by_display: v.acknowledged_by_display,
        }
    }
}

/// Page of payment anomaly alerts plus the install-wide open count.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminPaymentAlertListDto {
    pub items: Vec<AdminPaymentAlertDto>,
    #[schema(example = 1)]
    pub open_total: i64,
}

/// Which payment anomaly alerts to list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaymentAlertStatusFilterDto {
    #[default]
    Open,
    All,
}

impl From<PaymentAlertStatusFilterDto> for PaymentAlertStatusFilter {
    fn from(v: PaymentAlertStatusFilterDto) -> Self {
        match v {
            PaymentAlertStatusFilterDto::Open => Self::Open,
            PaymentAlertStatusFilterDto::All => Self::All,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminDashboardTodoItemDto {
    pub next_action: OrderNextAction,
    pub order_id: Uuid,
    #[schema(example = "ORD-2026-000124")]
    pub order_number: String,
    #[schema(example = "Atelier Nord SAS (Camille Laurent)")]
    pub customer_display: String,
    #[schema(example = "189,00\u{202F}€")]
    pub amount_display: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub deadline_at: Option<String>,
    #[schema(example = "Virement bancaire attendu · 189,00\u{202F}€")]
    pub detail: String,
}

impl From<AdminDashboardTodoItem> for AdminDashboardTodoItemDto {
    fn from(v: AdminDashboardTodoItem) -> Self {
        Self {
            next_action: v.next_action,
            order_id: v.order_id,
            order_number: v.order_number,
            customer_display: v.customer_display,
            amount_display: v.amount_display,
            deadline_at: v.deadline_at.map(format_rfc3339),
            detail: v.detail,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminDashboardCurrencyActivityDto {
    pub currency_code: CurrencyCode,
    #[schema(example = "1\u{202F}420,50\u{202F}€")]
    pub revenue_display: String,
    #[schema(example = "101,46\u{202F}€")]
    pub average_basket_display: String,
    pub orders_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminDashboardActivity7dDto {
    /// Orders settled within the last 168 hours, net of recorded refunds.
    pub by_currency: Vec<AdminDashboardCurrencyActivityDto>,
    #[schema(example = 14)]
    pub orders_count: i64,
    #[schema(example = "2.1")]
    pub items_per_order: String,
    #[schema(example = "2,1")]
    pub items_per_order_display: String,
    /// Currently outstanding, including orders created before the window.
    #[schema(example = 2)]
    pub pending_bank_transfers: i64,
    #[schema(example = 1)]
    pub open_stripe_sessions: i64,
}

impl From<AdminDashboardActivity7d> for AdminDashboardActivity7dDto {
    fn from(v: AdminDashboardActivity7d) -> Self {
        Self {
            by_currency: v
                .by_currency
                .into_iter()
                .map(|row| AdminDashboardCurrencyActivityDto {
                    currency_code: row.currency_code,
                    revenue_display: row.revenue_display,
                    average_basket_display: row.average_basket_display,
                    orders_count: row.orders_count,
                })
                .collect(),
            orders_count: v.orders_count,
            items_per_order: v.items_per_order,
            items_per_order_display: v.items_per_order_display,
            pending_bank_transfers: v.pending_bank_transfers,
            open_stripe_sessions: v.open_stripe_sessions,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminDashboardLowStockItemDto {
    pub product_id: Uuid,
    #[schema(example = "HOODIE-ESS-NOIR")]
    pub sku: String,
    #[schema(example = "Hoodie Essentiel Kopang — Noir")]
    pub name: String,
    #[schema(example = "3")]
    pub available_qty: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "5")]
    pub low_stock_threshold: Option<String>,
}

impl From<AdminDashboardLowStockItem> for AdminDashboardLowStockItemDto {
    fn from(v: AdminDashboardLowStockItem) -> Self {
        Self {
            product_id: v.product_id,
            sku: v.sku,
            name: v.name,
            available_qty: v.available_qty,
            low_stock_threshold: v.low_stock_threshold,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminDashboardIncompleteProductDto {
    pub product_id: Uuid,
    #[schema(example = "CAP-GRANITE")]
    pub sku: String,
    #[schema(example = "Casquette Granite")]
    pub name: String,
    pub completeness_issues: Vec<ProductCompletenessIssueDto>,
}

impl From<AdminDashboardIncompleteProduct> for AdminDashboardIncompleteProductDto {
    fn from(v: AdminDashboardIncompleteProduct) -> Self {
        Self {
            product_id: v.product_id,
            sku: v.sku,
            name: v.name,
            completeness_issues: v.completeness_issues.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchServiceStatusDto {
    Ok,
    Lagging,
    Down,
}

impl From<SearchServiceStatus> for SearchServiceStatusDto {
    fn from(v: SearchServiceStatus) -> Self {
        match v {
            SearchServiceStatus::Ok => Self::Ok,
            SearchServiceStatus::Lagging => Self::Lagging,
            SearchServiceStatus::Down => Self::Down,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminDashboardSearchServiceDto {
    pub status: SearchServiceStatusDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub last_synced_at: Option<String>,
    #[schema(example = 0)]
    pub pending_jobs: i64,
}

impl From<AdminDashboardSearchService> for AdminDashboardSearchServiceDto {
    fn from(v: AdminDashboardSearchService) -> Self {
        Self {
            status: v.status.into(),
            last_synced_at: v.last_synced_at.map(format_rfc3339),
            pending_jobs: v.pending_jobs,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkerServiceStatusDto {
    Ok,
    Stalled,
    Starting,
    Disabled,
}

impl From<WorkerServiceStatus> for WorkerServiceStatusDto {
    fn from(v: WorkerServiceStatus) -> Self {
        match v {
            WorkerServiceStatus::Ok => Self::Ok,
            WorkerServiceStatus::Stalled => Self::Stalled,
            WorkerServiceStatus::Starting => Self::Starting,
            WorkerServiceStatus::Disabled => Self::Disabled,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminDashboardWorkerServiceDto {
    pub status: WorkerServiceStatusDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub last_heartbeat_at: Option<String>,
}

impl From<AdminDashboardWorkerService> for AdminDashboardWorkerServiceDto {
    fn from(v: AdminDashboardWorkerService) -> Self {
        Self {
            status: v.status.into(),
            last_heartbeat_at: v.last_heartbeat_at.map(format_rfc3339),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StripeServiceModeDto {
    Disabled,
    Test,
    Live,
    Mixed,
    Unavailable,
}

impl From<StripeServiceMode> for StripeServiceModeDto {
    fn from(v: StripeServiceMode) -> Self {
        match v {
            StripeServiceMode::Disabled => Self::Disabled,
            StripeServiceMode::Test => Self::Test,
            StripeServiceMode::Live => Self::Live,
            StripeServiceMode::Mixed => Self::Mixed,
            StripeServiceMode::Unavailable => Self::Unavailable,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminDashboardServicesDto {
    pub search: AdminDashboardSearchServiceDto,
    pub worker: AdminDashboardWorkerServiceDto,
    pub stripe_mode: StripeServiceModeDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(format = DateTime)]
    pub last_webhook_at: Option<String>,
}

impl From<AdminDashboardServices> for AdminDashboardServicesDto {
    fn from(v: AdminDashboardServices) -> Self {
        Self {
            search: v.search.into(),
            worker: v.worker.into(),
            stripe_mode: v.stripe_mode.into(),
            last_webhook_at: v.last_webhook_at.map(format_rfc3339),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminDashboardDto {
    pub demo_mode: bool,
    pub todo: Vec<AdminDashboardTodoItemDto>,
    #[schema(example = 4)]
    pub todo_total: i64,
    pub activity_7d: AdminDashboardActivity7dDto,
    pub recent_orders: Vec<AdminOrderSummaryDto>,
    pub oss: Vec<AdminOssLegalEntityStatusDto>,
    pub low_stock: Vec<AdminDashboardLowStockItemDto>,
    pub incomplete_products: Vec<AdminDashboardIncompleteProductDto>,
    /// Newest unacknowledged payment anomaly alerts (at most 5).
    pub payment_alerts: Vec<AdminPaymentAlertDto>,
    /// Install-wide count of unacknowledged payment anomaly alerts.
    #[schema(example = 1)]
    pub payment_alerts_open: i64,
    /// Legal entities whose generated legal blocks still miss a field (empty in demo mode).
    #[serde(default)]
    pub legal_alerts: Vec<AdminLegalAlertDto>,
    pub services: AdminDashboardServicesDto,
}

/// One missing seller field of a legal entity.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSellerGapDto {
    pub field: String,
    pub label: String,
}

/// Seller fields still missing for one legal entity (P1.4g dashboard alert).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminLegalAlertDto {
    pub legal_entity_id: Uuid,
    pub legal_entity_name: String,
    pub missing_fields: Vec<AdminSellerGapDto>,
}

impl From<gelyan_core::dashboard::AdminLegalAlertView> for AdminLegalAlertDto {
    fn from(v: gelyan_core::dashboard::AdminLegalAlertView) -> Self {
        Self {
            legal_entity_id: v.legal_entity_id,
            legal_entity_name: v.legal_entity_name,
            missing_fields: v
                .missing_fields
                .into_iter()
                .map(|g| AdminSellerGapDto {
                    field: g.field,
                    label: g.label,
                })
                .collect(),
        }
    }
}

impl From<AdminDashboardView> for AdminDashboardDto {
    fn from(v: AdminDashboardView) -> Self {
        Self {
            demo_mode: v.demo_mode,
            todo: v.todo.into_iter().map(Into::into).collect(),
            todo_total: v.todo_total,
            activity_7d: v.activity_7d.into(),
            recent_orders: v.recent_orders.into_iter().map(Into::into).collect(),
            oss: v.oss.into_iter().map(Into::into).collect(),
            low_stock: v.low_stock.into_iter().map(Into::into).collect(),
            incomplete_products: v.incomplete_products.into_iter().map(Into::into).collect(),
            payment_alerts: v.payment_alerts.into_iter().map(Into::into).collect(),
            payment_alerts_open: v.payment_alerts_open,
            legal_alerts: v.legal_alerts.into_iter().map(Into::into).collect(),
            services: v.services.into(),
        }
    }
}
