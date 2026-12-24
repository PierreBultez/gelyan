//! Admin Simple Product CRUD (`products`, `product_channels`, `product_translations`,
//! `product_categories`, `inventory_items`), strict attribute validation, draft deletion
//! freeing SKU vs soft archival protecting sold/active products, GPSR, unit pricing,
//! Art. L221-28 withdrawal exclusion, and transactional `async_jobs` search sync.

use std::collections::{BTreeMap, BTreeSet};

use gelyan_ext::MediaStorage;
use gelyan_types::{DEFAULT_DISPLAY_LOCALE, GelyanError, Money, round_currency};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, QueryBuilder, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::attributes::{load_attribute_definitions_for_set_tx, validate_product_attributes};
use crate::catalog::parse_currency;
use crate::dashboard::{AdminDashboardIncompleteProduct, AdminDashboardLowStockItem};
use crate::orders::{begin_admin_read, escape_ilike_pattern};
use crate::photos::enqueue_photo_search_jobs_tx;
use crate::pricing::{
    ALLOWED_UNIT_MEASURES, CreateProductPriceInput, JOB_TYPE_SEARCH_DELETE_PRODUCT,
    JOB_TYPE_SEARCH_UPSERT_PRODUCT, OmnibusReferenceView, PriceHistoryView, ProductPriceView,
    ProductPromotionView, UnitPriceDisplay, compute_admin_omnibus_batch,
    compute_lowest_price_30d_display, compute_omnibus_reference_for_locale, compute_unit_price,
    enqueue_search_product_job_tx, guard_new_period_start, list_product_price_history,
    list_product_prices, list_product_promotions, map_price_range_err,
    snapshot_active_prices_to_history_tx, transaction_now_tx,
};
use crate::routing::{
    delete_canonical_200_routes_tx, delete_entity_routes_tx, is_valid_slug,
    sync_canonical_route_alias_tx,
};
use crate::variants::{
    ALLOWED_PRODUCT_TYPES, AdminInheritedGpsrView, AdminProductVariantSummaryView,
    AdminVariantAxisView, compute_variant_combination_key, load_product_variant_axes_tx,
    load_product_variants_tx,
};

/// Allowed `products.status` values.
pub const ALLOWED_PRODUCT_STATUSES: &[&str] = &["draft", "active", "archived"];
/// Allowed `products.visibility` values.
pub const ALLOWED_PRODUCT_VISIBILITIES: &[&str] =
    &["catalog_search", "catalog", "search", "not_visible"];

/// Tax class option exposed for Admin product dropdowns and EN 16931 tax rule management.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxClassView {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub class_type: String,
    pub vat_category_code: Option<String>,
    pub exemption_mention: Option<String>,
    pub exemption_reason_code: Option<String>,
    pub product_count: i64,
}

/// Channel assignment on a product.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductChannelView {
    pub channel_id: Uuid,
    pub channel_code: String,
    pub channel_name: String,
    pub is_enabled: bool,
}

/// Localized content & translatable attributes for a single store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductTranslationView {
    pub store_id: Uuid,
    pub store_code: String,
    pub name: String,
    pub slug: String,
    pub short_description: Option<String>,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub attributes_i18n: serde_json::Value,
}

/// Warehouse stock record for a product (`inventory_items`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductInventoryView {
    pub source_code: String,
    pub quantity: String,
    pub reserved_qty: String,
    pub available_qty: String,
    pub manage_stock: bool,
    pub allow_backorder: bool,
    pub low_stock_threshold: Option<String>,
}

/// Media item attached to a product (`product_media`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductMediaView {
    pub id: Uuid,
    pub product_id: Uuid,
    pub storage_key: String,
    pub url: String,
    pub mime_type: String,
    pub alt_i18n: serde_json::Value,
    pub role: String,
    pub position: i32,
    pub created_at: OffsetDateTime,
    /// Primary blob dimensions (`None` for media uploaded before `m21`).
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// Responsive WebP/AVIF `srcset` candidates (empty for legacy media: use `url`).
    pub variants: Vec<gelyan_ext::MediaImageVariant>,
}

/// Category assignment on a product (`product_categories`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductCategoryLinkView {
    pub category_id: Uuid,
    pub position: i32,
}

/// Missing catalog / compliance items surfaced on Admin product rows and dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductCompletenessIssue {
    MissingImage,
    MissingGpsrManufacturer,
    MissingCategory,
    MissingRequiredAttribute,
    MissingActiveVariants,
}

/// Active promotion summary embedded on Admin product list rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminProductActivePromotion {
    pub price_display: String,
    pub reference_price_display: Option<String>,
    pub compliance_warning: Option<String>,
    pub ends_at: Option<OffsetDateTime>,
}

/// Stock state filter for Admin product list (`docs/design/gelyan-admin/README.md §10.6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminProductStockState {
    In,
    Low,
    Out,
}

/// Named Admin product list view tab (`docs/design/gelyan-admin/README.md §6.4 & §10.6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminProductView {
    #[default]
    All,
    Active,
    Draft,
    Archived,
    NeedsCompletion,
}

/// Per-view product counts returned by `GET /api/admin/v1/products/view-counts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AdminProductViewCounts {
    pub all: i64,
    pub active: i64,
    pub draft: i64,
    pub archived: i64,
    pub needs_completion: i64,
}

/// Compact row for Admin product list pagination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminProductSummary {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub parent_id: Option<Uuid>,
    pub parent_name: Option<String>,
    pub variant_count: i64,
    pub active_variant_count: i64,
    pub has_price_range: bool,
    pub status: String,
    pub visibility: String,
    pub name: String,
    pub slug: Option<String>,
    pub thumbnail_url: Option<String>,
    pub primary_category_name: Option<String>,
    pub price_display: Option<String>,
    pub currency_code: Option<String>,
    pub price_tax_included: Option<bool>,
    pub is_on_sale: bool,
    pub active_promotion: Option<AdminProductActivePromotion>,
    pub unit_price_display: Option<String>,
    pub available_qty: Option<String>,
    pub low_stock_threshold: Option<String>,
    pub is_low_stock: bool,
    pub manage_stock: bool,
    pub completeness_issues: Vec<ProductCompletenessIssue>,
    pub can_delete: bool,
    pub updated_at: OffsetDateTime,
}

/// Full Admin product detail returned by `GET /api/admin/v1/products/{id}` and mutations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminProductDetail {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub parent_id: Option<Uuid>,
    pub parent_name: Option<String>,
    pub parent_sku: Option<String>,
    pub variant_axes: Vec<AdminVariantAxisView>,
    pub variants: Vec<AdminProductVariantSummaryView>,
    pub inherited_gpsr: Option<AdminInheritedGpsrView>,
    pub attribute_set_id: Uuid,
    pub tax_class_id: Uuid,
    pub status: String,
    pub visibility: String,
    pub weight_grams: Option<i32>,
    pub unit_measure: Option<String>,
    pub unit_quantity: Option<String>,
    pub unit_price: Option<UnitPriceDisplay>,
    pub rapidly_perishable: bool,
    pub is_withdrawal_excluded: bool,
    pub withdrawal_exclusion_reason: Option<String>,
    pub gpsr_manufacturer: Option<serde_json::Value>,
    pub gpsr_eu_responsible: Option<serde_json::Value>,
    pub gpsr_safety_warnings_i18n: Option<serde_json::Value>,
    pub attributes: serde_json::Value,
    pub channels: Vec<ProductChannelView>,
    pub translations: Vec<ProductTranslationView>,
    pub categories: Vec<ProductCategoryLinkView>,
    pub inventory: ProductInventoryView,
    pub prices: Vec<ProductPriceView>,
    pub promotions: Vec<ProductPromotionView>,
    pub price_history: Vec<PriceHistoryView>,
    pub omnibus: Option<OmnibusReferenceView>,
    /// Server-formatted 30-day lowest effective price (populated even when no promotion is active).
    pub lowest_price_30d_display: Option<String>,
    pub completeness_issues: Vec<ProductCompletenessIssue>,
    pub media: Vec<ProductMediaView>,
    pub can_delete: bool,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// Filter parameters for listing products in Admin.
#[derive(Debug, Clone, Default)]
pub struct AdminProductListFilter {
    pub q: Option<String>,
    pub status: Option<String>,
    pub product_type: Option<String>,
    pub include_variants: Option<bool>,
    pub category_id: Option<Uuid>,
    pub stock_state: Option<AdminProductStockState>,
    pub on_sale: Option<bool>,
    pub needs_completion: Option<bool>,
    pub view: Option<AdminProductView>,
    pub limit: i64,
    pub offset: i64,
}

/// Channel toggle input.
#[derive(Debug, Clone)]
pub struct ProductChannelInput {
    pub channel_id: Uuid,
    pub is_enabled: bool,
}

/// Localized translation input for a store.
#[derive(Debug, Clone)]
pub struct ProductTranslationInput {
    pub store_id: Uuid,
    pub name: String,
    pub slug: String,
    pub short_description: Option<String>,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub attributes_i18n: serde_json::Value,
}

/// Inventory update input for the default warehouse source.
#[derive(Debug, Clone)]
pub struct ProductInventoryInput {
    pub quantity: Decimal,
    pub manage_stock: bool,
    pub allow_backorder: bool,
    pub low_stock_threshold: Option<Decimal>,
}

/// Input for creating a new product (`simple`, `virtual`, or `configurable`).
#[derive(Debug, Clone)]
pub struct CreateAdminProductInput {
    pub sku: String,
    pub product_type: Option<String>,
    pub attribute_set_id: Uuid,
    pub tax_class_id: Uuid,
    pub status: String,
    pub visibility: String,
    pub weight_grams: Option<i32>,
    pub unit_measure: Option<String>,
    pub unit_quantity: Option<Decimal>,
    pub rapidly_perishable: bool,
    pub is_withdrawal_excluded: bool,
    pub withdrawal_exclusion_reason: Option<String>,
    pub gpsr_manufacturer: Option<serde_json::Value>,
    pub gpsr_eu_responsible: Option<serde_json::Value>,
    pub gpsr_safety_warnings_i18n: Option<serde_json::Value>,
    pub attributes: serde_json::Value,
    pub channels: Vec<ProductChannelInput>,
    pub translations: Vec<ProductTranslationInput>,
    pub category_ids: Vec<Uuid>,
    pub inventory: Option<ProductInventoryInput>,
    pub initial_price: Option<CreateProductPriceInput>,
}

