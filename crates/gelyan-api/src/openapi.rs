use gelyan_types::{
    Address, ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, ConfigSelectOptionWithMetadata, CurrencyCode,
    FulfillmentStatus, GelyanError, Money, OrderNextAction, OrderPaymentStatus, OrderStatus,
    PaymentRefundStatus, PaymentStatus, ProblemDetails, Scope, ScopeLevel, VatCategoryCode,
};
use utoipa::OpenApi;

use crate::admin;
use crate::admin_catalog;
use crate::admin_cms;
use crate::admin_invoicing;
use crate::admin_kulamail;
use crate::admin_labels;
use crate::admin_mail;
use crate::admin_promotions;
use crate::catalog_dto::{
    AdminAttributeDefinitionDto, AdminAttributeListResponseDto, AdminAttributeOptionDto,
    AdminAttributeSetDto, AdminAttributeSetItemDto, AdminAttributeSetItemInputDto,
    AdminAttributeSetListResponseDto, AdminCategoryDetailDto, AdminCategoryTreeNodeDto,
    AdminCategoryTreeResponseDto, AdminInheritedGpsrDto, AdminPriceHistoryDto,
    AdminProductActivePromotionDto, AdminProductCategoryLinkDto, AdminProductChannelDto,
    AdminProductChannelInputDto, AdminProductDetailDto, AdminProductInventoryDto,
    AdminProductInventoryInputDto, AdminProductListResponseDto, AdminProductMediaListResponseDto,
    AdminProductPriceDto, AdminProductPromotionDto, AdminProductStockStateDto,
    AdminProductSummaryDto, AdminProductTranslationDto, AdminProductTranslationInputDto,
    AdminProductVariantSummaryDto, AdminProductVariantsResponseDto, AdminProductViewCountsDto,
    AdminProductViewDto, AdminTaxClassDto, AdminTaxClassesResponseDto, AdminVariantAxesResponseDto,
    AdminVariantAxisDto, AttachProductVariantsRequestDto, AttachableVariantCandidateDto,
    AttachableVariantCandidatesResponseDto, CreateAdminAttributeOptionRequestDto,
    CreateAdminAttributeRequestDto, CreateAdminAttributeSetRequestDto,
    CreateAdminCategoryRequestDto, CreateAdminProductPriceRequestDto,
    CreateAdminProductPromotionRequestDto, CreateAdminProductRequestDto,
    GenerateVariantAxisInputDto, GenerateVariantsRequestDto, GenerateVariantsResponseDto,
    MoveAdminCategoryRequestDto, OmnibusReferenceDto, ProductCompletenessIssueDto, ProductMediaDto,
    ProductMediaVariantDto, ReorderAdminProductMediaRequestDto, SetProductVariantAxesRequestDto,
    SetStoreRootCategoryRequestDto, StorefrontCategoryDetailDto, StorefrontSearchHitDto,
    StorefrontSearchResponseDto, UnitPriceDisplayDto, UpdateAdminAttributeOptionRequestDto,
    UpdateAdminAttributeRequestDto, UpdateAdminAttributeSetRequestDto,
    UpdateAdminCategoryRequestDto, UpdateAdminProductMediaRequestDto, UpdateAdminProductRequestDto,
    UploadAdminProductMediaFormDto, UploadSwatchImageFormDto, VariantAxisInputDto,
    VariantGenerationOverrideDto, VariantImageRuleDto, VariantPriceRuleDto, VariantStockRuleDto,
    VariantWeightRuleDto,
};
use crate::contact::{ContactFormTokenDto, ContactMessageAcceptedDto, ContactMessageRequestDto};
use crate::dto::{
    AddCartItemRequestDto, AddOrderCommentRequestDto, AdminAuthResponseDto,
    AdminConfigSchemaResponseDto, AdminConfigValuesResponseDto, AdminDashboardActivity7dDto,
    AdminDashboardCurrencyActivityDto, AdminDashboardDto, AdminDashboardIncompleteProductDto,
    AdminDashboardLowStockItemDto, AdminDashboardSearchServiceDto, AdminDashboardServicesDto,
    AdminDashboardTodoItemDto, AdminDashboardWorkerServiceDto, AdminLegalAlertDto,
    AdminLegalEntityTaxRegimeDto, AdminLoginRequestDto, AdminOrderDetailDto, AdminOrderItemDto,
    AdminOrderListResponseDto, AdminOrderPaymentDto, AdminOrderSortDto, AdminOrderStatusHistoryDto,
    AdminOrderSummaryDto, AdminOrderTaxBreakdownEntryDto, AdminOrderViewCountsDto,
    AdminOrderViewDto, AdminOssLegalEntityStatusDto, AdminOssStatusResponseDto,
    AdminPaymentAlertDto, AdminPaymentAlertListDto, AdminPaymentRefundDto,
    AdminPickupCarrierStatusDto, AdminPickupCarrierTestResponseDto,
    AdminPickupCarriersStatusResponseDto, AdminScopeChannelDto, AdminScopeStoreDto,
    AdminScopesResponseDto, AdminSellerGapDto, AdminTaxRuleDto, AdminTaxRulesResponseDto,
    AdminUserDto, BankTransferInstructionsDto, CancelOrderRequestDto, CartDto, CartItemDto,
    CartResponseDto, CartShippingRatesResponseDto, ConfigValueSourceDto, ConfigValueUpdateDto,
    ConfirmBankTransferRequestDto, CreateAdminTaxRuleRequestDto, CreatePaymentAttemptRequestDto,
    FormattedClosureDto, FormattedOpeningDayDto, HoldOrderRequestDto,
    MarkPaymentRefundSucceededRequestDto, OssAlertLevelDto, PaymentAlertReasonDto,
    PaymentAlertStatusFilterDto, PaymentAttemptResponseDto, PickupPointSearchItemDto,
    PickupPointSearchResponseDto, PickupPointSnapshotDto, PickupRecipientDto, PlaceOrderRequestDto,
    PlaceOrderResponseDto, RecordLateWireRefundRequestDto, ResolveRouteResponseDto,
    ResolvedConfigEntryDto, ScheduleTaxRateChangeRequestDto, ScheduledTaxRateChangeResponseDto,
    SearchServiceStatusDto, SelectCartShippingRequestDto, SelectedVariantOptionDto,
    ShippingRateOptionDto, StorefrontBootstrapDto, StorefrontCardSwatchOptionDto,
    StorefrontCmsPageDto, StorefrontConfigurableDataDto, StorefrontCountryDto,
    StorefrontProductCardSwatchesDto, StorefrontProductDetailDto, StorefrontProductSummaryDto,
    StorefrontProductVariantDto, StorefrontShippingMethodDto, StorefrontSwatchConfigDto,
    StorefrontSwatchVisualDto, StorefrontTierPriceDto, StorefrontVariantAxisDto,
    StorefrontVariantAxisOptionDto, StripeServiceModeDto, TaxBreakdownEntryDto,
    TransitionOrderAxesRequestDto, UpdateAdminConfigValuesRequestDto, UpdateAdminTaxRuleRequestDto,
    UpdateCartDestinationRequestDto, UpdateCartItemRequestDto,
    UpdateLegalEntityTaxRegimeRequestDto, WorkerServiceStatusDto,
};
use crate::health::{self, HealthResponse};
use crate::invoicing_dto::{
    AdminCreditMemoDetailDto, AdminCreditMemoItemDto, AdminCreditMemoListResponseDto,
    AdminCreditMemoRefundDto, AdminCreditMemoSummaryDto, AdminInvoiceDetailDto,
    AdminInvoiceItemDto, AdminInvoiceListResponseDto, AdminInvoiceSummaryDto,
    AdminOrderCreditMemosResponseDto, AdminOrderInvoicesResponseDto,
    AdminOrderShipmentsResponseDto, AdminShipmentDetailDto, AdminShipmentItemDto,
    AdminShipmentTrackDto, CancelAdminOrderItemsRequestDto, ConfirmPaymentRefundRequestDto,
    CreateAdminCreditMemoRequestDto, CreateAdminShipmentRequestDto, CreditMemoAdjustmentInputDto,
    CreditMemoItemInputDto, InvoiceItemInputDto, IssueAdminInvoiceRequestDto, RefundModeDto,
    ShipmentItemInputDto, ShipmentStatusDto, ShipmentTrackInputDto,
    TransitionAdminShipmentRequestDto,
};
use crate::labels_dto::{
    AdminLabelCapabilityDto, AdminLabelCarrierStatusDto, AdminLabelCarriersStatusResponseDto,
    AdminLabelPickupPointDto, AdminLabelRecipientDto, AdminShipmentLabelDto, BulkLabelOutcomeDto,
    BulkOrderLabelsRequestDto, BulkOrderLabelsResponseDto, CreateShipmentLabelRequestDto,
    RetryShipmentLabelRequestDto, ShipmentLabelFormatDto, ShipmentLabelStatusDto, VoidLabelModeDto,
    VoidShipmentLabelRequestDto,
};
use crate::mail_dto::{
    AdminMailContextDto, AdminMailHealthDto, AdminMailOutboxDetailDto, AdminMailOutboxItemDto,
    AdminMailOutboxListResponseDto, AdminMailOutboxSearchRequest, AdminMailRetryRequest,
};
use crate::promotions_dto::{
    AdminAnnouncedQualificationDto, AdminAttributeOptionConditionDto, AdminCouponBatchDto,
    AdminCouponBatchListResponseDto, AdminCustomerGroupDto, AdminCustomerGroupListResponseDto,
    AdminExcludedProductDto, AdminFreeShippingMethodDto, AdminProgressiveStepDto,
    AdminPublicationPreviewDto, AdminRuleConditionsDto, AdminRulePublicationDto,
    AdminRuleReferenceDto, AdminRuleReferenceListResponseDto, AdminSalesRuleCouponDto,
    AdminSalesRuleCouponListResponseDto, AdminSalesRuleDetailDto, AdminSalesRuleListResponseDto,
    AdminSalesRuleSummaryDto, AdminSimulatedOfferDto, AdminSimulationItemInputDto,
    AdminSimulationLineDto, AdminSimulationResultDto, AdminUnverifiedProductDto, AppliedRuleDto,
    ApplyCartCouponRequestDto, CartCouponStatusDto, CartReductionDto, CouponNotApplicableReasonDto,
    GenerateAdminCouponsRequestDto, PreviewAdminSalesRulePublicationRequestDto,
    SimulateAdminCartRulesRequestDto, UpsertAdminProgressiveStepDto,
    UpsertAdminSalesRuleRequestDto,
};
use crate::storefront;

