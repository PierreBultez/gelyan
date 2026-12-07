use gelyan_types::{
    Address, ConfigFieldSchema, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchema, ConfigSelectOption, CurrencyCode, FulfillmentStatus, GelyanError, Money,
    OrderNextAction, OrderPaymentStatus, OrderStatus, PaymentStatus, ProblemDetails, Scope,
    ScopeLevel, VatCategoryCode,
};
use utoipa::OpenApi;

use crate::admin;
use crate::admin_catalog;
use crate::catalog_dto::{
    AdminAttributeDefinitionDto, AdminAttributeListResponseDto, AdminAttributeOptionDto,
    AdminAttributeSetDto, AdminAttributeSetItemDto, AdminAttributeSetItemInputDto,
    AdminAttributeSetListResponseDto, AdminCategoryDetailDto, AdminCategoryTreeNodeDto,
    AdminCategoryTreeResponseDto, AdminPriceHistoryDto, AdminProductActivePromotionDto,
    AdminProductCategoryLinkDto, AdminProductChannelDto, AdminProductChannelInputDto,
    AdminProductDetailDto, AdminProductInventoryDto, AdminProductInventoryInputDto,
    AdminProductListResponseDto, AdminProductMediaListResponseDto, AdminProductPriceDto,
    AdminProductPromotionDto, AdminProductStockStateDto, AdminProductSummaryDto,
    AdminProductTranslationDto, AdminProductTranslationInputDto, AdminProductViewCountsDto,
    AdminProductViewDto, AdminTaxClassDto, AdminTaxClassesResponseDto,
    CreateAdminAttributeOptionRequestDto, CreateAdminAttributeRequestDto,
    CreateAdminAttributeSetRequestDto, CreateAdminCategoryRequestDto,
    CreateAdminProductPriceRequestDto, CreateAdminProductPromotionRequestDto,
    CreateAdminProductRequestDto, MoveAdminCategoryRequestDto, OmnibusReferenceDto,
    ProductCompletenessIssueDto, ProductMediaDto, ReorderAdminProductMediaRequestDto,
    SetStoreRootCategoryRequestDto, StorefrontCategoryDetailDto, StorefrontSearchHitDto,
    StorefrontSearchResponseDto, UnitPriceDisplayDto, UpdateAdminAttributeOptionRequestDto,
    UpdateAdminAttributeRequestDto, UpdateAdminAttributeSetRequestDto,
    UpdateAdminCategoryRequestDto, UpdateAdminProductMediaRequestDto, UpdateAdminProductRequestDto,
    UploadAdminProductMediaFormDto,
};
use crate::dto::{
    AddCartItemRequestDto, AddOrderCommentRequestDto, AdminAuthResponseDto,
    AdminConfigSchemaResponseDto, AdminConfigValuesResponseDto, AdminDashboardActivity7dDto,
    AdminDashboardDto, AdminDashboardIncompleteProductDto, AdminDashboardLowStockItemDto,
    AdminDashboardSearchServiceDto, AdminDashboardServicesDto, AdminDashboardTodoItemDto,
    AdminDashboardWorkerServiceDto, AdminLegalEntityTaxRegimeDto, AdminLoginRequestDto,
    AdminOrderDetailDto, AdminOrderItemDto, AdminOrderListResponseDto, AdminOrderPaymentDto,
    AdminOrderSortDto, AdminOrderStatusHistoryDto, AdminOrderSummaryDto, AdminOrderViewCountsDto,
    AdminOrderViewDto, AdminOssLegalEntityStatusDto, AdminOssStatusResponseDto,
    AdminPaymentRefundDto, AdminScopeChannelDto, AdminScopeStoreDto, AdminScopesResponseDto,
    AdminTaxRuleDto, AdminTaxRulesResponseDto, AdminUserDto, BankTransferInstructionsDto,
    CancelOrderRequestDto, CartDto, CartItemDto, CartResponseDto, CartShippingRatesResponseDto,
    ConfigValueSourceDto, ConfigValueUpdateDto, ConfirmBankTransferRequestDto,
    CreateAdminTaxRuleRequestDto, CreatePaymentAttemptRequestDto, HoldOrderRequestDto,
    MarkPaymentRefundSucceededRequestDto, OssAlertLevelDto, PaymentAttemptResponseDto,
    PlaceOrderRequestDto, PlaceOrderResponseDto, RecordLateWireRefundRequestDto,
    ResolveRouteResponseDto, ResolvedConfigEntryDto, ScheduleTaxRateChangeRequestDto,
    ScheduledTaxRateChangeResponseDto, SearchServiceStatusDto, SelectCartShippingRequestDto,
    ShippingRateOptionDto, StorefrontBootstrapDto, StorefrontCountryDto,
    StorefrontProductDetailDto, StorefrontProductSummaryDto, StorefrontTierPriceDto,
    StripeServiceModeDto, TaxBreakdownEntryDto, TransitionOrderAxesRequestDto,
    UpdateAdminConfigValuesRequestDto, UpdateAdminTaxRuleRequestDto,
    UpdateCartDestinationRequestDto, UpdateCartItemRequestDto,
    UpdateLegalEntityTaxRegimeRequestDto, WorkerServiceStatusDto,
};
use crate::health::{self, HealthResponse};
use crate::storefront;