/// Partial update input for an existing simple product (supports dirty-only Admin saves).
#[derive(Debug, Clone, Default)]
pub struct UpdateAdminProductInput {
    pub sku: Option<String>,
    pub attribute_set_id: Option<Uuid>,
    pub tax_class_id: Option<Uuid>,
    pub status: Option<String>,
    pub visibility: Option<String>,
    pub weight_grams: Option<Option<i32>>,
    pub unit_measure: Option<Option<String>>,
    pub unit_quantity: Option<Option<Decimal>>,
    pub rapidly_perishable: Option<bool>,
    pub is_withdrawal_excluded: Option<bool>,
    pub withdrawal_exclusion_reason: Option<Option<String>>,
    pub gpsr_manufacturer: Option<Option<serde_json::Value>>,
    pub gpsr_eu_responsible: Option<Option<serde_json::Value>>,
    pub gpsr_safety_warnings_i18n: Option<Option<serde_json::Value>>,
    pub attributes: Option<serde_json::Value>,
    pub channels: Option<Vec<ProductChannelInput>>,
    pub translations: Option<Vec<ProductTranslationInput>>,
    pub category_ids: Option<Vec<Uuid>>,
    pub inventory: Option<ProductInventoryInput>,
}

/// List tax classes (optionally filtered by `class_type`, e.g. `"product"`) with product usage counts.
pub async fn list_tax_classes(
    pool: &PgPool,
    class_type: Option<&str>,
) -> Result<Vec<TaxClassView>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            tc.id,
            tc.code,
            tc.name,
            tc.class_type,
            tc.vat_category_code,
            tc.exemption_mention,
            tc.exemption_reason_code,
            (
                SELECT COUNT(*)::bigint
                FROM products p
                WHERE p.tax_class_id = tc.id
                  AND p.status <> 'archived'
            ) AS "product_count!"
        FROM tax_classes tc
        WHERE ($1::text IS NULL OR tc.class_type = $1)
        ORDER BY tc.class_type ASC, tc.code ASC
        "#,
        class_type,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|r| TaxClassView {
            id: r.id,
            code: r.code,
            name: r.name,
            class_type: r.class_type,
            vat_category_code: r.vat_category_code.map(|s| s.trim().to_owned()),
            exemption_mention: r.exemption_mention,
            exemption_reason_code: r.exemption_reason_code,
            product_count: r.product_count,
        })
        .collect())
}

fn collect_completeness_issues(
    missing_image: bool,
    missing_gpsr_manufacturer: bool,
    missing_category: bool,
    missing_required_attribute: bool,
    missing_active_variants: bool,
) -> Vec<ProductCompletenessIssue> {
    let mut issues = Vec::new();
    if missing_image {
        issues.push(ProductCompletenessIssue::MissingImage);
    }
    if missing_gpsr_manufacturer {
        issues.push(ProductCompletenessIssue::MissingGpsrManufacturer);
    }
    if missing_category {
        issues.push(ProductCompletenessIssue::MissingCategory);
    }
    if missing_required_attribute {
        issues.push(ProductCompletenessIssue::MissingRequiredAttribute);
    }
    if missing_active_variants {
        issues.push(ProductCompletenessIssue::MissingActiveVariants);
    }
    issues
}

/// Shared SQL CTE for Admin product listing, view counts, and dashboard catalog alerts.
///
/// Computes `missing_*` completeness flags, `needs_completion`, `is_on_sale`, `is_low_stock`,
/// `stock_state`, thumbnail, primary category name, active base & promo prices, and applies the
/// shared base filters (`q`, `category_id`, `stock_state`, `on_sale`).
pub(crate) fn push_products_base_cte(
    qb: &mut QueryBuilder<Postgres>,
    filter: &AdminProductListFilter,
) {
    qb.push(
        r#"
        WITH scoped_products AS (
            SELECT
                p.id,
                p.sku,
                p.product_type,
                p.parent_id,
                parent_tr.name AS parent_name,
                (SELECT COUNT(*)::bigint FROM products ch WHERE ch.parent_id = p.id) AS variant_count,
                (SELECT COUNT(*)::bigint FROM products ch WHERE ch.parent_id = p.id AND ch.status = 'active') AS active_variant_count,
                p.status,
                p.visibility,
                p.unit_measure,
                p.unit_quantity,
                p.created_at,
                p.updated_at,
                pt.name AS name,
                pt.slug AS slug,
                thumb.storage_key AS thumbnail_storage_key,
                pcat.category_name AS primary_category_name,
                price.base_price, price.currency_code, price.minor_units, price.tax_included,
                price.promo_price, price.promo_ends_at,
                COALESCE(price.is_on_sale, FALSE) AS is_on_sale,
                COALESCE(price.has_price_range, FALSE) AS has_price_range,
                health.manage_stock, health.low_stock_threshold, health.available_qty,
                health.stock_state, (health.stock_state = 'low') AS is_low_stock,
                health.missing_image, health.missing_gpsr_manufacturer,
                health.missing_category, health.missing_required_attribute,
                health.missing_active_variants,
                (
                    p.status = 'draft'
                    AND NOT EXISTS(SELECT 1 FROM price_history ph WHERE ph.product_id = p.id)
                    AND NOT EXISTS(SELECT 1 FROM order_items oi WHERE oi.product_id = p.id)
                    AND NOT EXISTS(SELECT 1 FROM inventory_reservations ir WHERE ir.product_id = p.id)
                    AND NOT EXISTS(SELECT 1 FROM products ch WHERE ch.parent_id = p.id)
                ) AS can_delete
            FROM products p
            LEFT JOIN LATERAL (
                SELECT COALESCE(pt_p.name, par.sku) AS name
                FROM products par
                LEFT JOIN LATERAL (
                    SELECT t2.name
                    FROM product_translations t2
                    JOIN stores s2 ON s2.id = t2.store_id
                    WHERE t2.product_id = par.id
                    ORDER BY s2.is_active DESC, s2.is_default DESC, s2.created_at ASC, s2.id ASC
                    LIMIT 1
                ) pt_p ON TRUE
                WHERE par.id = p.parent_id
            ) parent_tr ON p.parent_id IS NOT NULL
            LEFT JOIN LATERAL (
                SELECT t.name, t.slug, t.attributes_i18n
                FROM product_translations t
                JOIN stores s ON s.id = t.store_id
                WHERE t.product_id = p.id
                ORDER BY s.is_active DESC, s.is_default DESC, s.created_at ASC, s.id ASC
                LIMIT 1
            ) pt ON TRUE
            LEFT JOIN LATERAL (
                SELECT pm.storage_key
                FROM product_media pm
                WHERE pm.product_id = p.id
                ORDER BY (pm.role = 'main') DESC, pm.position ASC, pm.created_at ASC
                LIMIT 1
            ) thumb ON TRUE
            LEFT JOIN LATERAL (
                SELECT ct.name AS category_name
                FROM product_categories pc_first
                JOIN category_translations ct ON ct.category_id = pc_first.category_id
                JOIN stores s ON s.id = ct.store_id
                WHERE pc_first.product_id = p.id
                ORDER BY pc_first.position ASC, s.is_default DESC, s.created_at ASC
                LIMIT 1
            ) pcat ON TRUE
            LEFT JOIN admin_catalog_public_price price ON price.product_id = p.id
            JOIN admin_product_health health ON health.id = p.id
            WHERE TRUE
        "#,
    );

    if let Some(pt) = filter
        .product_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        qb.push(" AND p.product_type = ");
        qb.push_bind(pt);
    }

    if filter.include_variants == Some(false) {
        qb.push(" AND p.parent_id IS NULL");
    }

    if let Some(cat_id) = filter.category_id {
        qb.push(
            " AND EXISTS(SELECT 1 FROM product_categories pc WHERE pc.product_id = p.id AND pc.category_id = ",
        );
        qb.push_bind(cat_id);
        qb.push(")");
    }

    if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = escape_ilike_pattern(q);
        let pattern = format!("%{escaped}%");
        qb.push(" AND (p.sku ILIKE ");
        qb.push_bind(pattern.clone());
        qb.push(
            r#" ESCAPE '\' OR EXISTS(SELECT 1 FROM product_translations t2 WHERE t2.product_id = p.id AND (t2.name ILIKE "#,
        );
        qb.push_bind(pattern.clone());
        qb.push(r#" ESCAPE '\' OR t2.slug ILIKE "#);
        qb.push_bind(pattern);
        qb.push(r#" ESCAPE '\')))"#);
    }

    qb.push(
        r#"
        ),
        enriched_products AS (
            SELECT
                sp.*,
                (
                    sp.status <> 'archived'
                    AND (
                        sp.missing_image
                        OR sp.missing_gpsr_manufacturer
                        OR sp.missing_category
                        OR sp.missing_required_attribute
                        OR sp.missing_active_variants
                    )
                ) AS needs_completion
            FROM scoped_products sp
            WHERE TRUE
        "#,
    );

    if let Some(stock_state) = filter.stock_state {
        let val = match stock_state {
            AdminProductStockState::In => "in",
            AdminProductStockState::Low => "low",
            AdminProductStockState::Out => "out",
        };
        qb.push(" AND sp.stock_state = ");
        qb.push_bind(val);
    }
    if let Some(on_sale) = filter.on_sale {
        qb.push(" AND sp.is_on_sale = ");
        qb.push_bind(on_sale);
    }

    qb.push(") ");
}

fn push_product_status_filters(qb: &mut QueryBuilder<Postgres>, filter: &AdminProductListFilter) {
    qb.push(" WHERE TRUE");
    if let Some(status) = filter
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        qb.push(" AND status = ");
        qb.push_bind(status);
    }
    if let Some(needs) = filter.needs_completion {
        qb.push(" AND needs_completion = ");
        qb.push_bind(needs);
    }
}

fn push_product_view_and_status_filters(
    qb: &mut QueryBuilder<Postgres>,
    filter: &AdminProductListFilter,
) {
    push_product_status_filters(qb, filter);
    if let Some(view) = filter.view {
        match view {
            AdminProductView::All => {}
            AdminProductView::Active => {
                qb.push(" AND status = 'active'");
            }
            AdminProductView::Draft => {
                qb.push(" AND status = 'draft'");
            }
            AdminProductView::Archived => {
                qb.push(" AND status = 'archived'");
            }
            AdminProductView::NeedsCompletion => {
                qb.push(" AND needs_completion = TRUE");
            }
        }
    }
}