struct AdminHttpContract;

impl utoipa::Modify for AdminHttpContract {
    fn modify(&self, document: &mut utoipa::openapi::OpenApi) {
        use utoipa::openapi::{
            Content, Ref, RefOr,
            header::HeaderBuilder,
            path::{ParameterBuilder, ParameterIn},
            response::ResponseBuilder,
            schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type},
            security::{ApiKey, ApiKeyValue, SecurityRequirement, SecurityScheme},
        };

        document
            .components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
                "adminSession",
                SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new(
                    crate::security::ADMIN_SESSION_COOKIE,
                ))),
            );

        let problem = |description: &str| {
            ResponseBuilder::new().description(description).content(
                "application/problem+json",
                Content::new(Some(Ref::from_schema_name("ProblemDetails"))),
            )
        };
        let header = |description: &str, value_type: Type| {
            HeaderBuilder::new()
                .description(Some(description))
                .schema(Some(ObjectBuilder::new().schema_type(value_type)))
                .build()
        };

        for (path, item) in &mut document.paths.paths {
            let swatch = path.ends_with("/swatch-image");
            let variants = path.ends_with("/variant-axes")
                || path.ends_with("/variants")
                || path.ends_with("/variants/generate")
                || path.ends_with("/variants/attach")
                || path.ends_with("/variants/{variant_id}")
                || path.ends_with("/attachable-candidates");
            let invoicing = path.starts_with("/api/admin/v1/")
                && [
                    "/shipments",
                    "/invoices",
                    "/credit-memos",
                    "/payment-refunds/",
                    "/cancel-items",
                    "/mail/",
                    "/shipping/pickup-carriers/",
                    "/marketing/",
                    "/customer-groups",
                ]
                .iter()
                .any(|segment| path.contains(segment));
            if swatch || variants || invoicing || path.starts_with("/api/admin/v1/privacy/") {
                for (operation, mutation, json_body, multipart) in [
                    (item.get.as_mut(), false, false, false),
                    (item.post.as_mut(), true, !swatch, swatch),
                    (item.put.as_mut(), true, true, false),
                    (item.delete.as_mut(), true, false, false),
                ] {
                    let Some(operation) = operation else { continue };
                    operation.security = Some(vec![SecurityRequirement::new(
                        "adminSession",
                        [] as [&str; 0],
                    )]);
                    if mutation {
                        operation.parameters.get_or_insert_with(Vec::new).push(
                            ParameterBuilder::new()
                                .name("X-Gelyan-Client")
                                .parameter_in(ParameterIn::Header)
                                .required(utoipa::openapi::Required::True)
                                .schema(Some(ObjectBuilder::new().schema_type(Type::String)))
                                .description(Some("Client identifier required for Admin mutations"))
                                .build()
                                .into(),
                        );
                    }
                    let responses = &mut operation.responses.responses;
                    responses
                        .entry("400".to_owned())
                        .or_insert_with(|| problem("Malformed request").build().into());
                    responses.entry("429".to_owned()).or_insert_with(|| {
                        problem("Request rate limit exceeded")
                            .header("Retry-After", header("Seconds until retry", Type::Integer))
                            .build()
                            .into()
                    });
                    if mutation {
                        responses.entry("403".to_owned()).or_insert_with(|| {
                            let description = if invoicing {
                                if path.contains("/shipments") {
                                    "urn:gelyan:error:csrf_header_missing"
                                } else {
                                    "urn:gelyan:error:csrf_header_missing or urn:gelyan:error:insufficient_role"
                                }
                            } else {
                                "Missing CSRF header or insufficient role"
                            };
                            problem(description)
                                .build()
                                .into()
                        });
                    }
                    if variants {
                        responses.entry("422".to_owned()).or_insert_with(|| {
                            problem("Product is not configurable or input is invalid")
                                .build()
                                .into()
                        });
                    }
                    if json_body && (!invoicing || operation.request_body.is_some()) {
                        responses
                            .entry("415".to_owned())
                            .or_insert_with(|| problem("Expected application/json").build().into());
                    }
                    if json_body || multipart {
                        responses.entry("413".to_owned()).or_insert_with(|| {
                            problem("Request body exceeds the allowed size")
                                .build()
                                .into()
                        });
                    }
                    if swatch || path.ends_with("/variants/generate") {
                        responses.entry("503".to_owned()).or_insert_with(|| {
                            problem("Media storage is unavailable").build().into()
                        });
                    }
                    if path.ends_with("export.csv")
                        && let Some(RefOr::T(response)) = responses.get_mut("200")
                    {
                        if let Some(RefOr::T(content)) = response.content.get_mut("text/csv") {
                            content.schema = Some(
                                ObjectBuilder::new()
                                    .schema_type(Type::String)
                                    .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
                                    .into(),
                            );
                        }
                        response.headers.insert(
                            "Content-Disposition".to_owned(),
                            header("Attachment filename", Type::String).into(),
                        );
                    }
                    for response in responses.values_mut() {
                        if let RefOr::T(response) = response {
                            response.headers.insert(
                                "Cache-Control".to_owned(),
                                header("no-store", Type::String).into(),
                            );
                        }
                    }
                }
                continue;
            }
            let operation = match path.as_str() {
                "/api/admin/v1/dashboard"
                | "/api/admin/v1/orders"
                | "/api/admin/v1/orders/{id}"
                | "/api/admin/v1/orders/view-counts"
                | "/api/admin/v1/orders/export.csv"
                | "/api/admin/v1/products"
                | "/api/admin/v1/products/{id}"
                | "/api/admin/v1/products/view-counts"
                | "/api/admin/v1/scopes"
                | "/api/admin/v1/config/schema" => item.get.as_mut(),
                "/api/admin/v1/tax-rules/{id}/schedule-rate-change" => item.post.as_mut(),
                _ => None,
            };
            let Some(operation) = operation else { continue };
            operation.security = Some(vec![SecurityRequirement::new(
                "adminSession",
                [] as [&str; 0],
            )]);
            let responses = &mut operation.responses.responses;
            responses.insert(
                "429".to_owned(),
                problem("Request rate or export concurrency limit exceeded")
                    .header("Retry-After", header("Seconds until retry", Type::Integer))
                    .build()
                    .into(),
            );
            if !matches!(
                path.as_str(),
                "/api/admin/v1/dashboard" | "/api/admin/v1/scopes" | "/api/admin/v1/config/schema"
            ) {
                responses.insert(
                    "400".to_owned(),
                    problem("Malformed path, query, or JSON input")
                        .build()
                        .into(),
                );
            }
            if path.ends_with("schedule-rate-change") {
                operation.parameters.get_or_insert_with(Vec::new).push(
                    ParameterBuilder::new()
                        .name("X-Gelyan-Client")
                        .parameter_in(ParameterIn::Header)
                        .required(utoipa::openapi::Required::True)
                        .schema(Some(ObjectBuilder::new().schema_type(Type::String)))
                        .description(Some("Client identifier required for Admin mutations"))
                        .build()
                        .into(),
                );
                responses.insert(
                    "415".to_owned(),
                    problem("Expected application/json").build().into(),
                );
            }
            if path.ends_with("export.csv") {
                responses.insert(
                    "503".to_owned(),
                    problem("Order export timed out before streaming")
                        .build()
                        .into(),
                );
                if let Some(RefOr::T(response)) = responses.get_mut("200") {
                    if let Some(RefOr::T(content)) = response.content.get_mut("text/csv") {
                        content.schema = Some(
                            ObjectBuilder::new()
                                .schema_type(Type::String)
                                .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
                                .into(),
                        );
                    }

                    response.headers.insert(
                        "Content-Disposition".to_owned(),
                        header("Attachment filename", Type::String).into(),
                    );
                    response.headers.insert(
                        "Cache-Control".to_owned(),
                        header("no-store", Type::String).into(),
                    );
                }
            }
        }
    }
}