/// Gelyan OpenAPI 3.1 specification generated at compile time via `utoipa` 6.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Gelyan API",
        description = "Gelyan open-source e-commerce engine REST API (Storefront, Search, Admin Auth, Multi-Scope Config, Hybrid Catalog, Categories, Omnibus Pricing, Media, and Orders).",
        license(name = "MIT OR Apache-2.0")
    ),
    paths(
        health::get_health,
        storefront::get_bootstrap,
        storefront::resolve_path,
        storefront::search_products,
        storefront::get_cart,
        storefront::patch_cart_destination,
        storefront::get_cart_shipping_rates,
        storefront::patch_cart_shipping,
        storefront::post_cart_item,
        storefront::patch_cart_item,
        storefront::delete_cart_item,
        storefront::post_place_order,
        storefront::post_order_payment_attempt,
        admin::post_login,
        admin::post_logout,
        admin::get_me,
        admin::get_dashboard,
        admin::list_scopes,
        admin::get_config_schema,
        admin::get_config_values,
        admin::put_config_values,
        admin::list_orders,
        admin::get_order_view_counts,
        admin::export_orders_csv,
        admin::get_order,
        admin::post_confirm_bank_transfer,
        admin::post_cancel_order,
        admin::post_hold_order,
        admin::post_unhold_order,
        admin::post_transition_order,
        admin::post_order_comment,
        admin::post_late_wire_refund,
        admin::post_mark_payment_refund_succeeded,
        admin::get_tax_rules,
        admin::post_tax_rule,
        admin::patch_tax_rule,
        admin::delete_tax_rule_handler,
        admin::post_schedule_tax_rate_change,
        admin::get_oss_status,
        admin::patch_legal_entity_tax_regime,
        admin_catalog::list_tax_classes_handler,
        admin_catalog::list_attributes,
        admin_catalog::get_attribute,
        admin_catalog::post_attribute,
        admin_catalog::patch_attribute,
        admin_catalog::delete_attribute,
        admin_catalog::post_attribute_option,
        admin_catalog::patch_attribute_option,
        admin_catalog::delete_attribute_option_handler,
        admin_catalog::list_attribute_sets_handler,
        admin_catalog::get_attribute_set_handler,
        admin_catalog::post_attribute_set,
        admin_catalog::patch_attribute_set,
        admin_catalog::delete_attribute_set_handler,
        admin_catalog::get_category_tree_handler,
        admin_catalog::post_category,
        admin_catalog::patch_category,
        admin_catalog::post_move_category,
        admin_catalog::delete_category_handler,
        admin_catalog::put_store_root_category,
        admin_catalog::list_products,
        admin_catalog::get_product_view_counts,
        admin_catalog::get_product,
        admin_catalog::post_product,
        admin_catalog::patch_product,
        admin_catalog::post_archive_product,
        admin_catalog::delete_product,
        admin_catalog::post_product_price,
        admin_catalog::delete_product_price_handler,
        admin_catalog::post_product_promotion,
        admin_catalog::delete_product_promotion_handler,
        admin_catalog::post_product_media,
        admin_catalog::patch_product_media,
        admin_catalog::put_reorder_product_media,
        admin_catalog::delete_product_media_handler,
    ),
    components(
        schemas(
            HealthResponse,
            Money,
            CurrencyCode,
            Address,
            OrderStatus,
            PaymentStatus,
            FulfillmentStatus,
            OrderPaymentStatus,
            OrderNextAction,
            VatCategoryCode,
            ProblemDetails,
            Scope,
            ScopeLevel,
            ConfigSectionCategory,
            ConfigI18nText,
            ConfigSectionSchema,
            ConfigFieldSchema,
            ConfigFieldType,
            ConfigSelectOption,
            OmnibusReferenceDto,
            UnitPriceDisplayDto,
            ProductMediaDto,
            StorefrontBootstrapDto,
            StorefrontCountryDto,
            StorefrontProductSummaryDto,
            StorefrontProductDetailDto,
            StorefrontTierPriceDto,
            StorefrontCategoryDetailDto,
            StorefrontSearchHitDto,
            StorefrontSearchResponseDto,
            ResolveRouteResponseDto,
            TaxBreakdownEntryDto,
            CartItemDto,
            CartDto,
            CartResponseDto,
            UpdateCartDestinationRequestDto,
            ShippingRateOptionDto,
            CartShippingRatesResponseDto,
            SelectCartShippingRequestDto,
            AddCartItemRequestDto,
            UpdateCartItemRequestDto,
            PlaceOrderRequestDto,
            BankTransferInstructionsDto,
            PlaceOrderResponseDto,
            CreatePaymentAttemptRequestDto,
            PaymentAttemptResponseDto,
            AdminLoginRequestDto,
            AdminUserDto,
            AdminAuthResponseDto,
            AdminScopeStoreDto,
            AdminScopeChannelDto,
            AdminScopesResponseDto,
            AdminConfigSchemaResponseDto,
            ConfigValueSourceDto,
            ResolvedConfigEntryDto,
            AdminConfigValuesResponseDto,
            ConfigValueUpdateDto,
            UpdateAdminConfigValuesRequestDto,
            AdminOrderViewDto,
            AdminOrderSortDto,
            AdminOrderViewCountsDto,
            AdminOrderSummaryDto,
            AdminOrderListResponseDto,
            AdminOrderItemDto,
            AdminOrderPaymentDto,
            AdminPaymentRefundDto,
            AdminOrderStatusHistoryDto,
            AdminOrderDetailDto,
            ConfirmBankTransferRequestDto,
            CancelOrderRequestDto,
            HoldOrderRequestDto,
            TransitionOrderAxesRequestDto,
            AddOrderCommentRequestDto,
            RecordLateWireRefundRequestDto,
            MarkPaymentRefundSucceededRequestDto,
            AdminTaxRuleDto,
            AdminTaxRulesResponseDto,
            CreateAdminTaxRuleRequestDto,
            UpdateAdminTaxRuleRequestDto,
            ScheduleTaxRateChangeRequestDto,
            ScheduledTaxRateChangeResponseDto,
            OssAlertLevelDto,
            AdminOssLegalEntityStatusDto,
            AdminOssStatusResponseDto,
            UpdateLegalEntityTaxRegimeRequestDto,
            AdminLegalEntityTaxRegimeDto,
            AdminDashboardTodoItemDto,
            AdminDashboardActivity7dDto,
            AdminDashboardLowStockItemDto,
            AdminDashboardIncompleteProductDto,
            SearchServiceStatusDto,
            AdminDashboardSearchServiceDto,
            WorkerServiceStatusDto,
            AdminDashboardWorkerServiceDto,
            StripeServiceModeDto,
            AdminDashboardServicesDto,
            AdminDashboardDto,
            AdminTaxClassDto,
            AdminTaxClassesResponseDto,
            AdminAttributeOptionDto,
            AdminAttributeDefinitionDto,
            AdminAttributeListResponseDto,
            CreateAdminAttributeRequestDto,
            UpdateAdminAttributeRequestDto,
            CreateAdminAttributeOptionRequestDto,
            UpdateAdminAttributeOptionRequestDto,
            AdminAttributeSetItemDto,
            AdminAttributeSetDto,
            AdminAttributeSetListResponseDto,
            AdminAttributeSetItemInputDto,
            CreateAdminAttributeSetRequestDto,
            UpdateAdminAttributeSetRequestDto,
            AdminCategoryTreeNodeDto,
            AdminCategoryTreeResponseDto,
            AdminCategoryDetailDto,
            CreateAdminCategoryRequestDto,
            UpdateAdminCategoryRequestDto,
            MoveAdminCategoryRequestDto,
            SetStoreRootCategoryRequestDto,
            AdminProductChannelDto,
            AdminProductTranslationDto,
            AdminProductCategoryLinkDto,
            AdminProductInventoryDto,
            AdminProductPriceDto,
            AdminProductPromotionDto,
            AdminPriceHistoryDto,
            ProductCompletenessIssueDto,
            AdminProductActivePromotionDto,
            AdminProductStockStateDto,
            AdminProductViewDto,
            AdminProductViewCountsDto,
            AdminProductSummaryDto,
            AdminProductListResponseDto,
            AdminProductDetailDto,
            AdminProductChannelInputDto,
            AdminProductTranslationInputDto,
            AdminProductInventoryInputDto,
            CreateAdminProductPriceRequestDto,
            CreateAdminProductPromotionRequestDto,
            CreateAdminProductRequestDto,
            UpdateAdminProductRequestDto,
            UpdateAdminProductMediaRequestDto,
            UploadAdminProductMediaFormDto,
            ReorderAdminProductMediaRequestDto,
            AdminProductMediaListResponseDto,
        )
    ),
    tags(
        (name = "system", description = "Liveness, readiness, and service diagnostics"),
        (name = "storefront", description = "Cookieless storefront discovery, search, guest cart, and checkout"),
        (name = "admin", description = "Authenticated back-office API (Argon2id sessions, CSRF guard, multi-scope config, hybrid catalog, categories, Omnibus pricing, media, and orders)")
    )
)]
pub struct ApiDoc;