/// Paginated Admin product list with search (`q` on SKU / name / slug), `status`, `category_id`,
/// `stock_state`, `on_sale`, `needs_completion`, and `view` filters.
pub async fn list_admin_products(
    pool: &PgPool,
    filter: &AdminProductListFilter,
) -> Result<(Vec<AdminProductSummary>, i64), GelyanError> {
    if let Some(kind) = filter.product_type.as_deref()
        && !ALLOWED_PRODUCT_TYPES.contains(&kind.trim())
    {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "unsupported product type filter".to_owned(),
            fields: BTreeMap::from([(
                "product_type".to_owned(),
                vec!["expected simple, virtual, or configurable".to_owned()],
            )]),
        });
    }

    let mut tx = begin_admin_read(pool).await?;
    let limit = filter.limit.clamp(1, 100);
    let offset = filter.offset.max(0);

    let mut count_qb: QueryBuilder<Postgres> = QueryBuilder::new("");
    push_products_base_cte(&mut count_qb, filter);
    count_qb.push("SELECT COUNT(*)::bigint FROM enriched_products");
    push_product_view_and_status_filters(&mut count_qb, filter);
    let total: i64 = count_qb
        .build_query_scalar()
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;

    let mut list_qb: QueryBuilder<Postgres> = QueryBuilder::new("");
    push_products_base_cte(&mut list_qb, filter);
    list_qb.push("SELECT * FROM enriched_products");
    push_product_view_and_status_filters(&mut list_qb, filter);
    list_qb.push(" ORDER BY created_at DESC, id DESC LIMIT ");
    list_qb.push_bind(limit);
    list_qb.push(" OFFSET ");
    list_qb.push_bind(offset);

    let rows = list_qb.build().fetch_all(&mut *tx).await.map_err(db_err)?;
    let promotion_ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|row| match row.try_get("is_on_sale") {
            Ok(true) => Some(row.try_get("id").map_err(db_err)),
            Ok(false) => None,
            Err(error) => Some(Err(db_err(error))),
        })
        .collect::<Result<_, _>>()?;
    let mut references = compute_admin_omnibus_batch(&mut tx, &promotion_ids).await?;
    tx.commit().await.map_err(db_err)?;
    let mut items = Vec::with_capacity(rows.len());

    for r in &rows {
        let id: Uuid = r.try_get("id").map_err(db_err)?;
        let sku: String = r.try_get("sku").map_err(db_err)?;
        let base_price: Option<Decimal> = r.try_get("base_price").map_err(db_err)?;
        let promo_price: Option<Decimal> = r.try_get("promo_price").map_err(db_err)?;
        let promo_ends_at: Option<OffsetDateTime> = r.try_get("promo_ends_at").map_err(db_err)?;
        let price_tax_included: Option<bool> = r.try_get("tax_included").map_err(db_err)?;
        let currency_raw: Option<String> = r.try_get("currency_code").map_err(db_err)?;
        let minor_units_opt: Option<i16> = r.try_get("minor_units").map_err(db_err)?;
        let is_on_sale: bool = r.try_get("is_on_sale").map_err(db_err)?;
        let unit_measure: Option<String> = r.try_get("unit_measure").map_err(db_err)?;
        let unit_quantity: Option<Decimal> = r.try_get("unit_quantity").map_err(db_err)?;

        let effective_price = match (base_price, promo_price) {
            (Some(b), Some(p)) if p < b => Some(p),
            (Some(b), _) => Some(b),
            _ => None,
        };

        let (price_display, currency_code, unit_price_display, active_promotion) =
            match (effective_price, currency_raw.as_deref(), minor_units_opt) {
                (Some(amt), Some(cur_str), Some(minor_i16)) => {
                    let cur = parse_currency(cur_str)?;
                    let minor = minor_i16 as u32;
                    let eff_money = Money::rounded(amt, cur, minor);
                    let eff_display = eff_money
                        .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, minor);
                    let up_display = compute_unit_price(
                        eff_money,
                        minor,
                        unit_measure.as_deref(),
                        unit_quantity,
                    )
                    .map(|u| u.unit_price_display);

                    let promo_summary = if is_on_sale {
                        let reference = references.remove(&id);
                        let (reference_price_display, compliance_warning) = match reference {
                            Some(result) if result.show_discount_badge => {
                                (result.reference_price_display, None)
                            }
                            Some(result) => (None, result.compliance_warning),
                            None => (None, None),
                        };
                        Some(AdminProductActivePromotion {
                            price_display: eff_display.clone(),
                            reference_price_display,
                            compliance_warning,
                            ends_at: promo_ends_at,
                        })
                    } else {
                        None
                    };

                    (
                        Some(eff_display),
                        Some(cur.as_str().to_owned()),
                        up_display,
                        promo_summary,
                    )
                }
                _ => (None, None, None, None),
            };

        let available_qty_dec: Option<Decimal> = r.try_get("available_qty").map_err(db_err)?;
        let low_stock_dec: Option<Decimal> = r.try_get("low_stock_threshold").map_err(db_err)?;
        let thumbnail_key: Option<String> = r.try_get("thumbnail_storage_key").map_err(db_err)?;
        let completeness_issues = collect_completeness_issues(
            r.try_get("missing_image").map_err(db_err)?,
            r.try_get("missing_gpsr_manufacturer").map_err(db_err)?,
            r.try_get("missing_category").map_err(db_err)?,
            r.try_get("missing_required_attribute").map_err(db_err)?,
            r.try_get("missing_active_variants").map_err(db_err)?,
        );

        let name_opt: Option<String> = r.try_get("name").map_err(db_err)?;
        items.push(AdminProductSummary {
            id,
            sku: sku.clone(),
            product_type: r.try_get("product_type").map_err(db_err)?,
            parent_id: r.try_get("parent_id").map_err(db_err)?,
            parent_name: r.try_get("parent_name").map_err(db_err)?,
            variant_count: r.try_get("variant_count").map_err(db_err)?,
            active_variant_count: r.try_get("active_variant_count").map_err(db_err)?,
            has_price_range: r.try_get("has_price_range").map_err(db_err)?,
            status: r.try_get("status").map_err(db_err)?,
            visibility: r.try_get("visibility").map_err(db_err)?,
            name: name_opt.unwrap_or(sku),
            slug: r.try_get("slug").map_err(db_err)?,
            thumbnail_url: thumbnail_key.map(|k| format!("/media/{k}")),
            primary_category_name: r.try_get("primary_category_name").map_err(db_err)?,
            price_display,
            currency_code,
            price_tax_included,
            is_on_sale,
            active_promotion,
            unit_price_display,
            available_qty: available_qty_dec.map(|v| v.normalize().to_string()),
            low_stock_threshold: low_stock_dec.map(|v| v.normalize().to_string()),
            is_low_stock: r.try_get("is_low_stock").map_err(db_err)?,
            manage_stock: r.try_get("manage_stock").map_err(db_err)?,
            completeness_issues,
            can_delete: r.try_get("can_delete").map_err(db_err)?,
            updated_at: r.try_get("updated_at").map_err(db_err)?,
        });
    }

    Ok((items, total))
}

/// Compute per-view product counts (`all`, `active`, `draft`, `archived`, `needs_completion`)
/// using the exact same shared completeness & filter CTE as [`list_admin_products`].
pub async fn count_admin_product_views(
    pool: &PgPool,
    filter: &AdminProductListFilter,
) -> Result<AdminProductViewCounts, GelyanError> {
    if let Some(kind) = filter.product_type.as_deref()
        && !ALLOWED_PRODUCT_TYPES.contains(&kind.trim())
    {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "unsupported product type filter".to_owned(),
            fields: BTreeMap::from([(
                "product_type".to_owned(),
                vec!["expected simple, virtual, or configurable".to_owned()],
            )]),
        });
    }

    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new("");
    push_products_base_cte(&mut qb, filter);
    qb.push(
        r#"
        SELECT
            COUNT(*)::bigint AS all_count,
            COUNT(*) FILTER (WHERE status = 'active')::bigint AS active_count,
            COUNT(*) FILTER (WHERE status = 'draft')::bigint AS draft_count,
            COUNT(*) FILTER (WHERE status = 'archived')::bigint AS archived_count,
            COUNT(*) FILTER (WHERE needs_completion = TRUE)::bigint AS needs_completion_count
        FROM enriched_products
        "#,
    );
    push_product_status_filters(&mut qb, filter);
    let row = qb.build().fetch_one(pool).await.map_err(db_err)?;
    Ok(AdminProductViewCounts {
        all: row.try_get("all_count").map_err(db_err)?,
        active: row.try_get("active_count").map_err(db_err)?,
        draft: row.try_get("draft_count").map_err(db_err)?,
        archived: row.try_get("archived_count").map_err(db_err)?,
        needs_completion: row.try_get("needs_completion_count").map_err(db_err)?,
    })
}

/// Load up to the shared dashboard budget, prioritizing tracked ruptures and low stock.
pub(crate) async fn load_dashboard_catalog(
    tx: &mut Transaction<'_, Postgres>,
    limit: i64,
) -> Result<
    (
        Vec<AdminDashboardLowStockItem>,
        Vec<AdminDashboardIncompleteProduct>,
    ),
    GelyanError,
