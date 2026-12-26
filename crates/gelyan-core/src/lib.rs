#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

//! Core Gelyan domain services, PostgreSQL 18+ migrations, declarative config engine,
//! Admin authentication, hybrid catalog, categories (`ltree`), Omnibus pricing, media pipeline,
//! Meilisearch CE async indexing, and `SKIP LOCKED` async worker.
//!
//! Strictly zero Axum / HTTP framework dependencies.

pub mod accounting;
pub mod accounts;
pub mod attributes;
pub mod auth;
pub mod cart;
pub mod catalog;
pub mod catalog_import;
pub mod categories;
pub mod cms;
pub mod config;
pub mod contact;
mod credit_refunds;
pub mod dashboard;
pub mod db;
pub mod demo;
pub mod hooks;
pub mod invoicing;
pub mod listing;
pub mod mail;
pub mod media;
pub mod offers;
mod order_stock;
pub mod orders;
pub mod payment_alerts;
pub mod payments;
mod photos;
pub mod pickup;
pub mod pricing;
pub mod privacy;
pub mod product_links;
pub mod products;
pub mod promotions;
pub mod rich_text;
pub mod robots;
pub mod routing;
pub mod search;
pub mod search_vocabulary;
pub mod seed;
pub mod seller;
pub mod shipment_labels;
pub mod shipments;
pub mod sitemap;
pub mod store_home;
pub mod swatches;
pub mod tax;
pub mod terms;
#[cfg(feature = "test-catalog")]
pub mod test_catalog;
pub mod variants;
pub mod withdrawals;
pub mod worker;