/// Gelyan OpenAPI 3.1 specification generated at compile time via `utoipa` 6.
#[derive(OpenApi)]
#[openapi(
    modifiers(&AdminHttpContract),
    info(
        title = "Gelyan API",
        description = "Gelyan open-source e-commerce engine REST API (Storefront, Search, Admin Auth, Multi-Scope Config, Hybrid Catalog, Categories, Omnibus Pricing, Media, and Orders).",
        license(name = "MIT OR Apache-2.0")
    ),
    paths(
        health::get_health,
        storefront::get_bootstrap,
        crate::store_home::get_home,
        storefront::get_terms,
        crate::contact::get_contact_form_token,
        crate::contact::post_contact_message,
        crate::storefront_assets::get_robots_txt,
        crate::storefront_assets::get_sitemap_index,
        crate::storefront_assets::get_sitemap_child,
        crate::withdrawals::post_withdrawal,
        crate::withdrawals::list_withdrawals,
        crate::withdrawals::get_withdrawal,
        crate::withdrawals::match_withdrawal,
        crate::withdrawals::decide_withdrawal,
        crate::withdrawals::complete_withdrawal,
        crate::withdrawals::record_receipt_handoff,
        crate::privacy::post_privacy_request,
        crate::privacy::post_privacy_verification,
        crate::privacy::post_privacy_export_download,
        crate::privacy::get_privacy_access,
        crate::privacy::list_privacy_intake_stores,
        crate::privacy::list_privacy_requests,
        crate::privacy::post_assisted_privacy_request,
        crate::privacy::get_privacy_request,
        crate::privacy::post_privacy_resend,
        crate::privacy::post_privacy_verify,
        crate::privacy::post_privacy_verify_reply,
        crate::privacy::post_privacy_record_decision,
        crate::privacy::post_privacy_record_link,
        crate::privacy::post_privacy_extension,
        crate::privacy::post_privacy_export,
        crate::privacy::post_privacy_erasure,
        crate::privacy::post_privacy_extension_handoff,
        crate::privacy::post_privacy_message_retry,
        crate::privacy::post_privacy_notice,
        crate::privacy::post_privacy_close,
        crate::privacy::post_archive_lookup,
        crate::privacy::post_archive_document_download,
        crate::privacy::post_archive_exception,
        crate::privacy::post_close_archive_exception,
        crate::privacy::list_privacy_holds,
        crate::privacy::post_privacy_hold,
        crate::privacy::post_release_privacy_hold,
        crate::privacy::list_retention_policies,
        crate::privacy::put_retention_policy,
        crate::privacy::get_disposal_health,
        crate::privacy::list_privacy_grants,
        crate::privacy::post_privacy_grant,
        crate::privacy::post_revoke_privacy_grant,
        storefront::resolve_path,
        crate::listing::search_products,
        crate::listing::list_category_products,
        crate::listing::get_store_search,
        crate::listing::post_search_synonym,
        crate::listing::put_search_synonym,
        crate::listing::delete_search_synonym_handler,
        crate::listing::post_search_stop_word,
        crate::listing::delete_search_stop_word_handler,
        crate::listing::post_store_search_reindex,
        storefront::get_cart,
        storefront::patch_cart_destination,
        storefront::get_cart_shipping_rates,
        storefront::get_pickup_points,
        storefront::put_cart_shipping,
        storefront::post_cart_item,
        storefront::patch_cart_item,
        storefront::delete_cart_item,
        storefront::post_cart_coupon,
        storefront::delete_cart_coupon,
        storefront::post_place_order,
        storefront::post_order_payment_attempt,
        crate::customer::post_registration,
        crate::customer::post_email_verification,
        crate::customer::post_verification_resend,
        crate::customer::post_login,
        crate::customer::delete_session,
        crate::customer::post_password_reset,
        crate::customer::post_password_reset_confirm,
        crate::customer::get_me,
        crate::customer::patch_me,
        crate::customer::post_password_change,
        crate::customer::post_email_change,
        crate::customer::post_email_change_confirm,
        crate::customer::list_addresses,
        crate::customer::post_address,
        crate::customer::put_address,
        crate::customer::delete_address,
        crate::customer::post_address_default,
        crate::customer::list_orders,
        crate::customer::get_order,
        crate::customer::get_invoice_pdf,
        crate::customer::get_credit_memo_pdf,
        crate::customer::post_tracking_lookup,
        crate::customer::post_tracking_document,
        crate::customer::post_tracking_link,
        crate::admin_customers::list_customers,
        crate::admin_customers::get_customer,
        crate::admin_customers::post_customer_action,
        admin_cms::get_legal_info,
        admin_cms::put_legal_info,
        admin_cms::get_cms_pages,
        admin_cms::post_cms_page,
        admin_cms::get_cms_page_detail,
        admin_cms::post_cms_draft,
        admin_cms::post_cms_publish,
        admin_cms::post_cms_copy,
        admin_cms::patch_cms_page,
        admin_cms::get_admin_terms,
        admin_cms::post_terms_publication,
        admin_cms::get_contact_messages,
        admin_cms::post_contact_message_handled,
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
        admin::list_payment_alerts_handler,
        admin::post_acknowledge_payment_alert,
        admin::get_tax_rules,
        admin::post_tax_rule,
        admin::patch_tax_rule,
        admin::delete_tax_rule_handler,
        admin::post_schedule_tax_rate_change,
        admin::get_oss_status,
        admin::get_pickup_carriers_status,
        admin::post_test_pickup_carrier,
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
        admin_catalog::post_attribute_option_swatch_image,
        admin_catalog::delete_attribute_option_swatch_image_handler,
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
        crate::store_home::put_category_image,
        crate::store_home::delete_category_image_handler,
        crate::store_home::get_admin_store_home,
        crate::store_home::put_admin_store_home,
        crate::store_home::post_admin_store_home_media,
        crate::store_home::get_product_links,
        crate::store_home::put_product_links,
        admin_catalog::list_products,
        admin_catalog::get_product_view_counts,
        admin_catalog::get_product,
        admin_catalog::list_withdrawal_exclusion_reasons,
        admin_catalog::post_product,
        admin_catalog::patch_product,
        admin_catalog::post_archive_product,
        admin_catalog::delete_product,
        admin_catalog::post_product_price,
        admin_catalog::delete_product_price_handler,
        admin_catalog::post_product_promotion,
        admin_catalog::delete_product_promotion_handler,
        admin_catalog::post_product_media,
        crate::admin_catalog_import::post_catalog_import,
        crate::admin_catalog_import::list_catalog_imports,
        crate::admin_catalog_import::get_catalog_import,
        crate::admin_catalog_import::put_catalog_import_mappings,
        crate::admin_catalog_import::post_apply_catalog_import,
        crate::admin_catalog_import::post_resume_catalog_import,
        crate::admin_catalog_import::post_cancel_catalog_import,
        crate::admin_catalog_import::get_catalog_import_report,
        crate::admin_catalog_import::get_catalog_import_report_csv,
        admin_catalog::patch_product_media,
        admin_catalog::put_reorder_product_media,
        admin_catalog::delete_product_media_handler,
        admin_catalog::get_product_variants,
        admin_catalog::put_product_variant_axes,
        admin_catalog::post_generate_product_variants,
        admin_catalog::post_attach_product_variants,
        admin_catalog::delete_product_variant_handler,
        admin_catalog::get_attachable_variant_candidates,
        admin_invoicing::get_order_shipments,
        admin_invoicing::post_order_shipment,
        admin_invoicing::post_transition_shipment,
        admin_invoicing::post_shipment_track,
        admin_invoicing::delete_shipment_track_handler,
        admin_labels::post_shipment_label,
        admin_labels::post_shipment_label_retry,
        admin_labels::post_shipment_label_void,
        admin_labels::get_shipment_label_file,
        admin_labels::post_order_labels_bulk,
        admin_labels::get_label_carriers_status,
        admin_invoicing::get_invoices,
        admin_invoicing::get_order_invoices,
        admin_invoicing::post_order_invoice,
        admin_invoicing::get_invoice_detail,
        admin_invoicing::get_invoice_pdf,
        admin_invoicing::get_credit_memos,
        admin_invoicing::get_order_credit_memos,
        admin_invoicing::post_order_credit_memo,
        admin_invoicing::get_credit_memo_detail,
        admin_invoicing::get_credit_memo_pdf,
        admin_invoicing::post_confirm_payment_refund,
        admin_invoicing::post_retry_payment_refund,
        admin_invoicing::post_cancel_order_items,
        admin_mail::get_mail_outbox,
        admin_mail::post_search_mail_outbox,
        admin_mail::get_mail_health,
        admin_mail::get_mail_outbox_item,
        admin_mail::post_retry_mail_outbox_item,
        admin_kulamail::post_check_message,
        admin_kulamail::post_close_message,
        admin_kulamail::get_kulamail,
        admin_kulamail::post_connection,
        admin_kulamail::put_send_key,
        admin_kulamail::put_full_key,
        admin_kulamail::put_webhook_secret,
        admin_kulamail::post_webhook,
        admin_kulamail::get_domains,
        admin_kulamail::post_verify_domains,
        admin_kulamail::post_test,
        admin_kulamail::post_activate,
        admin_kulamail::post_retire,
        admin_promotions::list_admin_customer_groups,
        admin_promotions::list_sales_rules_handler,
        admin_promotions::post_sales_rule,
        admin_promotions::get_sales_rule_handler,
        admin_promotions::list_sales_rule_references_handler,
        admin_promotions::put_sales_rule,
        admin_promotions::delete_sales_rule_handler,
        admin_promotions::post_deactivate_sales_rule,
        admin_promotions::list_sales_rule_coupons_handler,
        admin_promotions::list_sales_rule_coupon_batches_handler,
        admin_promotions::post_generate_sales_rule_coupons,
        admin_promotions::get_preview_sales_rule_coupons,
        admin_promotions::get_sales_rule_coupon_batch_handler,
        admin_promotions::export_sales_rule_coupon_batch_csv,
        admin_promotions::post_simulate_sales_rules,
        admin_promotions::post_preview_sales_rule_publication,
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
            PaymentRefundStatus,
            OrderNextAction,
            VatCategoryCode,
            ProblemDetails,
            Scope,
            ScopeLevel,
            ConfigSectionCategory,
            ConfigI18nText,
            ConfigSectionSchemaWithMetadata,
            ConfigFieldSchemaWithMetadata,
            ConfigFieldType,
            ConfigSelectOptionWithMetadata,
            OmnibusReferenceDto,
            UnitPriceDisplayDto,
            ProductMediaDto,
            ProductMediaVariantDto,
            crate::admin_catalog_import::CatalogImportStatusDto,
            crate::admin_catalog_import::CatalogImportLanguageDto,
            crate::admin_catalog_import::CatalogImportWeightUnitDto,
            crate::admin_catalog_import::CatalogImportDateFormatDto,
            crate::admin_catalog_import::CatalogImportErrorHandlingDto,
            crate::admin_catalog_import::CatalogImportOptionsDto,
            crate::admin_catalog_import::CatalogImportMappingsDto,
            crate::admin_catalog_import::CatalogImportMappingNeedsDto,
            crate::admin_catalog_import::CatalogImportCountsDto,
            crate::admin_catalog_import::CatalogImportPreviewDto,
            crate::admin_catalog_import::CatalogImportCreatedProductDto,
            crate::admin_catalog_import::CatalogImportDto,
            crate::admin_catalog_import::CatalogImportListDto,
            crate::admin_catalog_import::UpdateCatalogImportMappingsDto,
            crate::admin_catalog_import::CatalogImportSeverityDto,
            crate::admin_catalog_import::CatalogImportReportEntryDto,
            crate::admin_catalog_import::CatalogImportReportPageDto,
            crate::admin_catalog_import::UploadCatalogImportFormDto,
            StorefrontBootstrapDto,
            crate::store_home::StoredImageDto,
            crate::store_home::MainMenuEntryDto,
            crate::store_home::MainMenuChildDto,
            crate::store_home::StorefrontHomeDto,
            crate::store_home::AdminHomeContentDto,
            crate::store_home::SaveHomeContentRequestDto,
            crate::store_home::StoreMediaDto,
            crate::store_home::UploadStoreImageFormDto,
            crate::store_home::AdminProductLinkDto,
            crate::store_home::SetProductLinksRequestDto,
            StorefrontShippingMethodDto,
            StorefrontCmsPageDto,
            AdminSellerGapDto,
            AdminLegalAlertDto,
            crate::admin_cms::SellerGapDto,
            crate::admin_cms::SellerInfoDto,
            crate::admin_cms::UpdateSellerInfoRequestDto,
            crate::admin_cms::CmsPageSummaryDto,
            crate::admin_cms::CmsPageVersionDto,
            crate::admin_cms::CmsPageDetailDto,
            crate::admin_cms::CreateCmsPageRequestDto,
            crate::admin_cms::CmsDraftRequestDto,
            crate::admin_cms::CmsPublishRequestDto,
            crate::admin_cms::UpdateCmsPageSettingsRequestDto,
            crate::admin_cms::AdminTermsDto,
            crate::admin_cms::PublishTermsRequestDto,
            crate::admin_cms::PublishedTermsDto,
            crate::admin_cms::ContactMessageDto,
            crate::admin_cms::ContactMessagePageDto,
            crate::admin_cms::ContactHandledRequestDto,
            ContactFormTokenDto,
            ContactMessageRequestDto,
            ContactMessageAcceptedDto,
            crate::dto::SellerNoticeDto,
            crate::dto::MediatorDto,
            crate::dto::StorefrontTermsDto,
            StorefrontSwatchConfigDto,
            StorefrontSwatchVisualDto,
            StorefrontCardSwatchOptionDto,
            StorefrontProductCardSwatchesDto,
            StorefrontVariantAxisOptionDto,
            StorefrontVariantAxisDto,
            StorefrontProductVariantDto,
            StorefrontConfigurableDataDto,
            StorefrontCountryDto,
            StorefrontProductSummaryDto,
            StorefrontProductDetailDto,
            StorefrontTierPriceDto,
            StorefrontCategoryDetailDto,
            StorefrontSearchHitDto,
            StorefrontSearchResponseDto,
            crate::listing::StorefrontListingDto,
            crate::dto::StorefrontListingFiltersDto,
            crate::listing::ListingKindDto,
            crate::listing::ListingSortDto,
            crate::listing::ListingFacetKindDto,
            crate::listing::ListingFacetOptionDto,
            crate::listing::ListingPriceFacetDto,
            crate::listing::ListingFacetDto,
            crate::listing::AppliedListingFilterDto,
            crate::listing::ListingSortOptionDto,
            crate::listing::ListingCategoryLinkDto,
            crate::listing::AdminSearchSynonymDto,
            crate::listing::AdminSearchReindexStateDto,
            crate::listing::AdminSearchReindexStatusDto,
            crate::listing::AdminStoreSearchVocabularyDto,
            crate::listing::AdminSearchSynonymRequestDto,
            crate::listing::AdminSearchStopWordRequestDto,
            crate::listing::AdminSearchStopWordDto,
            ResolveRouteResponseDto,
            TaxBreakdownEntryDto,
            SelectedVariantOptionDto,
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
            AdminOrderTaxBreakdownEntryDto,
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
            AdminDashboardCurrencyActivityDto,
            AdminDashboardLowStockItemDto,
            AdminDashboardIncompleteProductDto,
            SearchServiceStatusDto,
            AdminDashboardSearchServiceDto,
            WorkerServiceStatusDto,
            AdminDashboardWorkerServiceDto,
            StripeServiceModeDto,
            PaymentAlertReasonDto,
            PaymentAlertStatusFilterDto,
            AdminPaymentAlertDto,
            AdminPaymentAlertListDto,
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
            UploadSwatchImageFormDto,
            ReorderAdminProductMediaRequestDto,
            AdminProductMediaListResponseDto,
            AdminVariantAxisDto,
            AdminProductVariantSummaryDto,
            AdminInheritedGpsrDto,
            AdminProductVariantsResponseDto,
            AdminVariantAxesResponseDto,
            VariantAxisInputDto,
            SetProductVariantAxesRequestDto,
            GenerateVariantAxisInputDto,
            VariantPriceRuleDto,
            VariantStockRuleDto,
            VariantWeightRuleDto,
            VariantImageRuleDto,
            VariantGenerationOverrideDto,
            GenerateVariantsRequestDto,
            GenerateVariantsResponseDto,
            AttachProductVariantsRequestDto,
            AttachableVariantCandidateDto,
            AttachableVariantCandidatesResponseDto,
            ShipmentStatusDto,
            ShipmentItemInputDto,
            ShipmentTrackInputDto,
            CreateAdminShipmentRequestDto,
            TransitionAdminShipmentRequestDto,
            AdminShipmentItemDto,
            AdminShipmentTrackDto,
            AdminShipmentDetailDto,
            AdminShipmentLabelDto,
            AdminLabelCapabilityDto,
            AdminLabelRecipientDto,
            AdminLabelPickupPointDto,
            AdminLabelCarrierStatusDto,
            AdminLabelCarriersStatusResponseDto,
            BulkLabelOutcomeDto,
            BulkOrderLabelsRequestDto,
            BulkOrderLabelsResponseDto,
            CreateShipmentLabelRequestDto,
            RetryShipmentLabelRequestDto,
            VoidShipmentLabelRequestDto,
            VoidLabelModeDto,
            ShipmentLabelFormatDto,
            ShipmentLabelStatusDto,
            AdminOrderShipmentsResponseDto,
            CancelAdminOrderItemsRequestDto,
            InvoiceItemInputDto,
            IssueAdminInvoiceRequestDto,
            AdminInvoiceSummaryDto,
            AdminInvoiceListResponseDto,
            AdminInvoiceItemDto,
            AdminInvoiceDetailDto,
            AdminOrderInvoicesResponseDto,
            RefundModeDto,
            CreditMemoItemInputDto,
            CreditMemoAdjustmentInputDto,
            CreateAdminCreditMemoRequestDto,
            ConfirmPaymentRefundRequestDto,
            AdminCreditMemoRefundDto,
            AdminCreditMemoItemDto,
            AdminCreditMemoSummaryDto,
            AdminCreditMemoListResponseDto,
            AdminCreditMemoDetailDto,
            AdminOrderCreditMemosResponseDto,
            AdminMailOutboxItemDto,
            AdminMailOutboxListResponseDto,
            AdminMailOutboxDetailDto,
            AdminMailContextDto,
            AdminMailHealthDto,
            AdminMailOutboxSearchRequest,
            AdminMailRetryRequest,
            FormattedOpeningDayDto,
            FormattedClosureDto,
            PickupPointSnapshotDto,
            PickupPointSearchItemDto,
            PickupPointSearchResponseDto,
            PickupRecipientDto,
            AdminPickupCarrierStatusDto,
            AdminPickupCarriersStatusResponseDto,
            AdminPickupCarrierTestResponseDto,
            crate::customer::CustomerPickupPointDto,
            ApplyCartCouponRequestDto,
            AppliedRuleDto,
            CouponNotApplicableReasonDto,
            CartCouponStatusDto,
            CartReductionDto,
            AdminRulePublicationDto,
            AdminProgressiveStepDto,
            UpsertAdminProgressiveStepDto,
            AdminRuleReferenceDto,
            AdminRuleReferenceListResponseDto,
            AdminExcludedProductDto,
            AdminUnverifiedProductDto,
            AdminSimulatedOfferDto,
            PreviewAdminSalesRulePublicationRequestDto,
            AdminPublicationPreviewDto,
            AdminCustomerGroupDto,
            AdminCustomerGroupListResponseDto,
            AdminAttributeOptionConditionDto,
            AdminRuleConditionsDto,
            AdminFreeShippingMethodDto,
            AdminAnnouncedQualificationDto,
            AdminSalesRuleSummaryDto,
            AdminSalesRuleListResponseDto,
            AdminSalesRuleDetailDto,
            UpsertAdminSalesRuleRequestDto,
            AdminSalesRuleCouponDto,
            AdminSalesRuleCouponListResponseDto,
            GenerateAdminCouponsRequestDto,
            AdminCouponBatchDto,
            AdminCouponBatchListResponseDto,
            AdminSimulationItemInputDto,
            SimulateAdminCartRulesRequestDto,
            AdminSimulationLineDto,
            AdminSimulationResultDto,
        )
    ),
    tags(
        (name = "system", description = "Liveness, readiness, and service diagnostics"),
        (name = "storefront", description = "Cookieless storefront discovery, search, guest cart, and checkout"),
        (name = "customer", description = "Customer accounts (__Host-gelyan_customer session, Origin-checked, no-store) and guest order tracking"),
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