> {
    let rows = sqlx::query!(
        r#"
        WITH watch AS (
            SELECT p.id, p.sku, p.status, h.available_qty, h.low_stock_threshold,
                   h.missing_image, h.missing_gpsr_manufacturer, h.missing_category,
                   h.missing_required_attribute, h.missing_active_variants,
                   h.manage_stock AND h.stock_state IN ('low', 'out') AS stock_alert,
                   p.status = 'draft' AND (h.missing_image OR h.missing_gpsr_manufacturer
                       OR h.missing_category OR h.missing_required_attribute
                       OR h.missing_active_variants) AS incomplete
            FROM products p JOIN admin_product_health h ON h.id = p.id
            WHERE p.status <> 'archived'
        )
        SELECT w.id AS "id!", w.sku AS "sku!", COALESCE(t.name, w.sku) AS "name!",
               w.available_qty AS "available_qty: Decimal",
               w.low_stock_threshold AS "low_stock_threshold: Decimal",
               w.stock_alert AS "stock_alert!", w.incomplete AS "incomplete!",
               w.missing_image AS "missing_image!",
               w.missing_gpsr_manufacturer AS "missing_gpsr_manufacturer!",
               w.missing_category AS "missing_category!",
               w.missing_required_attribute AS "missing_required_attribute!",
               w.missing_active_variants AS "missing_active_variants!"
        FROM watch w
        LEFT JOIN LATERAL (
            SELECT tr.name FROM product_translations tr
            JOIN stores s ON s.id = tr.store_id
            WHERE tr.product_id = w.id
            ORDER BY s.is_active DESC, s.is_default DESC, s.created_at, s.id
            LIMIT 1
        ) t ON TRUE
        WHERE w.stock_alert OR w.incomplete
        ORDER BY w.stock_alert DESC, COALESCE(w.available_qty, 0), w.sku
        LIMIT $1
        "#,
        limit
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    let mut low_stock = Vec::new();
    let mut incomplete = Vec::new();
    for row in rows {
        if row.stock_alert {
            low_stock.push(AdminDashboardLowStockItem {
                product_id: row.id,
                sku: row.sku,
                name: row.name,
                available_qty: row
                    .available_qty
                    .unwrap_or_default()
                    .normalize()
                    .to_string(),
                low_stock_threshold: row
                    .low_stock_threshold
                    .map(|qty| qty.normalize().to_string()),
            });
        } else if row.incomplete {
            incomplete.push(AdminDashboardIncompleteProduct {
                product_id: row.id,
                sku: row.sku,
                name: row.name,
                completeness_issues: collect_completeness_issues(
                    row.missing_image,
                    row.missing_gpsr_manufacturer,
                    row.missing_category,
                    row.missing_required_attribute,
                    row.missing_active_variants,
                ),
            });
        }
    }
    Ok((low_stock, incomplete))
}

/// Fetch complete Admin product detail including translations, channels, categories, stock,
/// prices, promotions, `price_history`, live Omnibus 30-day status, and media.
pub async fn get_admin_product(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<AdminProductDetail, GelyanError> {
    get_admin_product_for_store(pool, product_id, None).await
}

/// Return the product with public pricing for the requested store's channel.
pub async fn get_admin_product_for_store(
    pool: &PgPool,
    product_id: Uuid,
    store_id: Option<Uuid>,
) -> Result<AdminProductDetail, GelyanError> {
    let p = sqlx::query!(
        r#"
        SELECT
            id, sku, product_type, parent_id, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            rapidly_perishable, is_withdrawal_excluded, withdrawal_exclusion_reason,
            gpsr_manufacturer, gpsr_eu_responsible, gpsr_safety_warnings_i18n,
            attributes, created_at, updated_at,
            (
                status = 'draft'
                AND NOT EXISTS(SELECT 1 FROM price_history ph WHERE ph.product_id = products.id)
                AND NOT EXISTS(SELECT 1 FROM order_items oi WHERE oi.product_id = products.id)
                AND NOT EXISTS(SELECT 1 FROM inventory_reservations ir WHERE ir.product_id = products.id)
                AND NOT EXISTS(SELECT 1 FROM products ch WHERE ch.parent_id = products.id)
            ) AS "can_delete!"
        FROM products
        WHERE id = $1
        "#,
        product_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {product_id}"),
    })?;

    let channels = sqlx::query!(
        r#"
        SELECT c.id AS channel_id, c.code AS channel_code, c.name AS channel_name,
               COALESCE(pc.is_enabled, FALSE) AS "is_enabled!"
        FROM channels c
        LEFT JOIN product_channels pc
          ON pc.channel_id = c.id AND pc.product_id = $1
        ORDER BY c.created_at ASC
        "#,
        product_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?
    .into_iter()
    .map(|r| ProductChannelView {
        channel_id: r.channel_id,
        channel_code: r.channel_code,
        channel_name: r.channel_name,
        is_enabled: r.is_enabled,
    })
    .collect();

    let translations = sqlx::query!(
        r#"
        SELECT
            pt.store_id,
            s.code AS store_code,
            pt.name,
            pt.slug,
            pt.short_description,
            pt.description,
            pt.meta_title,
            pt.meta_description,
            pt.attributes_i18n
        FROM product_translations pt
        JOIN stores s ON s.id = pt.store_id
        WHERE pt.product_id = $1
        ORDER BY s.is_active DESC, s.is_default DESC, s.created_at ASC, s.id ASC
        "#,
        product_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?
    .into_iter()
    .map(|r| ProductTranslationView {
        store_id: r.store_id,
        store_code: r.store_code,
        name: r.name,
        slug: r.slug,
        short_description: r.short_description,
        description: r.description,
        meta_title: r.meta_title,
        meta_description: r.meta_description,
        attributes_i18n: r.attributes_i18n,
    })
    .collect();

    let categories: Vec<ProductCategoryLinkView> = sqlx::query!(
        r#"
        SELECT category_id, position
        FROM product_categories
        WHERE product_id = $1
        ORDER BY position ASC, category_id ASC
        "#,
        product_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?
    .into_iter()
    .map(|r| ProductCategoryLinkView {
        category_id: r.category_id,
        position: r.position,
    })
    .collect();

    let inv_row = sqlx::query!(
        r#"
        SELECT source_code, quantity, reserved_qty, manage_stock, allow_backorder, low_stock_threshold
        FROM inventory_items
        WHERE product_id = $1 AND source_code = 'default'
        "#,
        product_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let inventory = match inv_row {
        Some(r) => ProductInventoryView {
            source_code: r.source_code,
            quantity: r.quantity.normalize().to_string(),
            reserved_qty: r.reserved_qty.normalize().to_string(),
            available_qty: (r.quantity - r.reserved_qty).normalize().to_string(),
            manage_stock: r.manage_stock,
            allow_backorder: r.allow_backorder,
            low_stock_threshold: r.low_stock_threshold.map(|v| v.normalize().to_string()),
        },
        None => ProductInventoryView {
            source_code: "default".to_owned(),
            quantity: "0".to_owned(),
            reserved_qty: "0".to_owned(),
            available_qty: "0".to_owned(),
            manage_stock: !matches!(p.product_type.as_str(), "virtual" | "configurable"),
            allow_backorder: false,
            low_stock_threshold: None,
        },
    };

    let prices = list_product_prices(pool, product_id).await?;
    let promotions = list_product_promotions(pool, product_id).await?;
    let price_history = list_product_price_history(pool, product_id).await?;

    let scope: Option<(Uuid, String, i16)> = if let Some(store_id) = store_id {
        sqlx::query_as(
            r#"
            SELECT c.id, c.base_currency, cur.minor_units
            FROM stores s
            JOIN channels c ON c.id = s.channel_id AND c.is_active
            JOIN currencies cur ON cur.code = c.base_currency
            JOIN product_channels pc ON pc.channel_id = c.id AND pc.is_enabled
            WHERE s.id = $2 AND s.is_active AND pc.product_id = $1
              AND EXISTS (
                  SELECT 1 FROM product_prices pp
                  WHERE pp.product_id = $1 AND pp.channel_id = c.id
                    AND pp.currency_code = c.base_currency AND pp.tax_included = c.default_tax_included
                    AND pp.customer_group_id IS NULL AND pp.min_qty = 1 AND pp.valid_period @> now()
              )
            "#,
        )
        .bind(product_id)
        .bind(store_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
    } else {
        sqlx::query_as(
            "SELECT channel_id, currency_code, minor_units FROM admin_catalog_public_price WHERE product_id = $1",
        )
        .bind(product_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
    };

    let (omnibus, lowest_price_30d_display, unit_price) =
        if let Some((channel_id, currency, minor)) = scope {
            let cur = parse_currency(&currency)?;
            let eval_now = OffsetDateTime::now_utc();
            let omni = compute_omnibus_reference_for_locale(
                pool,
                product_id,
                channel_id,
                cur,
                eval_now,
                DEFAULT_DISPLAY_LOCALE,
            )
            .await?;
            let lowest_30d =
                compute_lowest_price_30d_display(pool, product_id, channel_id, cur, eval_now)
                    .await?;
            let up = omni.as_ref().and_then(|o| {
                compute_unit_price(
                    o.current_price,
                    minor as u32,
                    p.unit_measure.as_deref(),
                    p.unit_quantity,
                )
            });
            (omni, lowest_30d, up)
        } else {
            (None, None, None)
        };

    let media = list_product_media_rows(pool, product_id).await?;
    let (image, manufacturer, category, attribute, active_variants): (bool, bool, bool, bool, bool) = sqlx::query_as(
        "SELECT missing_image, missing_gpsr_manufacturer, missing_category, missing_required_attribute, missing_active_variants FROM admin_product_health WHERE id = $1",
    ).bind(product_id).fetch_one(pool).await.map_err(db_err)?;
    let completeness_issues =
        collect_completeness_issues(image, manufacturer, category, attribute, active_variants);

    let (parent_name, parent_sku, inherited_gpsr) = if let Some(pid) = p.parent_id {
        let par = sqlx::query!(
            r#"
            SELECT
                par.sku,
                COALESCE(pt_p.name, par.sku) AS "name!",
                par.gpsr_manufacturer,
                par.gpsr_eu_responsible,
                par.gpsr_safety_warnings_i18n,
                par.is_withdrawal_excluded,
                par.withdrawal_exclusion_reason
            FROM products par
            LEFT JOIN LATERAL (
                SELECT t2.name
                FROM product_translations t2
                JOIN stores s2 ON s2.id = t2.store_id
                WHERE t2.product_id = par.id
                ORDER BY s2.is_active DESC, s2.is_default DESC, s2.created_at ASC, s2.id ASC
                LIMIT 1
            ) pt_p ON TRUE
            WHERE par.id = $1
            "#,
            pid,
        )
        .fetch_optional(pool)
        .await
        .map_err(db_err)?;
        if let Some(par) = par {
            let gpsr = AdminInheritedGpsrView {
                gpsr_manufacturer: p.gpsr_manufacturer.clone().or(par.gpsr_manufacturer),
                gpsr_eu_responsible: p.gpsr_eu_responsible.clone().or(par.gpsr_eu_responsible),
                gpsr_safety_warnings_i18n: p
                    .gpsr_safety_warnings_i18n
                    .clone()
                    .or(par.gpsr_safety_warnings_i18n),
                is_withdrawal_excluded: par.is_withdrawal_excluded,
                withdrawal_exclusion_reason: par.withdrawal_exclusion_reason,
            };
            (Some(par.name), Some(par.sku), Some(gpsr))
        } else {
            (None, None, None)
        }
    } else {
        (None, None, None)
    };

    let (variant_axes, variants) = if p.product_type == "configurable" {
        let mut vtx = pool.begin().await.map_err(db_err)?;
        let axes = load_product_variant_axes_tx(&mut vtx, product_id).await?;
        let vars = load_product_variants_tx(&mut vtx, product_id, &axes).await?;
        vtx.commit().await.map_err(db_err)?;
        (axes, vars)
    } else if let Some(pid) = p.parent_id {
        let mut vtx = pool.begin().await.map_err(db_err)?;
        let axes = load_product_variant_axes_tx(&mut vtx, pid).await?;
        vtx.commit().await.map_err(db_err)?;
        (axes, Vec::new())
    } else {
        (Vec::new(), Vec::new())
    };

    Ok(AdminProductDetail {
        id: p.id,
        sku: p.sku,
        product_type: p.product_type,
        parent_id: p.parent_id,
        parent_name,
        parent_sku,
        variant_axes,
        variants,
        inherited_gpsr,
        attribute_set_id: p.attribute_set_id,
        tax_class_id: p.tax_class_id,
        status: p.status,
        visibility: p.visibility,
        weight_grams: p.weight_grams,
        unit_measure: p.unit_measure,
        unit_quantity: p.unit_quantity.map(|v| v.normalize().to_string()),
        unit_price,
        rapidly_perishable: p.rapidly_perishable,
        is_withdrawal_excluded: p.is_withdrawal_excluded,
        withdrawal_exclusion_reason: p.withdrawal_exclusion_reason,
        gpsr_manufacturer: p.gpsr_manufacturer,
        gpsr_eu_responsible: p.gpsr_eu_responsible,
        gpsr_safety_warnings_i18n: p.gpsr_safety_warnings_i18n,
        attributes: p.attributes,
        channels,
        translations,
        categories,
        inventory,
        prices,
        promotions,
        price_history,
        omnibus,
        lowest_price_30d_display,
        completeness_issues,
        media,
        can_delete: p.can_delete,
        created_at: p.created_at,
        updated_at: p.updated_at,
    })
}

/// List ordered media rows for a product.
pub async fn list_product_media_rows(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<ProductMediaView>, GelyanError> {
    let mut conn = pool.acquire().await.map_err(db_err)?;
    let mut media = load_product_media_batch(&mut conn, &[product_id]).await?;
    Ok(media.remove(&product_id).unwrap_or_default())
}

pub(crate) async fn load_product_media_batch(
    conn: &mut sqlx::PgConnection,
    product_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Vec<ProductMediaView>>, GelyanError> {
    if product_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query!(
        r#"
        SELECT id, product_id, storage_key, mime_type, alt_i18n, role, position, created_at,
               width, height, variants
        FROM product_media
        WHERE product_id = ANY($1)
        ORDER BY position ASC, created_at ASC
        "#,
        product_ids,
    )
    .fetch_all(conn)
    .await
    .map_err(db_err)?;

    let mut media = BTreeMap::<Uuid, Vec<ProductMediaView>>::new();
    for r in rows {
        media
            .entry(r.product_id)
            .or_default()
            .push(ProductMediaView {
                url: format!("/media/{}", r.storage_key),
                variants: crate::media::media_image_variants(
                    &r.storage_key,
                    r.width,
                    r.height,
                    &r.variants,
                ),
                width: r.width,
                height: r.height,
                id: r.id,
                product_id: r.product_id,
                storage_key: r.storage_key,
                mime_type: r.mime_type,
                alt_i18n: r.alt_i18n,
                role: r.role,
                position: r.position,
                created_at: r.created_at,
            });
    }
    Ok(media)
}

/// Create a new product (`simple`, `virtual`, or `configurable`) with strict hybrid attribute,
/// GPSR, unit-pricing, and Art. L221-28 validation.
pub async fn create_admin_product(
    pool: &PgPool,
    input: &CreateAdminProductInput,
) -> Result<AdminProductDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    let product_id = create_admin_product_tx(&mut tx, None, input).await?;
    tx.commit().await.map_err(db_err)?;
    get_admin_product(pool, product_id).await
}

/// [`create_admin_product`] inside the caller's transaction (P1.4d import batches).
///
/// `preassigned_id` lets the import write a product's media files under their final
/// `products/{id}/` storage key before the batch transaction opens.
pub(crate) async fn create_admin_product_tx(
    tx: &mut Transaction<'_, Postgres>,
    preassigned_id: Option<Uuid>,
    input: &CreateAdminProductInput,
) -> Result<Uuid, GelyanError> {
    let sku = input.sku.trim();
    let product_type = input
        .product_type
        .as_deref()
        .map(str::trim)
        .unwrap_or(CREATED_PRODUCT_TYPE);
    let status = input.status.trim();
    let visibility = input.visibility.trim();

    if product_type == "configurable"
        && (input.inventory.is_some() || input.initial_price.is_some())
    {
        return Err(GelyanError::Validation {
            code: "configurable_managed_by_variants".to_owned(),
            message: "configurable products cannot have direct prices or inventory; manage them on variants".to_owned(),
            fields: BTreeMap::new(),
        });
    }

    let mut fields = BTreeMap::new();
    validate_sku(sku, &mut fields);
    if !ALLOWED_PRODUCT_TYPES.contains(&product_type) {
        fields.insert(
            "product_type".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_PRODUCT_TYPES.join(", ")
            )],
        );
    }
    if !ALLOWED_PRODUCT_STATUSES.contains(&status) {
        fields.insert(
            "status".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_PRODUCT_STATUSES.join(", ")
            )],
        );
    }
    if !ALLOWED_PRODUCT_VISIBILITIES.contains(&visibility) {
        fields.insert(
            "visibility".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_PRODUCT_VISIBILITIES.join(", ")
            )],
        );
    }
    if matches!(product_type, "virtual" | "configurable") && input.weight_grams.is_some() {
        fields.insert(
            "weight_grams".to_owned(),
            vec![format!(
                "{product_type} products must not specify weight_grams"
            )],
        );
    }
    validate_product_metadata(
        input.weight_grams,
        input.unit_measure.as_deref(),
        input.unit_quantity,
        input.is_withdrawal_excluded,
        input.withdrawal_exclusion_reason.as_deref(),
        input.gpsr_manufacturer.as_ref(),
        input.gpsr_eu_responsible.as_ref(),
        input.gpsr_safety_warnings_i18n.as_ref(),
        &mut fields,
    );
    validate_active_physical_weight(status, product_type, input.weight_grams, &mut fields);
    validate_translations_shape(&input.translations, &mut fields);
    if let Some(ref inv) = input.inventory {
        validate_inventory_input(inv, Decimal::ZERO, &mut fields);
    }

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid product payload".to_owned(),
            fields,
        });
    }

    // Verify tax class exists and is a product tax class.
    let tax_class_type: Option<String> = sqlx::query_scalar!(
        "SELECT class_type FROM tax_classes WHERE id = $1",
        input.tax_class_id
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    if tax_class_type.as_deref() != Some("product") {
        let mut f = BTreeMap::new();
        f.insert(
            "tax_class_id".to_owned(),
            vec!["must reference an existing 'product' tax class".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid tax_class_id".to_owned(),
            fields: f,
        });
    }

    // Verify attribute set exists and validate global + translatable attributes strictly.
    let set_exists: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM attribute_sets WHERE id = $1) AS "exists!""#,
        input.attribute_set_id,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if !set_exists {
        let mut f = BTreeMap::new();
        f.insert(
            "attribute_set_id".to_owned(),
            vec!["unknown attribute_set_id".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "unknown attribute set".to_owned(),
            fields: f,
        });
    }

    let set_items = load_attribute_definitions_for_set_tx(tx, input.attribute_set_id).await?;
    let enforce_required = status == "active";
    validate_product_attributes(
        &set_items,
        &input.attributes,
        false,
        enforce_required,
        "attributes",
    )?;
    for tr in &input.translations {
        validate_product_attributes(
            &set_items,
            &tr.attributes_i18n,
            true,
            false,
            &format!("translations.{}.attributes_i18n", tr.store_id),
        )?;
    }

    let unit_measure = input
        .unit_measure
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let withdrawal_reason = input
        .withdrawal_exclusion_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let product_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO products (
            id, sku, product_type, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            is_withdrawal_excluded, withdrawal_exclusion_reason,
            gpsr_manufacturer, gpsr_eu_responsible, gpsr_safety_warnings_i18n,
            attributes, rapidly_perishable
        )
        VALUES (
            COALESCE($17::uuid, uuidv7()), $1, $15, $2, $3,
            $4, $5, $6,
            $7, $8,
            $9, $10,
            $11, $12, $13,
            $14, $16
        )
        RETURNING id
        "#,
        sku,
        input.attribute_set_id,
        input.tax_class_id,
        status,
        visibility,
        input.weight_grams,
        unit_measure,
        input.unit_quantity,
        input.is_withdrawal_excluded,
        withdrawal_reason,
        input.gpsr_manufacturer,
        input.gpsr_eu_responsible,
        input.gpsr_safety_warnings_i18n,
        input.attributes,
        product_type,
        input.rapidly_perishable,
        preassigned_id,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| map_product_conflict(err, sku))?;

    // Channels
    for ch in &input.channels {
        sqlx::query!(
            r#"
            INSERT INTO product_channels (product_id, channel_id, is_enabled)
            VALUES ($1, $2, $3)
            ON CONFLICT (product_id, channel_id) DO UPDATE SET is_enabled = EXCLUDED.is_enabled
            "#,
            product_id,
            ch.channel_id,
            ch.is_enabled,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    // Translations & canonical route_aliases (omitted for `not_visible` products, Spec §6.5.3)
    for tr in &input.translations {
        let slug = tr.slug.trim();
        let description = sanitized_description(tr.description.as_deref());
        sqlx::query!(
            r#"
            INSERT INTO product_translations (
                product_id, store_id, name, slug,
                short_description, description, meta_title, meta_description, attributes_i18n
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            "#,
            product_id,
            tr.store_id,
            tr.name.trim(),
            slug,
            tr.short_description.as_deref().map(str::trim),
            description.as_deref(),
            tr.meta_title.as_deref().map(str::trim),
            tr.meta_description.as_deref().map(str::trim),
            tr.attributes_i18n,
        )
        .execute(&mut **tx)
        .await
        .map_err(|err| map_slug_conflict(err, slug))?;

        if visibility != "not_visible" {
            let _ =
                sync_canonical_route_alias_tx(tx, tr.store_id, "product", product_id, slug).await?;
        }
    }

    // Categories
    replace_product_categories_tx(tx, product_id, &input.category_ids).await?;

    // Default warehouse inventory row (skipped for `configurable`; default `manage_stock = false` for `virtual`)
    if product_type != "configurable" {
        let inv = input.inventory.clone().unwrap_or(ProductInventoryInput {
            quantity: Decimal::ZERO,
            manage_stock: product_type != "virtual",
            allow_backorder: false,
            low_stock_threshold: None,
        });
        sqlx::query!(
            r#"
            INSERT INTO inventory_items (
                product_id, source_code, quantity, reserved_qty,
                manage_stock, allow_backorder, low_stock_threshold
            )
            VALUES ($1, 'default', $2, 0, $3, $4, $5)
            "#,
            product_id,
            inv.quantity,
            inv.manage_stock,
            inv.allow_backorder,
            inv.low_stock_threshold,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    // Optional initial base price (same validation & Omnibus period guard as `create_product_price`).
    if let Some(ref price_in) = input.initial_price {
        let mut price_fields = BTreeMap::new();
        if price_in.price < Decimal::ZERO {
            price_fields.insert(
                "initial_price.price".to_owned(),
                vec!["must be >= 0".to_owned()],
            );
        }
        if price_in.min_qty <= Decimal::ZERO {
            price_fields.insert(
                "initial_price.min_qty".to_owned(),
                vec!["must be > 0".to_owned()],
            );
        }
        if let Some(valid_to) = price_in.valid_to
            && valid_to <= price_in.valid_from
        {
            price_fields.insert(
                "initial_price.valid_to".to_owned(),
                vec!["must be strictly greater than valid_from".to_owned()],
            );
        }
        if !price_fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid initial price".to_owned(),
                fields: price_fields,
            });
        }
        let tx_now = transaction_now_tx(tx).await?;
        let valid_from =
            guard_new_period_start(status, price_in.valid_from, price_in.valid_to, tx_now)?;
        let minor_units: i16 = sqlx::query_scalar!(
            "SELECT minor_units FROM currencies WHERE code = $1",
            price_in.currency_code.as_str(),
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| {
            let mut f = BTreeMap::new();
            f.insert(
                "initial_price.currency_code".to_owned(),
                vec!["unknown currency".to_owned()],
            );
            GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "unknown currency code".to_owned(),
                fields: f,
            }
        })?;
        let rounded = round_currency(price_in.price, minor_units as u32);
        sqlx::query!(
            r#"
            INSERT INTO product_prices (
                product_id, channel_id, customer_group_id, min_qty,
                currency_code, tax_included, price, valid_period
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, tstzrange($8, $9, '[)'))
            "#,
            product_id,
            price_in.channel_id,
            price_in.customer_group_id,
            price_in.min_qty,
            price_in.currency_code.as_str(),
            price_in.tax_included,
            rounded,
            valid_from,
            price_in.valid_to,
        )
        .execute(&mut **tx)
        .await
        .map_err(map_price_range_err)?;
    }

    // `price_history` is ONLY populated once `status == 'active'`.
    if status == "active" {
        snapshot_active_prices_to_history_tx(tx, product_id).await?;
        enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    if enforce_required {
        ensure_admin_product_required_attributes(tx, product_id).await?;
    }
    Ok(product_id)
}

/// Update an existing simple product (partial dirty-only patch).
///
/// - Enforces strict attribute validation against the product's attribute set.
/// - Emits automatic `301` redirects in `route_aliases` (`is_system_managed = TRUE`) on slug rename.
/// - Prevents reverting an activated/sold product back to `draft` (must use `archived`).
/// - Populates `price_history` on `draft -> active` transition.
/// - Enqueues `async_jobs` search upsert/delete outside any Meilisearch network call.
pub async fn update_admin_product(
    pool: &PgPool,
    product_id: Uuid,
    input: &UpdateAdminProductInput,
) -> Result<AdminProductDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    update_admin_product_tx(&mut tx, product_id, input).await?;
    tx.commit().await.map_err(db_err)?;
    get_admin_product(pool, product_id).await
}