pub use attributes::{
    ALLOWED_ATTRIBUTE_DATA_TYPES, ALLOWED_DISPLAY_MODES, ALLOWED_SWATCH_TYPES,
    AttributeDefinitionView, AttributeOptionView, AttributeSetItemInput, AttributeSetItemView,
    AttributeSetView, CreateAttributeDefinitionInput, CreateAttributeOptionInput,
    CreateAttributeSetInput, JOB_TYPE_SEARCH_SYNC_SETTINGS, UpdateAttributeDefinitionInput,
    UpdateAttributeOptionInput, UpdateAttributeSetInput, create_attribute_definition,
    create_attribute_option, create_attribute_set, delete_attribute_definition,
    delete_attribute_option, delete_attribute_option_swatch_image,
    delete_attribute_option_with_storage, delete_attribute_set, get_attribute_definition,
    get_attribute_set, list_attribute_definitions, list_attribute_sets,
    update_attribute_definition, update_attribute_option, update_attribute_option_with_storage,
    update_attribute_set, upload_attribute_option_swatch_image, validate_product_attributes,
};
pub use auth::{
    ALLOWED_ADMIN_ROLES, AdminLoginResult, AdminUserView, AuthenticatedAdminSession,
    CATALOG_IMPORT_ROLES, CATALOG_SCHEMA_WRITE_ROLES, CONFIG_WRITE_ROLES, CreateAdminInput,
    DEFAULT_ADMIN_SESSION_TTL_HOURS, LOCKOUT_DURATION_MINUTES, MAIL_QUEUE_ROLES,
    MARKETING_RULES_ROLES, MAX_FAILED_LOGIN_ATTEMPTS, MIN_ADMIN_PASSWORD_LEN, PAYMENT_WRITE_ROLES,
    SHIPMENT_LABEL_ROLES, authenticate_admin, can_import_catalog, can_manage_mail_queue,
    can_manage_marketing_rules, can_manage_shipment_labels, can_write_catalog_schema,
    can_write_config, can_write_payments, create_admin_user, hash_password,
    normalize_lockout_ip_cidr, revoke_admin_session, verify_admin_session, verify_password,
    verify_password_off_runtime,
};
pub use cart::{
    CartItemView, CartPickupSearchContext, CartView, CartWithToken, MAX_CART_ITEM_QTY,
    SelectedVariantOption, ShippingRateOptionView, add_cart_item, add_cart_item_for_customer,
    add_cart_item_with_hooks, add_cart_item_with_services, apply_cart_coupon_with_services,
    create_guest_cart, generate_opaque_token, get_guest_cart, get_guest_cart_for_customer,
    get_guest_cart_with_hooks, get_guest_cart_with_services, hash_opaque_token,
    quote_cart_shipping_rates, read_cart_pickup_search_context, remove_cart_coupon_with_services,
    remove_cart_item, remove_cart_item_for_customer, remove_cart_item_with_hooks,
    remove_cart_item_with_services, select_cart_shipping_method,
    select_cart_shipping_method_with_pickup, select_cart_shipping_method_with_pickup_for_customer,
    update_cart_destination, update_cart_destination_for_customer,
    update_cart_destination_with_hooks, update_cart_destination_with_services, update_cart_item,
    update_cart_item_for_customer, update_cart_item_with_hooks, update_cart_item_with_services,
};
pub use catalog::{
    CATEGORY_PAGE_SIZE, ResolvedStorefrontRoute, StorefrontBootstrap, StorefrontBreadcrumb,
    StorefrontCardSwatchOption, StorefrontCategoryDetail, StorefrontConfigurableData,
    StorefrontCountry, StorefrontProductCardSwatches, StorefrontProductDetail,
    StorefrontProductSummary, StorefrontProductVariant, StorefrontSwatchConfig,
    StorefrontTierPrice, StorefrontVariantAxis, StorefrontVariantAxisOption, TierPriceRow,
    effective_tier_prices, get_storefront_bootstrap, normalize_route_path, resolve_storefront_path,
    resolve_storefront_path_page,
};
pub use categories::{
    CategoryDetailView, CategoryTreeNode, CategoryTreeResponse, CreateCategoryInput,
    MoveCategoryInput, UpdateCategoryInput, create_category, delete_category, get_category_tree,
    get_full_category_tree, move_category, parse_ltree_label_uuid, set_store_root_category,
    update_category,
};
pub use config::{
    AdminScopeChannel, AdminScopeStore, ConfigService, ConfigValueSource, ConfigValueUpdate,
    MasterKey, ResolvedConfigEntry, list_admin_scopes,
};
pub use dashboard::{
    AdminDashboardActivity7d, AdminDashboardIncompleteProduct, AdminDashboardLowStockItem,
    AdminDashboardSearchService, AdminDashboardServices, AdminDashboardTodoItem,
    AdminDashboardView, AdminDashboardWorkerService, DASHBOARD_CATALOG_WATCH_LIMIT,
    DASHBOARD_RECENT_ORDERS_LIMIT, DASHBOARD_TODO_LIMIT, DashboardContext,
    SEARCH_LAGGING_PENDING_THRESHOLD, SearchServiceStatus, StripeServiceMode,
    WORKER_STALLED_AFTER_SECS, WorkerServiceStatus, get_admin_dashboard,
};
pub use db::{MIGRATOR, check_database_readiness, connect_pool, run_migrations};
pub use demo::{
    DEMO_COUPON_CODE, DemoInstallReport, DemoPhotos, PhotoCheckReport, PhotoPackReport,
    PhotoPackSource, check_demo_photos, install_demo, pack_demo_photos, preview_demo_photos,
    released_photo_pack,
};
pub use invoicing::{
    AdminCreditMemoListFilter, AdminInvoiceListFilter, CONFIG_AUTO_INVOICE_ON_PAYMENT,
    CONFIG_CREDIT_MEMO_PREFIX, CONFIG_INVOICE_FOOTER_LEGAL_NOTICE,
    CONFIG_INVOICE_PAYMENT_TERMS_TEXT, CONFIG_INVOICE_PREFIX, CONFIG_SHIPMENT_PREFIX,
    ChannelInvoicingSettings, ConfirmPaymentRefundInput, CreateCreditMemoInput,
    CreditMemoAdjustmentInput, CreditMemoDetail, CreditMemoItemDetail, CreditMemoItemInput,
    CreditMemoRefundSummary, CreditMemoSummary, INVOICING_MODULE_ID, InvoiceDetail,
    InvoiceItemDetail, InvoiceItemInput, InvoiceSummary, IssueInvoiceInput,
    JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF, JOB_TYPE_PAYMENT_EXECUTE_REFUND, PaginatedCreditMemos,
    PaginatedInvoices, PaymentExecuteRefundHandler, ProratedLineAmounts, RefundMode,
    TaxBreakdownInputEntry, build_tax_breakdown, cancel_order_items_pre_invoice,
    confirm_payment_refund, core_sales_invoicing_config_section,
    core_sales_invoicing_config_section_with_metadata, create_credit_memo, get_credit_memo,
    get_invoice, issue_invoice, issue_invoice_in_tx, list_credit_memos, list_invoices,
    list_order_credit_memos, list_order_invoices, prorate_line_amounts, retry_payment_refund,
};
pub use listing::{
    AppliedListingFilter, ListingCategoryLink, ListingError, ListingFacet, ListingFacetKind,
    ListingFacetOption, ListingFilterCodes, ListingKind, ListingPage, ListingPriceFacet,
    ListingRequest, ListingSortOption, StoreListingSettings, core_catalog_listing_config_section,
    core_catalog_listing_config_section_with_metadata, load_listing_filter_codes,
    load_store_listing_settings, run_listing, validate_search_terms,
};
pub use mail::{
    CONTRACT_INFO_VERSION, EmailOutboxDetail, EmailOutboxFilter, EmailOutboxListItem,
    EmailOutboxListResponse, JOB_TYPE_EMAIL_DELIVER, KulamailJobHandler, MailHealth,
    MailHealthStatus, MailJobHandler, MailService, WITHDRAWAL_FORM_VERSION, WithdrawalDestination,
    core_mail_config_section, core_mail_config_section_with_metadata, get_email_outbox_detail,
    list_email_outbox, mail_delivery_health, retry_email_outbox,
};
pub use media::{
    ALLOWED_MEDIA_ROLES, DEFAULT_AVIF_QUALITY, DEFAULT_AVIF_SPEED, DEFAULT_WEBP_QUALITY,
    EncodedMediaImage, EncodedMediaSet, EncodedMediaVariant, LocalMediaStorage,
    MAX_INPUT_IMAGE_DIMENSION, MAX_MEDIA_UPLOAD_BYTES, MediaEncodingOptions,
    PRODUCT_MEDIA_MAX_HEIGHT, PRODUCT_MEDIA_MAX_WIDTH, RESPONSIVE_MEDIA_WIDTHS,
    SWATCH_IMAGE_WIDTHS, StoredMediaVariant, delete_product_media, media_image_variants,
    media_storage_keys, process_swatch_image_set, process_swatch_image_set_off_runtime,
    process_uploaded_image, process_uploaded_image_off_runtime, process_uploaded_image_set,
    process_uploaded_image_set_off_runtime, reorder_product_media, responsive_widths,
    update_product_media, upload_product_media, validate_storage_key, variant_storage_key,
};
pub use orders::{
    AdminOrderDetail, AdminOrderExport, AdminOrderItemView, AdminOrderListFilter,
    AdminOrderPaymentView, AdminOrderSort, AdminOrderStatusHistoryView, AdminOrderSummary,
    AdminOrderView, AdminOrderViewCounts, AdminPaymentRefundView, ConfirmBankTransferInput,
    ExpireOrderOutcome, ORDER_NEEDS_ACTION_PREDICATE_SQL, ORDER_NEXT_ACTION_SQL, OrderAxes,
    PaymentSettlementEvent, PlaceOrderInput, PlaceOrderOutput, PlaceOrderPickupOptions,
    RecordLateWireRefundInput, TransitionOrderAxesInput, add_order_comment, cancel_order,
    complete_admin_payment_refund, confirm_bank_transfer, count_admin_order_views,
    escape_ilike_pattern, expire_unpaid_order, format_csv_row, format_sequence_number,
    get_admin_order_detail, hold_order, list_admin_orders, place_order, place_order_for_storefront,
    place_order_for_storefront_with_pickup, place_order_with_hooks, place_order_with_phase2_clock,
    place_order_with_services, record_late_bank_transfer_refund, refund_can_be_settled_manually,
    sanitize_csv_cell, transition_order_axes, unhold_order,
};
pub use payment_alerts::{
    AdminPaymentAlertView, PAYMENT_ALERTS_MAX_LIMIT, PaymentAlertListFilter, PaymentAlertPage,
    PaymentAlertReason, PaymentAlertStatusFilter, PaymentAnomalyAlertHandler,
    acknowledge_payment_alert, list_payment_alerts, record_payment_alert,
};
pub use payments::{
    CreatePaymentAttemptInput, IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS,
    JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY, JOB_TYPE_STRIPE_EXECUTE_REFUND,
    JOB_TYPE_STRIPE_EXPIRE_SESSION, PaymentAttemptOutput, STRIPE_MAX_SESSION_EXPIRY_MINUTES,
    STRIPE_MIN_SESSION_EXPIRY_MINUTES, StripeWebhookEvent, StripeWebhookEventKind,
    WebhookProcessOutcome, align_session_expiry_outside_tx, create_order_payment_attempt,
    create_order_payment_attempt_with_clock, is_payment_refund_pending, mark_payment_refund_failed,
    mark_payment_refund_succeeded, process_stripe_webhook_event,
    process_stripe_webhook_event_in_tx, record_payment_refund_provider_id, validate_redirect_url,
};
pub use pickup::{
    FormattedClosure, FormattedOpeningDay, PICKUP_CACHE_MAX_ENTRIES, PICKUP_CACHE_TTL,
    PICKUP_SNAPSHOT_SCHEMA_V1, PickupClock, PickupPointSnapshot, PickupRecipientInput,
    PickupSearchCache, PickupSearchCacheKey, RECHECK_TIMEOUT_TOLERANCE, SnapshotOpeningDay,
    ValidatedPickupRecipient, build_relay_shipping_address, format_closures_fr, format_date_fr,
    format_datetime_fr_paris, format_distance_fr, format_opening_hours_fr, format_point_kind_fr,
    format_snapshot_opening_hours_fr, is_closed_for_next_7_days, normalize_mobile_phone_e164,
    system_pickup_clock, today_in_paris, validate_pickup_recipient, validate_search_postcode,
};
pub use pricing::{
    ALLOWED_UNIT_MEASURES, CreateProductPriceInput, CreateProductPromotionInput,
    JOB_TYPE_SEARCH_DELETE_PRODUCT, JOB_TYPE_SEARCH_UPSERT_PRODUCT, OmnibusReferenceView,
    PriceHistoryPoint, PriceHistoryView, PriceInterval, ProductPriceView, ProductPromotionView,
    UnitPriceDisplay, compute_floor_discount_percent, compute_lowest_price_30d_display,
    compute_omnibus_reference, compute_omnibus_reference_for_locale, compute_unit_price,
    compute_unit_price_for_locale, convert_tax_basis, create_product_price,
    create_product_promotion, delete_product_price, delete_product_promotion,
    evaluate_omnibus_timeline, evaluate_omnibus_timeline_for_locale, list_product_price_history,
    list_product_prices, list_product_promotions, lowest_effective_price_in_window,
};
pub use products::{
    ALLOWED_PRODUCT_STATUSES, ALLOWED_PRODUCT_VISIBILITIES, AdminProductActivePromotion,
    AdminProductDetail, AdminProductListFilter, AdminProductStockState, AdminProductSummary,
    AdminProductView, AdminProductViewCounts, CreateAdminProductInput, ProductCategoryLinkView,
    ProductChannelInput, ProductChannelView, ProductCompletenessIssue, ProductInventoryInput,
    ProductInventoryView, ProductMediaView, ProductTranslationInput, ProductTranslationView,
    TaxClassView, UpdateAdminProductInput, archive_admin_product, count_admin_product_views,
    create_admin_product, delete_draft_product, get_admin_product, get_admin_product_for_store,
    list_admin_products, list_product_media_rows, list_tax_classes, update_admin_product,
};
pub use promotions::{
    AnnouncedQualification, Announcement, AppliedRuleSnapshot, AppliedRuleUsageTarget,
    AttributeOptionCondition, COUPON_ATTEMPTS_PER_CART_HOUR, COUPON_ATTEMPTS_PER_IP_HOUR,
    CartCouponStatus, CartReduction, CouponBatchGenerateHandler, CouponBatchStatus,
    CouponBatchView, CouponFormat, CouponMode, CouponNotApplicableReason, CouponSubjectKey,
    CustomerGroupView, DEFAULT_COUPON_CODE_LENGTH, FreeShippingMethodRef, GenerateCouponsInput,
    JOB_TYPE_PROMOTIONS_GENERATE_COUPONS, MAX_COUPON_BATCH_QTY, OfferClass, PaginatedCoupons,
    PaginatedSalesRules, PersonalReason, ProgressiveStepInput, ProgressiveStepView, RuleAction,
    RuleActionType, RuleConditions, RuleLineReference, RuleReviewReason, SalesRuleCouponView,
    SalesRuleDetailView, SalesRuleListFilter, SalesRuleSort, SalesRuleStatus, SalesRuleSummaryView,
    SimulatedOffer, SimulationInput, SimulationLineInput, SimulationLineResult, SimulationResult,
    UpsertSalesRuleInput, UsageStatus, create_sales_rule, customer_subject_key,
    deactivate_sales_rule, delete_sales_rule, enqueue_coupon_batch, evaluate_cart_promotions,
    explain_announced_qualification, export_coupon_batch_csv, format_coupon_batch_csv,
    generate_single_code, get_coupon_batch, get_sales_rule, list_customer_groups,
    list_rule_coupon_batches, list_rule_coupons, list_sales_rules, normalize_coupon_code,
    run_coupon_batch_generation, simulate_cart_rules, update_sales_rule,
    validate_generate_coupons_input,
};
pub use routing::is_valid_slug;
pub use search::{
    INDEX_REPORT_LOCK_WAIT, JOB_TYPE_SEARCH_REINDEX_STORE, ReindexReport, SEARCH_DOCUMENT_SCHEMA,
    SEARCH_REINDEX_QUEUE, SearchAsyncJobHandler, SearchIndexState, StoreReindexSummary,
    build_search_document_for_store, build_search_index_settings, delete_product_from_search,
    enqueue_all_stores_reindex_tx, enqueue_store_reindex_tx, load_search_index_state,
    reindex_search, reindex_store, search_storefront_products, sortable_name,
    sync_product_in_search, sync_search_settings_all_stores,
};
pub use seed::{SeedSummary, seed_baseline};
pub use shipment_labels::{
    BulkLabelOutcome, JOB_TYPE_SHIPPING_CREATE_LABEL, LABEL_ATTEMPT_TIMEOUT_SECS,
    LABEL_RETENTION_DAYS, LABEL_STORAGE_PREFIX, LabelCarriers, LabelEraseReport, LabelFile,
    LabelPurgeReport, LabelRecipientPreview, LabelRecoveryReport, LabelStatus, LabelVoidMode,
    MAX_LABEL_WEIGHT_GRAMS, ShipmentLabelContext, ShipmentLabelJobHandler, ShipmentLabelRecord,
    carrier_reference_for_label, download_shipment_label, erase_label_files_for_request,
    get_shipment_label, label_readiness_for_shipment, label_recipient_preview, label_storage_key,
    list_order_shipment_labels, list_shipment_labels, load_shipment_label_context,
    purge_due_label_files, recover_label_attempts, request_labels_for_orders,
    request_shipment_label, retry_shipment_label, retry_shipment_label_versioned,
    shipment_status_labelable, suggested_label_weight_grams, suggested_label_weights_for_order,
    void_shipment_label, void_shipment_label_versioned,
};
pub use shipments::{
    CreateShipmentInput, ShipmentDetail, ShipmentItemDetail, ShipmentItemInput, ShipmentStatus,
    ShipmentTrackDetail, ShipmentTrackInput, TransitionShipmentInput, add_shipment_track,
    create_shipment, delete_shipment_track, get_shipment, list_order_shipments,
    transition_shipment,
};
pub use swatches::{
    CONFIG_SWATCH_CART_THUMBNAIL_SOURCE, CONFIG_SWATCH_GALLERY_STRATEGY, CONFIG_SWATCH_PER_PRODUCT,
    CONFIG_SWATCH_SHOW_IN_LIST, CONFIG_SWATCH_SHOW_OOS, CONFIG_SWATCH_SHOW_TOOLTIP,
    CartThumbnailSource, GallerySwitchStrategy, SWATCHES_MODULE_ID, StoreSwatchSettings,
    StorefrontSwatchVisual, core_catalog_swatches_config_section,
    core_catalog_swatches_config_section_with_metadata, load_store_swatch_settings,
    load_store_swatch_settings_tx, normalize_swatch_hex_color, normalize_swatch_option_value,
    resolve_swatch_visual,
};
pub use tax::{
    AllocationEntry, CONFIG_TAX_EU_CROSS_BORDER_POLICY, CONFIG_TAX_OSS_OPTED_IN, CORE_MODULE_ID,
    CalculatedLine, CalculationLineInput, CalculationShippingInput, CartCalculationInput,
    CartCalculationOutput, ChannelTaxSettings, CreateTaxRuleInput, EU_OSS_THRESHOLD_EUR,
    EU_OSS_WARNING_THRESHOLD_EUR, EuCrossBorderPricingPolicy, LegalEntityTaxRegimeView,
    OssAlertLevel, OssLegalEntityStatusView, OssTotals, ResolvedTaxRate,
    ScheduleTaxRateChangeInput, ScheduledTaxRateChangeView, SellerTaxProfile, TaxBreakdownEntry,
    TaxRuleListFilter, TaxRuleView, UpdateTaxRuleInput, VatTerritory, allocate_largest_remainder,
    calculate_cart_totals, calculate_cart_totals_with_line_discounts, compute_oss_totals_tx,
    core_config_sections, core_config_sections_with_metadata, core_oss_config_section,
    core_tax_config_section, create_tax_rule, delete_tax_rule, list_oss_status, list_tax_rules,
    postcode_matches_pattern, resolve_tax_rate_with_short_circuits, resolve_vat_territory,
    schedule_tax_rate_change, update_legal_entity_tax_regime, update_tax_rule,
};
#[cfg(feature = "test-catalog")]
pub use test_catalog::{
    DEMO_CONFIGURABLE_SKU, DEMO_CONFIGURABLE_SLUG, DEMO_LOOKBOOK_SKU, DEMO_LOOKBOOK_SLUG,
    DEMO_PRODUCT_SKU, DEMO_PRODUCT_SLUG, DEMO_SHOE_SKU, DEMO_SHOE_SLUG, DEMO_SOAP_SKU,
    DEMO_SOAP_SLUG, DEMO_VIRTUAL_SKU, DEMO_VIRTUAL_SLUG, TestCatalogReport, install_test_catalog,
    install_test_catalog_with_media,
};
pub use variants::{
    ALLOWED_PRODUCT_TYPES, AdminInheritedGpsrView, AdminProductVariantSummaryView,
    AdminVariantAxisView, AggregatedParentPrice, AttachableVariantCandidateView,
    GenerateVariantAxisInput, GenerateVariantsInput, GenerateVariantsOutput,
    MAX_GENERATED_VARIANTS_PER_REQUEST, MAX_VARIANT_AXES, PricedVariantCandidate, VariantAxisInput,
    VariantGenerationOverride, VariantImageRule, VariantPriceRule, VariantStockRule,
    VariantWeightRule, aggregate_configurable_price_pool, attach_product_variants,
    compute_variant_combination_key, detach_product_variant, generate_product_variants,
    list_attachable_variant_candidates, list_product_variants, set_product_variant_axes,
};
pub use worker::{
    AsyncJobHandler, AsyncWorker, ClaimedAsyncJob, ExpireSweepReport, HousekeepingReport,
    JOB_TYPE_EXPIRE_UNPAID_SWEEP, WorkerConfig, WorkerHeartbeat, WorkerStepOutcome, claim_next_job,
    complete_job, compute_backoff_seconds, enqueue_async_job, extend_job_lease, fail_job,
    purge_housekeeping, sweep_expired_unpaid_orders,
};