/// Render the OpenAPI 3.1 specification as pretty-printed JSON.
pub fn openapi_json() -> Result<String, GelyanError> {
    ApiDoc::openapi()
        .to_pretty_json()
        .map_err(|err| GelyanError::Internal {
            message: format!("failed to serialize OpenAPI JSON: {err}"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openapi_declares_money_amount_strictly_as_string_and_exposes_sprint3_paths() {
        let json_str = openapi_json().expect("openapi_json must succeed");
        let doc: serde_json::Value = serde_json::from_str(&json_str).expect("valid JSON");

        assert_eq!(
            doc["info"]["version"],
            serde_json::json!(env!("CARGO_PKG_VERSION"))
        );
        assert!(doc["paths"]["/health"]["get"].is_object());
        assert!(doc["paths"]["/api/store/v1/bootstrap"]["get"].is_object());
        assert!(doc["paths"]["/api/store/v1/resolve"]["get"].is_object());
        assert!(doc["paths"]["/api/store/v1/search"]["get"].is_object());
        assert!(doc["paths"]["/api/store/v1/cart"]["get"].is_object());
        assert!(doc["paths"]["/api/admin/v1/attributes"]["get"].is_object());
        assert!(doc["paths"]["/api/admin/v1/attribute-sets"]["get"].is_object());
        assert!(doc["paths"]["/api/admin/v1/categories/tree"]["get"].is_object());
        assert!(doc["paths"]["/api/admin/v1/categories/{id}/move"]["post"].is_object());
        assert!(doc["paths"]["/api/admin/v1/products"]["get"].is_object());
        assert!(doc["paths"]["/api/admin/v1/products/{id}/prices"]["post"].is_object());
        assert!(doc["paths"]["/api/admin/v1/products/{id}/promotions"]["post"].is_object());
        assert!(doc["paths"]["/api/admin/v1/products/{id}/media"]["post"].is_object());
        assert!(doc["paths"]["/api/admin/v1/products/{id}/media/reorder"]["put"].is_object());
        assert_eq!(
            doc["components"]["schemas"]["Money"]["properties"]["amount"]["type"],
            serde_json::json!("string")
        );
        assert_eq!(
            doc["components"]["schemas"]["ProblemDetails"]["allOf"][1]["properties"]["type"]["example"],
            serde_json::json!("urn:gelyan:error:not_found")
        );
    }
}