/// [`update_admin_product`] inside the caller's transaction (P1.4d import batches).
pub(crate) async fn update_admin_product_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    input: &UpdateAdminProductInput,
) -> Result<(), GelyanError> {
    let locked_parent =
        sqlx::query_scalar!("SELECT parent_id FROM products WHERE id = $1", product_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_err)?
            .flatten();
    if let Some(parent_id) = locked_parent {
        sqlx::query_scalar!(
            "SELECT id FROM products WHERE id = $1 FOR UPDATE",
            parent_id
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    let existing = sqlx::query!(
        r#"
        SELECT
            id, sku, product_type, parent_id, attribute_set_id, tax_class_id, status, visibility,
            weight_grams, unit_measure, unit_quantity,
            is_withdrawal_excluded, withdrawal_exclusion_reason,
            gpsr_manufacturer, gpsr_eu_responsible, gpsr_safety_warnings_i18n,
            attributes
        FROM products
        WHERE id = $1
        -- NO KEY UPDATE (not UPDATE): never conflicts with the `FOR KEY SHARE` lock that
        -- PlaceOrder's `order_items` / `inventory_reservations` FKs take on `products` AFTER
        -- locking `inventory_items` — a plain `FOR UPDATE` here deadlocks with checkout.
        FOR NO KEY UPDATE
        "#,
        product_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {product_id}"),
    })?;

    if locked_parent != existing.parent_id {
        return Err(GelyanError::Conflict {
            code: "variant_parent_changed".to_owned(),
            message: "variant attachment changed; reload the product and retry".to_owned(),
        });
    }

    if existing.product_type == "configurable" && input.inventory.is_some() {
        return Err(GelyanError::Validation {
            code: "configurable_managed_by_variants".to_owned(),
            message: "configurable products cannot have direct inventory; manage stock on variants"
                .to_owned(),
            fields: BTreeMap::new(),
        });
    }

    if let Some(sku) = input
        .sku
        .as_deref()
        .map(str::trim)
        .filter(|sku| *sku != existing.sku)
    {
        let mut fields = BTreeMap::new();
        validate_sku(sku, &mut fields);
        if !fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid product SKU".to_owned(),
                fields,
            });
        }
        let updated = sqlx::query(
            r#"
            UPDATE products SET sku = $2
            WHERE id = $1 AND status = 'draft'
              AND NOT EXISTS (SELECT 1 FROM price_history WHERE product_id = $1)
              AND NOT EXISTS (SELECT 1 FROM order_items WHERE product_id = $1)
              AND NOT EXISTS (SELECT 1 FROM inventory_reservations WHERE product_id = $1)
            "#,
        )
        .bind(product_id)
        .bind(sku)
        .execute(&mut **tx)
        .await
        .map_err(|error| map_product_conflict(error, sku))?;
        if updated.rows_affected() == 0 {
            return Err(GelyanError::Conflict {
                code: "product_sku_locked".to_owned(),
                message: "only a never-published draft can change its SKU".to_owned(),
            });
        }
    }

    let new_attribute_set_id = input.attribute_set_id.unwrap_or(existing.attribute_set_id);
    let new_tax_class_id = input.tax_class_id.unwrap_or(existing.tax_class_id);
    let new_status = input
        .status
        .as_deref()
        .map(str::trim)
        .unwrap_or(&existing.status)
        .to_owned();
    let new_visibility = input
        .visibility
        .as_deref()
        .map(str::trim)
        .unwrap_or(&existing.visibility)
        .to_owned();
    let new_weight_grams = input.weight_grams.unwrap_or(existing.weight_grams);
    let new_unit_measure = match &input.unit_measure {
        Some(opt) => opt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        None => existing.unit_measure,
    };
    let new_unit_quantity = input.unit_quantity.unwrap_or(existing.unit_quantity);
    let new_is_withdrawal_excluded = input
        .is_withdrawal_excluded
        .unwrap_or(existing.is_withdrawal_excluded);
    let new_withdrawal_reason = match &input.withdrawal_exclusion_reason {
        Some(opt) => opt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        None => existing.withdrawal_exclusion_reason,
    };
    let new_gpsr_manufacturer = match &input.gpsr_manufacturer {
        Some(opt) => opt.clone(),
        None => existing.gpsr_manufacturer,
    };
    let new_gpsr_eu_responsible = match &input.gpsr_eu_responsible {
        Some(opt) => opt.clone(),
        None => existing.gpsr_eu_responsible,
    };
    let new_gpsr_warnings = match &input.gpsr_safety_warnings_i18n {
        Some(opt) => opt.clone(),
        None => existing.gpsr_safety_warnings_i18n,
    };
    let new_attributes = input
        .attributes
        .clone()
        .unwrap_or_else(|| existing.attributes.clone());

    let mut fields = BTreeMap::new();
    if !ALLOWED_PRODUCT_STATUSES.contains(&new_status.as_str()) {
        fields.insert(
            "status".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_PRODUCT_STATUSES.join(", ")
            )],
        );
    }
    if existing.status != "draft" && new_status == "draft" {
        fields.insert(
            "status".to_owned(),
            vec![
                "an active or archived product cannot revert to 'draft'; archive it instead"
                    .to_owned(),
            ],
        );
    }
    if !ALLOWED_PRODUCT_VISIBILITIES.contains(&new_visibility.as_str()) {
        fields.insert(
            "visibility".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_PRODUCT_VISIBILITIES.join(", ")
            )],
        );
    }
    if matches!(existing.product_type.as_str(), "virtual" | "configurable")
        && new_weight_grams.is_some()
    {
        fields.insert(
            "weight_grams".to_owned(),
            vec![format!(
                "{} products must not specify weight_grams",
                existing.product_type
            )],
        );
    }
    validate_product_metadata(
        new_weight_grams,
        new_unit_measure.as_deref(),
        new_unit_quantity,
        new_is_withdrawal_excluded,
        new_withdrawal_reason.as_deref(),
        new_gpsr_manufacturer.as_ref(),
        new_gpsr_eu_responsible.as_ref(),
        new_gpsr_warnings.as_ref(),
        &mut fields,
    );
    validate_active_physical_weight(
        &new_status,
        &existing.product_type,
        new_weight_grams,
        &mut fields,
    );
    if let Some(ref translations) = input.translations {
        validate_translations_shape(translations, &mut fields);
    }

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid product update".to_owned(),
            fields,
        });
    }

    // Validate tax class when changed.
    if new_tax_class_id != existing.tax_class_id {
        let tc_type: Option<String> = sqlx::query_scalar!(
            "SELECT class_type FROM tax_classes WHERE id = $1",
            new_tax_class_id
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?;
        if tc_type.as_deref() != Some("product") {
            let mut f = BTreeMap::new();
            f.insert(
                "tax_class_id".to_owned(),
                vec!["must reference an existing 'product' tax class".to_owned()],
            );
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid tax_class_id".to_owned(),
                fields: f,
            });
        }
    }

    // Enforce attribute_set_id immutability when variants or axes are attached (Spec §1.2.4).
    if new_attribute_set_id != existing.attribute_set_id {
        if existing.parent_id.is_some() {
            return Err(GelyanError::Conflict {
                code: "attribute_set_locked_by_variants".to_owned(),
                message: "cannot change attribute_set_id of an attached variant; detach it first"
                    .to_owned(),
            });
        }
        if existing.product_type == "configurable" {
            let locked: bool = sqlx::query_scalar!(
                r#"
                SELECT (
                    EXISTS(SELECT 1 FROM products WHERE parent_id = $1)
                    OR EXISTS(SELECT 1 FROM product_variant_axes WHERE product_id = $1)
                ) AS "locked!"
                "#,
                product_id,
            )
            .fetch_one(&mut **tx)
            .await
            .map_err(db_err)?;
            if locked {
                return Err(GelyanError::Conflict {
                    code: "attribute_set_locked_by_variants".to_owned(),
                    message: "cannot change attribute_set_id while variant axes or children exist"
                        .to_owned(),
                });
            }
        }
    }

    // Validate attributes & attributes_i18n against the target attribute set.
    let set_items = load_attribute_definitions_for_set_tx(tx, new_attribute_set_id).await?;
    let enforce_required = new_status == "active";
    if input.attributes.is_some()
        || input.attribute_set_id.is_some()
        || (existing.status != "active" && new_status == "active")
    {
        let validation_items = if existing.product_type == "configurable" {
            let axis_ids: BTreeSet<Uuid> = sqlx::query_scalar!(
                "SELECT attribute_id FROM product_variant_axes WHERE product_id = $1",
                product_id,
            )
            .fetch_all(&mut **tx)
            .await
            .map_err(db_err)?
            .into_iter()
            .collect();
            set_items
                .iter()
                .filter(|item| !axis_ids.contains(&item.attribute_id))
                .cloned()
                .collect::<Vec<_>>()
        } else {
            set_items.clone()
        };
        validate_product_attributes(
            &validation_items,
            &new_attributes,
            false,
            enforce_required,
            "attributes",
        )?;
    }

    // Recompute canonical `variant_combination_key` if an attached variant's attributes changed.
    let updated_combination_key: Option<String> = if let Some(parent_id) = existing.parent_id
        && input.attributes.is_some()
    {
        let parent_axes = load_product_variant_axes_tx(tx, parent_id).await?;
        let locked_options = sqlx::query_scalar!(
            r#"
            SELECT ao.attribute_id
            FROM product_variant_axes pva
            JOIN attribute_definitions ad ON ad.id = pva.attribute_id
            JOIN attribute_options ao ON ao.attribute_id = ad.id AND ao.code = $2::jsonb ->> ad.code
            WHERE pva.product_id = $1
            ORDER BY ao.attribute_id, ao.id
            FOR KEY SHARE OF ao
            "#,
            parent_id,
            new_attributes,
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(db_err)?;
        if locked_options.len() != parent_axes.len() {
            return Err(GelyanError::Validation {
                code: "variant_missing_axis_value".to_owned(),
                message: "each parent axis requires a registered option".to_owned(),
                fields: BTreeMap::new(),
            });
        }
        let mut pairs: Vec<(Uuid, &str)> = Vec::with_capacity(parent_axes.len());
        for ax in &parent_axes {
            let Some(opt_code) = new_attributes
                .get(&ax.attribute_code)
                .and_then(serde_json::Value::as_str)
            else {
                let mut f = BTreeMap::new();
                f.insert(
                    "attributes".to_owned(),
                    vec![format!(
                        "attached variant must specify a value for parent axis '{}'",
                        ax.attribute_code
                    )],
                );
                return Err(GelyanError::Validation {
                    code: "variant_missing_axis_value".to_owned(),
                    message: format!("missing value for parent axis '{}'", ax.attribute_code),
                    fields: f,
                });
            };
            pairs.push((ax.attribute_id, opt_code));
        }
        Some(compute_variant_combination_key(&pairs))
    } else {
        None
    };

    if let Some(ref translations) = input.translations {
        for tr in translations {
            validate_product_attributes(
                &set_items,
                &tr.attributes_i18n,
                true,
                false,
                &format!("translations.{}.attributes_i18n", tr.store_id),
            )?;
        }
    }

    sqlx::query!(
        r#"
        UPDATE products
        SET attribute_set_id = $2,
            tax_class_id = $3,
            status = $4,
            visibility = $5,
            weight_grams = $6,
            unit_measure = $7,
            unit_quantity = $8,
            is_withdrawal_excluded = $9,
            withdrawal_exclusion_reason = $10,
            gpsr_manufacturer = $11,
            gpsr_eu_responsible = $12,
            gpsr_safety_warnings_i18n = $13,
            attributes = $14,
            variant_combination_key = COALESCE($15, variant_combination_key),
            rapidly_perishable = COALESCE($16, rapidly_perishable),
            updated_at = now()
        WHERE id = $1
        "#,
        product_id,
        new_attribute_set_id,
        new_tax_class_id,
        new_status,
        new_visibility,
        new_weight_grams,
        new_unit_measure.as_deref(),
        new_unit_quantity,
        new_is_withdrawal_excluded,
        new_withdrawal_reason.as_deref(),
        new_gpsr_manufacturer,
        new_gpsr_eu_responsible,
        new_gpsr_warnings,
        new_attributes,
        updated_combination_key,
        input.rapidly_perishable,
    )
    .execute(&mut **tx)
    .await
    .map_err(|err| {
        if let sqlx::Error::Database(ref db_info) = err
            && db_info.code().as_deref() == Some("23505")
            && db_info
                .constraint()
                .is_some_and(|c| c.contains("variant_combination"))
        {
            return GelyanError::Conflict {
                code: "variant_combination_conflict".to_owned(),
                message: "another variant with this axis combination already exists on the parent product".to_owned(),
            };
        }
        db_err(err)
    })?;

    if let Some(ref channels) = input.channels {
        for ch in channels {
            sqlx::query!(
                r#"
                INSERT INTO product_channels (product_id, channel_id, is_enabled)
                VALUES ($1, $2, $3)
                ON CONFLICT (product_id, channel_id) DO UPDATE SET is_enabled = EXCLUDED.is_enabled
                "#,
                product_id,
                ch.channel_id,
                ch.is_enabled,
            )
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
        }
    }

    if let Some(ref translations) = input.translations {
        for tr in translations {
            let slug = tr.slug.trim();
            let description = sanitized_description(tr.description.as_deref());
            sqlx::query!(
                r#"
                INSERT INTO product_translations (
                    product_id, store_id, name, slug,
                    short_description, description, meta_title, meta_description, attributes_i18n
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
                ON CONFLICT (product_id, store_id) DO UPDATE
                SET name = EXCLUDED.name,
                    slug = EXCLUDED.slug,
                    short_description = EXCLUDED.short_description,
                    description = EXCLUDED.description,
                    meta_title = EXCLUDED.meta_title,
                    meta_description = EXCLUDED.meta_description,
                    attributes_i18n = EXCLUDED.attributes_i18n
                "#,
                product_id,
                tr.store_id,
                tr.name.trim(),
                slug,
                tr.short_description.as_deref().map(str::trim),
                description.as_deref(),
                tr.meta_title.as_deref().map(str::trim),
                tr.meta_description.as_deref().map(str::trim),
                tr.attributes_i18n,
            )
            .execute(&mut **tx)
            .await
            .map_err(|err| map_slug_conflict(err, slug))?;

            if new_visibility != "not_visible" {
                // Automatic 301 redirect in `route_aliases` (`is_system_managed = TRUE`) when slug changes.
                let _ = sync_canonical_route_alias_tx(tx, tr.store_id, "product", product_id, slug)
                    .await?;
            }
        }
    }

    if new_visibility == "not_visible" {
        delete_canonical_200_routes_tx(tx, "product", product_id).await?;
    } else if existing.visibility == "not_visible" {
        let existing_tr = sqlx::query!(
            "SELECT store_id, slug FROM product_translations WHERE product_id = $1",
            product_id,
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(db_err)?;
        for tr in existing_tr {
            let _ = sync_canonical_route_alias_tx(tx, tr.store_id, "product", product_id, &tr.slug)
                .await?;
        }
    }

    if let Some(ref category_ids) = input.category_ids {
        replace_product_categories_tx(tx, product_id, category_ids).await?;
    }

    if let Some(ref inv) = input.inventory {
        // Lock `inventory_items` row deterministically before updating stock.
        let existing_inv = sqlx::query!(
            r#"
            SELECT id, reserved_qty
            FROM inventory_items
            WHERE product_id = $1 AND source_code = 'default'
            FOR UPDATE
            "#,
            product_id,
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?;

        let reserved_qty = existing_inv
            .as_ref()
            .map_or(Decimal::ZERO, |r| r.reserved_qty);
        let mut inv_fields = BTreeMap::new();
        validate_inventory_input(inv, reserved_qty, &mut inv_fields);
        if !inv_fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid inventory update".to_owned(),
                fields: inv_fields,
            });
        }

        if existing_inv.is_some() {
            sqlx::query!(
                r#"
                UPDATE inventory_items
                SET quantity = $2,
                    manage_stock = $3,
                    allow_backorder = $4,
                    low_stock_threshold = $5,
                    updated_at = now()
                WHERE product_id = $1 AND source_code = 'default'
                "#,
                product_id,
                inv.quantity,
                inv.manage_stock,
                inv.allow_backorder,
                inv.low_stock_threshold,
            )
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
        } else {
            sqlx::query!(
                r#"
                INSERT INTO inventory_items (
                    product_id, source_code, quantity, reserved_qty,
                    manage_stock, allow_backorder, low_stock_threshold
                )
                VALUES ($1, 'default', $2, 0, $3, $4, $5)
                "#,
                product_id,
                inv.quantity,
                inv.manage_stock,
                inv.allow_backorder,
                inv.low_stock_threshold,
            )
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
        }
    }

    // Any transition into `active` (first activation or reactivation after archival) snapshots
    // the effective prices, so changes made while unpublished are not missing from the audit trail.
    if existing.status != "active" && new_status == "active" {
        snapshot_active_prices_to_history_tx(tx, product_id).await?;
    }

    if new_status == "active" && matches!(new_visibility.as_str(), "catalog_search" | "search") {
        enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    } else if existing.status == "active" || new_status == "archived" {
        enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_DELETE_PRODUCT, product_id).await?;
    }
    // A variant that goes on sale, leaves it or changes option also changes the price, stock and
    // swatches of its parent, and the photo its listed siblings show, even when it is not listed.
    if existing.parent_id.is_some()
        && (existing.status != new_status || existing.attributes != new_attributes)
    {
        enqueue_photo_search_jobs_tx(tx, product_id).await?;
    }

    if enforce_required
        && (existing.status != "active"
            || input.channels.is_some()
            || input.translations.is_some()
            || input.attribute_set_id.is_some()
            || input.attributes.is_some())
    {
        ensure_admin_product_required_attributes(tx, product_id).await?;
    }
    Ok(())
}

/// Soft-archive a product (`status = 'archived'`), preserving accounting/price history and
/// removing it from Meilisearch via `async_jobs`.
pub async fn archive_admin_product(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<AdminProductDetail, GelyanError> {
    update_admin_product(
        pool,
        product_id,
        &UpdateAdminProductInput {
            status: Some("archived".to_owned()),
            ..UpdateAdminProductInput::default()
        },
    )
    .await
}

/// Physically delete a never-activated `draft` product (freeing its SKU).
///
/// Strictly rejected with `409 urn:gelyan:error:product_not_deletable` if the product is
/// `active`, `archived`, or has any `price_history`, `order_items`, or `inventory_reservations`.
///
/// Media blobs referenced by the cascaded `product_media` rows are removed from `storage`
/// after commit (best effort, like [`crate::delete_product_media`]).
pub async fn delete_draft_product(
    pool: &PgPool,
    storage: Option<&dyn MediaStorage>,
    product_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;

    let row = sqlx::query!(
        r#"
        SELECT
            status,
            product_type,
            parent_id,
            EXISTS(SELECT 1 FROM price_history WHERE product_id = $1) AS "has_price_history!",
            EXISTS(SELECT 1 FROM order_items WHERE product_id = $1) AS "has_orders!",
            EXISTS(SELECT 1 FROM inventory_reservations WHERE product_id = $1) AS "has_reservations!",
            EXISTS(SELECT 1 FROM products ch WHERE ch.parent_id = $1) AS "has_children!"
        FROM products
        WHERE id = $1
        FOR UPDATE
        "#,
        product_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {product_id}"),
    })?;

    if row.product_type == "configurable" && row.has_children {
        return Err(GelyanError::Conflict {
            code: "configurable_has_variants".to_owned(),
            message: "cannot delete a configurable product while variants are still attached; dissociate or delete variants first".to_owned(),
        });
    }

    if row.status != "draft" || row.has_price_history || row.has_orders || row.has_reservations {
        return Err(GelyanError::Conflict {
            code: "product_not_deletable".to_owned(),
            message: "only never-activated draft products without orders or price history can be deleted; archive this product instead".to_owned(),
        });
    }

    if let Some(parent_id) = row.parent_id {
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, parent_id).await?;
    }

    // Clean up ON DELETE RESTRICT child rows allowed for a never-activated draft.
    sqlx::query!("DELETE FROM cart_items WHERE product_id = $1", product_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    sqlx::query!(
        "DELETE FROM product_promotions WHERE product_id = $1",
        product_id
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    sqlx::query!(
        "DELETE FROM product_prices WHERE product_id = $1",
        product_id
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    sqlx::query!(
        "DELETE FROM inventory_items WHERE product_id = $1",
        product_id
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    delete_entity_routes_tx(&mut tx, "product", product_id).await?;

    // Primary blobs and every responsive variant (`m21`), removed once the rows are gone.
    let media_keys: Vec<String> = sqlx::query!(
        "SELECT storage_key, variants FROM product_media WHERE product_id = $1",
        product_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?
    .into_iter()
    .flat_map(|r| crate::media::media_storage_keys(&r.storage_key, &r.variants))
    .collect();

    sqlx::query!("DELETE FROM products WHERE id = $1", product_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_DELETE_PRODUCT, product_id).await?;
    tx.commit().await.map_err(db_err)?;

    // Remove binaries outside the SQL transaction (rows are already gone).
    if let Some(storage) = storage {
        for key in media_keys {
            if let Err(err) = storage.delete(&key).await {
                tracing::warn!(storage_key = %key, error = %err, "failed to delete media blob from storage");
            }
        }
    } else if !media_keys.is_empty() {
        tracing::warn!(
            product_id = %product_id,
            orphaned_blobs = media_keys.len(),
            "no MediaStorage configured; draft product media blobs left in storage"
        );
    }
    Ok(())
}

async fn replace_product_categories_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    category_ids: &[Uuid],
) -> Result<(), GelyanError> {
    sqlx::query!(
        "DELETE FROM product_categories WHERE product_id = $1",
        product_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut seen = BTreeSet::new();
    for (idx, &cat_id) in category_ids.iter().enumerate() {
        if !seen.insert(cat_id) {
            continue;
        }
        let res = sqlx::query!(
            r#"
            INSERT INTO product_categories (product_id, category_id, position)
            VALUES ($1, $2, $3)
            "#,
            product_id,
            cat_id,
            idx as i32,
        )
        .execute(&mut **tx)
        .await;

        if let Err(err) = res {
            if let sqlx::Error::Database(ref db_info) = err
                && db_info.code().as_deref() == Some("23503")
            {
                let mut fields = BTreeMap::new();
                fields.insert(
                    "category_ids".to_owned(),
                    vec![format!("unknown category_id {cat_id}")],
                );
                return Err(GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: "product references unknown category".to_owned(),
                    fields,
                });
            }
            return Err(db_err(err));
        }
    }
    Ok(())
}

pub(crate) async fn ensure_admin_product_required_attributes(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
) -> Result<(), GelyanError> {
    let missing: bool = sqlx::query_scalar(
        "SELECT missing_required_attribute FROM admin_product_health WHERE id = $1",
    )
    .bind(product_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if missing {
        return Err(GelyanError::Validation {
            code: "invalid_product_attributes".to_owned(),
            message: "required product attributes must be present in every active store of enabled channels".to_owned(),
            fields: BTreeMap::from([("attributes".to_owned(), vec!["a required attribute is missing".to_owned()])]),
        });
    }
    Ok(())
}

pub(crate) fn validate_sku(sku: &str, fields: &mut BTreeMap<String, Vec<String>>) {
    if sku.is_empty()
        || sku.len() > 64
        || !sku
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        fields.insert(
            "sku".to_owned(),
            vec!["must be 1..=64 ASCII characters in [A-Za-z0-9._-]".to_owned()],
        );
    }
}

/// `product_type` of every product created through the Admin API in P0 (physical goods).
const CREATED_PRODUCT_TYPE: &str = "simple";

/// `m17`: an `active` physical product must carry a strictly positive `weight_grams`, otherwise it
/// would weigh 0 g and silently fall into the cheapest weight-based shipping band. `draft` and
/// `archived` products, and `virtual` / `downloadable` ones, may omit the weight.
fn validate_active_physical_weight(
    status: &str,
    product_type: &str,
    weight_grams: Option<i32>,
    fields: &mut BTreeMap<String, Vec<String>>,
) {
    if status == "active"
        && product_type != "configurable"
        && crate::cart::product_requires_shipping(product_type)
        && weight_grams.is_none_or(|w| w <= 0)
    {
        fields
            .entry("weight_grams".to_owned())
            .or_default()
            .push("required and must be > 0 for an active physical product".to_owned());
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_product_metadata(
    weight_grams: Option<i32>,
    unit_measure: Option<&str>,
    unit_quantity: Option<Decimal>,
    is_withdrawal_excluded: bool,
    withdrawal_exclusion_reason: Option<&str>,
    gpsr_manufacturer: Option<&serde_json::Value>,
    gpsr_eu_responsible: Option<&serde_json::Value>,
    gpsr_safety_warnings_i18n: Option<&serde_json::Value>,
    fields: &mut BTreeMap<String, Vec<String>>,
) {
    if let Some(w) = weight_grams
        && w < 0
    {
        fields.insert("weight_grams".to_owned(), vec!["must be >= 0".to_owned()]);
    }

    let trimmed_measure = unit_measure.map(str::trim).filter(|s| !s.is_empty());
    match (trimmed_measure, unit_quantity) {
        (None, None) => {}
        (Some(m), Some(q)) => {
            if !ALLOWED_UNIT_MEASURES.contains(&m) {
                fields.insert(
                    "unit_measure".to_owned(),
                    vec![format!(
                        "must be one of: {}",
                        ALLOWED_UNIT_MEASURES.join(", ")
                    )],
                );
            }
            if q <= Decimal::ZERO {
                fields.insert("unit_quantity".to_owned(), vec!["must be > 0".to_owned()]);
            }
        }
        _ => {
            fields.insert(
                "unit_measure".to_owned(),
                vec![
                    "unit_measure and unit_quantity must either both be set or both be null"
                        .to_owned(),
                ],
            );
        }
    }

    if is_withdrawal_excluded
        && withdrawal_exclusion_reason
            .map(str::trim)
            .is_none_or(str::is_empty)
    {
        fields.insert(
            "withdrawal_exclusion_reason".to_owned(),
            vec!["required when is_withdrawal_excluded is true (Art. L221-28)".to_owned()],
        );
    }

    if let Some(v) = gpsr_manufacturer {
        validate_gpsr_party(v, "gpsr_manufacturer", fields);
    }
    if let Some(v) = gpsr_eu_responsible {
        validate_gpsr_party(v, "gpsr_eu_responsible", fields);
    }
    if let Some(v) = gpsr_safety_warnings_i18n
        && !v.is_object()
    {
        fields.insert(
            "gpsr_safety_warnings_i18n".to_owned(),
            vec!["must be a JSON object mapping locale codes to safety warning texts".to_owned()],
        );
    }
}

fn validate_gpsr_party(
    value: &serde_json::Value,
    field_name: &str,
    fields: &mut BTreeMap<String, Vec<String>>,
) {
    let Some(obj) = value.as_object() else {
        fields.insert(
            field_name.to_owned(),
            vec!["must be a JSON object with { name, address, email?, url? }".to_owned()],
        );
        return;
    };
    let name_ok = obj
        .get("name")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    let addr_ok = obj
        .get("address")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    if !name_ok {
        fields
            .entry(field_name.to_owned())
            .or_default()
            .push("GPSR party requires a non-empty 'name'".to_owned());
    }
    if !addr_ok {
        fields
            .entry(field_name.to_owned())
            .or_default()
            .push("GPSR party requires a non-empty 'address'".to_owned());
    }
    // Regulation (EU) 2023/988 Art. 19(a)/(b): online offers must show a postal AND an
    // electronic address for the manufacturer and the EU responsible person.
    let non_empty = |key: &str| {
        obj.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let email = non_empty("email");
    let url = non_empty("url");
    if email.is_none() && url.is_none() {
        fields
            .entry(field_name.to_owned())
            .or_default()
            .push(
                "GPSR party requires an electronic address: a non-empty 'email' or 'url' (Reg. (EU) 2023/988 Art. 19)"
                    .to_owned(),
            );
    }
    if let Some(e) = email
        && (!e.contains('@') || e.starts_with('@') || e.ends_with('@') || e.contains(' '))
    {
        fields
            .entry(field_name.to_owned())
            .or_default()
            .push("GPSR 'email' must be a valid e-mail address".to_owned());
    }
    if let Some(u) = url
        && !(u.starts_with("https://") || u.starts_with("http://"))
    {
        fields
            .entry(field_name.to_owned())
            .or_default()
            .push("GPSR 'url' must start with http:// or https://".to_owned());
    }
}

fn validate_translations_shape(
    translations: &[ProductTranslationInput],
    fields: &mut BTreeMap<String, Vec<String>>,
) {
    let mut seen_stores = BTreeSet::new();
    for tr in translations {
        if !seen_stores.insert(tr.store_id) {
            fields
                .entry("translations".to_owned())
                .or_default()
                .push(format!("duplicate translation for store {}", tr.store_id));
        }
        if tr.name.trim().is_empty() {
            fields
                .entry(format!("translations.{}.name", tr.store_id))
                .or_default()
                .push("must not be empty".to_owned());
        }
        let slug = tr.slug.trim();
        if !is_valid_slug(slug) {
            fields
                .entry(format!("translations.{}.slug", tr.store_id))
                .or_default()
                .push("must be lowercase kebab-case [a-z0-9-]".to_owned());
        }
    }
}

pub(crate) fn validate_inventory_input(
    inv: &ProductInventoryInput,
    current_reserved: Decimal,
    fields: &mut BTreeMap<String, Vec<String>>,
) {
    if inv.manage_stock && !inv.allow_backorder && inv.quantity < current_reserved {
        fields.insert(
            "inventory.quantity".to_owned(),
            vec![format!(
                "quantity cannot be lower than currently reserved stock ({})",
                current_reserved.normalize()
            )],
        );
    }
    if let Some(threshold) = inv.low_stock_threshold
        && threshold < Decimal::ZERO
    {
        fields.insert(
            "inventory.low_stock_threshold".to_owned(),
            vec!["must be >= 0".to_owned()],
        );
    }
}

fn map_product_conflict(err: sqlx::Error, sku: &str) -> GelyanError {
    if let sqlx::Error::Database(ref db_info) = err
        && db_info.code().as_deref() == Some("23505")
    {
        return GelyanError::Conflict {
            code: "product_sku_already_exists".to_owned(),
            message: format!("a product with SKU '{sku}' already exists"),
        };
    }
    db_err(err)
}

/// Product descriptions are stored as sanitized HTML (P1.4d): the same allow-list for the
/// Admin editor, the CSV import and the storefront rendering (`rich_text`).
fn sanitized_description(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| crate::rich_text::sanitize_rich_text(d).html)
        .filter(|d| !d.trim().is_empty())
}

pub(crate) fn map_slug_conflict(err: sqlx::Error, slug: &str) -> GelyanError {
    if let sqlx::Error::Database(ref db_info) = err
        && db_info.code().as_deref() == Some("23505")
    {
        return GelyanError::Conflict {
            code: "product_slug_already_exists".to_owned(),
            message: format!("product slug '{slug}' is already in use for this store"),
        };
    }
    db_err(err)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "products database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}
