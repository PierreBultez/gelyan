//! Admin Simple Product CRUD (`products`, `product_channels`, `product_translations`,
//! `product_categories`, `inventory_items`), strict attribute validation, draft deletion
//! freeing SKU vs soft archival protecting sold/active products, GPSR, unit pricing,
//! Art. L221-28 withdrawal exclusion, and transactional `async_jobs` search sync.

use std::collections::{BTreeMap, BTreeSet};

use gelyan_ext::MediaStorage;
use gelyan_types::{DEFAULT_DISPLAY_LOCALE, GelyanError, Money, round_currency};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::attributes::{load_attribute_definitions_for_set_tx, validate_product_attributes};
use crate::catalog::parse_currency;
use crate::pricing::{
    ALLOWED_UNIT_MEASURES, CreateProductPriceInput, JOB_TYPE_SEARCH_DELETE_PRODUCT,
    JOB_TYPE_SEARCH_UPSERT_PRODUCT, OmnibusReferenceView, PriceHistoryView, ProductPriceView,
    ProductPromotionView, UnitPriceDisplay, compute_omnibus_reference, compute_unit_price,
    enqueue_search_product_job_tx, guard_new_period_start, list_product_price_history,
    list_product_prices, list_product_promotions, map_price_range_err,
    snapshot_active_prices_to_history_tx, transaction_now_tx,
};
use crate::routing::{delete_entity_routes_tx, is_valid_slug, sync_canonical_route_alias_tx};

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
}

/// Category assignment on a product (`product_categories`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductCategoryLinkView {
    pub category_id: Uuid,
    pub position: i32,
}

/// Compact row for Admin product list pagination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminProductSummary {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub status: String,
    pub visibility: String,
    pub name: String,
    pub slug: Option<String>,
    pub price_display: Option<String>,
    pub currency_code: Option<String>,
    pub is_on_sale: bool,
    pub available_qty: Option<String>,
    pub manage_stock: bool,
    pub can_delete: bool,
    pub updated_at: OffsetDateTime,
}

/// Full Admin product detail returned by `GET /api/admin/v1/products/{id}` and mutations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminProductDetail {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub attribute_set_id: Uuid,
    pub tax_class_id: Uuid,
    pub status: String,
    pub visibility: String,
    pub weight_grams: Option<i32>,
    pub unit_measure: Option<String>,
    pub unit_quantity: Option<String>,
    pub unit_price: Option<UnitPriceDisplay>,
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
    pub category_id: Option<Uuid>,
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

/// Input for creating a new simple product.
#[derive(Debug, Clone)]
pub struct CreateAdminProductInput {
    pub sku: String,
    pub attribute_set_id: Uuid,
    pub tax_class_id: Uuid,
    pub status: String,
    pub visibility: String,
    pub weight_grams: Option<i32>,
    pub unit_measure: Option<String>,
    pub unit_quantity: Option<Decimal>,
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
    pub attribute_set_id: Option<Uuid>,
    pub tax_class_id: Option<Uuid>,
    pub status: Option<String>,
    pub visibility: Option<String>,
    pub weight_grams: Option<Option<i32>>,
    pub unit_measure: Option<Option<String>>,
    pub unit_quantity: Option<Option<Decimal>>,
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

/// List tax classes (optionally filtered by `class_type`, e.g. `"product"`).
pub async fn list_tax_classes(
    pool: &PgPool,
    class_type: Option<&str>,
) -> Result<Vec<TaxClassView>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT id, code, name, class_type, vat_category_code, exemption_mention, exemption_reason_code
        FROM tax_classes
        WHERE ($1::text IS NULL OR class_type = $1)
        ORDER BY class_type ASC, code ASC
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
        })
        .collect())
}

/// Paginated Admin product list with optional search (`q` on SKU / name), `status`, and `category_id`.
pub async fn list_admin_products(
    pool: &PgPool,
    filter: &AdminProductListFilter,
) -> Result<(Vec<AdminProductSummary>, i64), GelyanError> {
    let limit = filter.limit.clamp(1, 100);
    let offset = filter.offset.max(0);
    let q_pattern = filter
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));
    let status = filter
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let total: i64 = sqlx::query_scalar!(
        r#"
        SELECT COUNT(DISTINCT p.id) AS "count!"
        FROM products p
        LEFT JOIN product_translations pt ON pt.product_id = p.id
        LEFT JOIN product_categories pc ON pc.product_id = p.id
        WHERE ($1::text IS NULL OR p.status = $1)
          AND ($2::uuid IS NULL OR pc.category_id = $2)
          AND ($3::text IS NULL OR p.sku ILIKE $3 OR pt.name ILIKE $3)
        "#,
        status,
        filter.category_id,
        q_pattern.as_deref(),
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    let rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            p.product_type,
            p.status,
            p.visibility,
            p.updated_at,
            pt.name AS "name?",
            pt.slug AS "slug?",
            pp.price AS "base_price?",
            pp.currency_code AS "currency_code?",
            pp.minor_units AS "minor_units?",
            promo.promotional_price AS "promo_price?",
            inv.quantity AS "quantity?",
            inv.reserved_qty AS "reserved_qty?",
            inv.manage_stock AS "manage_stock?",
            (
                p.status = 'draft'
                AND NOT EXISTS(SELECT 1 FROM price_history ph WHERE ph.product_id = p.id)
                AND NOT EXISTS(SELECT 1 FROM order_items oi WHERE oi.product_id = p.id)
                AND NOT EXISTS(SELECT 1 FROM inventory_reservations ir WHERE ir.product_id = p.id)
            ) AS "can_delete!"
        FROM products p
        LEFT JOIN LATERAL (
            SELECT t.name, t.slug
            FROM product_translations t
            JOIN stores s ON s.id = t.store_id
            WHERE t.product_id = p.id
            ORDER BY s.is_default DESC, s.created_at ASC
            LIMIT 1
        ) pt ON TRUE
        LEFT JOIN LATERAL (
            SELECT pr.price, pr.currency_code, cur.minor_units
            FROM product_prices pr
            JOIN currencies cur ON cur.code = pr.currency_code
            WHERE pr.product_id = p.id
              AND pr.customer_group_id IS NULL
              AND pr.min_qty = 1
              AND pr.valid_period @> now()
            ORDER BY pr.updated_at DESC
            LIMIT 1
        ) pp ON TRUE
        LEFT JOIN LATERAL (
            SELECT pm.promotional_price
            FROM product_promotions pm
            WHERE pm.product_id = p.id
              AND pm.customer_group_id IS NULL
              AND pm.valid_period @> now()
            ORDER BY pm.promotional_price ASC
            LIMIT 1
        ) promo ON TRUE
        LEFT JOIN inventory_items inv
          ON inv.product_id = p.id
         AND inv.source_code = 'default'
        WHERE ($1::text IS NULL OR p.status = $1)
          AND (
              $2::uuid IS NULL
              OR EXISTS(
                  SELECT 1 FROM product_categories pc
                  WHERE pc.product_id = p.id AND pc.category_id = $2
              )
          )
          AND (
              $3::text IS NULL
              OR p.sku ILIKE $3
              OR EXISTS(
                  SELECT 1 FROM product_translations t2
                  WHERE t2.product_id = p.id AND t2.name ILIKE $3
              )
          )
        ORDER BY p.created_at DESC, p.id DESC
        LIMIT $4 OFFSET $5
        "#,
        status,
        filter.category_id,
        q_pattern.as_deref(),
        limit,
        offset,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut items = Vec::with_capacity(rows.len());
    for r in rows {
        let is_on_sale = match (r.base_price, r.promo_price) {
            (Some(b), Some(p)) => p < b,
            _ => false,
        };
        let effective_price = match (r.base_price, r.promo_price) {
            (Some(b), Some(p)) if p < b => Some(p),
            (Some(b), _) => Some(b),
            _ => None,
        };
        let (price_display, currency_code) =
            match (effective_price, r.currency_code.as_deref(), r.minor_units) {
                (Some(amt), Some(cur_str), Some(minor)) => {
                    let cur = parse_currency(cur_str)?;
                    let money = Money::rounded(amt, cur, minor as u32);
                    (
                        Some(money.display_for_locale_with_minor_units(
                            DEFAULT_DISPLAY_LOCALE,
                            minor as u32,
                        )),
                        Some(cur.as_str().to_owned()),
                    )
                }
                _ => (None, None),
            };
        let available_qty = match (r.quantity, r.reserved_qty) {
            (Some(q), Some(res)) => Some((q - res).normalize().to_string()),
            _ => None,
        };
        items.push(AdminProductSummary {
            id: r.id,
            sku: r.sku.clone(),
            product_type: r.product_type,
            status: r.status,
            visibility: r.visibility,
            name: r.name.unwrap_or(r.sku),
            slug: r.slug,
            price_display,
            currency_code,
            is_on_sale,
            available_qty,
            manage_stock: r.manage_stock.unwrap_or(true),
            can_delete: r.can_delete,
            updated_at: r.updated_at,
        });
    }

    Ok((items, total))
}

/// Fetch complete Admin product detail including translations, channels, categories, stock,
/// prices, promotions, `price_history`, live Omnibus 30-day status, and media.
pub async fn get_admin_product(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<AdminProductDetail, GelyanError> {
    let p = sqlx::query!(
        r#"
        SELECT
            id, sku, product_type, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            is_withdrawal_excluded, withdrawal_exclusion_reason,
            gpsr_manufacturer, gpsr_eu_responsible, gpsr_safety_warnings_i18n,
            attributes, created_at, updated_at,
            (
                status = 'draft'
                AND NOT EXISTS(SELECT 1 FROM price_history ph WHERE ph.product_id = products.id)
                AND NOT EXISTS(SELECT 1 FROM order_items oi WHERE oi.product_id = products.id)
                AND NOT EXISTS(SELECT 1 FROM inventory_reservations ir WHERE ir.product_id = products.id)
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
        ORDER BY s.is_default DESC, s.created_at ASC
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

    let categories = sqlx::query!(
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
            manage_stock: true,
            allow_backorder: false,
            low_stock_threshold: None,
        },
    };

    let prices = list_product_prices(pool, product_id).await?;
    let promotions = list_product_promotions(pool, product_id).await?;
    let price_history = list_product_price_history(pool, product_id).await?;

    // Evaluate Omnibus on the default channel/currency if a base price exists.
    let default_ch = sqlx::query!(
        r#"
        SELECT c.id, c.base_currency, cur.minor_units
        FROM channels c
        JOIN currencies cur ON cur.code = c.base_currency
        WHERE c.is_active = TRUE
        ORDER BY c.created_at ASC
        LIMIT 1
        "#
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let (omnibus, unit_price) = if let Some(ch) = default_ch {
        let cur = parse_currency(&ch.base_currency)?;
        let minor = ch.minor_units as u32;
        let omni =
            compute_omnibus_reference(pool, product_id, ch.id, cur, OffsetDateTime::now_utc())
                .await?;
        let up = omni.as_ref().and_then(|o| {
            compute_unit_price(
                o.current_price,
                minor,
                p.unit_measure.as_deref(),
                p.unit_quantity,
            )
        });
        (omni, up)
    } else {
        (None, None)
    };

    let media = list_product_media_rows(pool, product_id).await?;

    Ok(AdminProductDetail {
        id: p.id,
        sku: p.sku,
        product_type: p.product_type,
        attribute_set_id: p.attribute_set_id,
        tax_class_id: p.tax_class_id,
        status: p.status,
        visibility: p.visibility,
        weight_grams: p.weight_grams,
        unit_measure: p.unit_measure,
        unit_quantity: p.unit_quantity.map(|v| v.normalize().to_string()),
        unit_price,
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
    let rows = sqlx::query!(
        r#"
        SELECT id, product_id, storage_key, mime_type, alt_i18n, role, position, created_at
        FROM product_media
        WHERE product_id = $1
        ORDER BY position ASC, created_at ASC
        "#,
        product_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|r| ProductMediaView {
            url: format!("/media/{}", r.storage_key),
            id: r.id,
            product_id: r.product_id,
            storage_key: r.storage_key,
            mime_type: r.mime_type,
            alt_i18n: r.alt_i18n,
            role: r.role,
            position: r.position,
            created_at: r.created_at,
        })
        .collect())
}

/// Create a new simple product with strict hybrid attribute, GPSR, unit-pricing, and Art. L221-28 validation.
pub async fn create_admin_product(
    pool: &PgPool,
    input: &CreateAdminProductInput,
) -> Result<AdminProductDetail, GelyanError> {
    let sku = input.sku.trim();
    let status = input.status.trim();
    let visibility = input.visibility.trim();

    let mut fields = BTreeMap::new();
    validate_sku(sku, &mut fields);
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

    let mut tx = pool.begin().await.map_err(db_err)?;

    // Verify tax class exists and is a product tax class.
    let tax_class_type: Option<String> = sqlx::query_scalar!(
        "SELECT class_type FROM tax_classes WHERE id = $1",
        input.tax_class_id
    )
    .fetch_optional(&mut *tx)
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
    .fetch_one(&mut *tx)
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

    let set_items = load_attribute_definitions_for_set_tx(&mut tx, input.attribute_set_id).await?;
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
            enforce_required,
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
            sku, product_type, attribute_set_id, tax_class_id,
            status, visibility, weight_grams,
            unit_measure, unit_quantity,
            is_withdrawal_excluded, withdrawal_exclusion_reason,
            gpsr_manufacturer, gpsr_eu_responsible, gpsr_safety_warnings_i18n,
            attributes
        )
        VALUES (
            $1, 'simple', $2, $3,
            $4, $5, $6,
            $7, $8,
            $9, $10,
            $11, $12, $13,
            $14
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
    )
    .fetch_one(&mut *tx)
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
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // Translations & canonical route_aliases
    for tr in &input.translations {
        let slug = tr.slug.trim();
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
            tr.description.as_deref().map(str::trim),
            tr.meta_title.as_deref().map(str::trim),
            tr.meta_description.as_deref().map(str::trim),
            tr.attributes_i18n,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| map_slug_conflict(err, slug))?;

        let _ = sync_canonical_route_alias_tx(&mut tx, tr.store_id, "product", product_id, slug)
            .await?;
    }

    // Categories
    replace_product_categories_tx(&mut tx, product_id, &input.category_ids).await?;

    // Default warehouse inventory row
    let inv = input.inventory.clone().unwrap_or(ProductInventoryInput {
        quantity: Decimal::ZERO,
        manage_stock: true,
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
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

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
        let tx_now = transaction_now_tx(&mut tx).await?;
        let valid_from =
            guard_new_period_start(status, price_in.valid_from, price_in.valid_to, tx_now)?;
        let minor_units: i16 = sqlx::query_scalar!(
            "SELECT minor_units FROM currencies WHERE code = $1",
            price_in.currency_code.as_str(),
        )
        .fetch_optional(&mut *tx)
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
        .execute(&mut *tx)
        .await
        .map_err(map_price_range_err)?;
    }

    // `price_history` is ONLY populated once `status == 'active'`.
    if status == "active" {
        snapshot_active_prices_to_history_tx(&mut tx, product_id).await?;
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    tx.commit().await.map_err(db_err)?;
    get_admin_product(pool, product_id).await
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

    let existing = sqlx::query!(
        r#"
        SELECT
            id, sku, attribute_set_id, tax_class_id, status, visibility,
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
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {product_id}"),
    })?;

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
        .fetch_optional(&mut *tx)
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

    // Validate attributes & attributes_i18n against the target attribute set.
    let set_items = load_attribute_definitions_for_set_tx(&mut tx, new_attribute_set_id).await?;
    let enforce_required = new_status == "active";
    if input.attributes.is_some()
        || input.attribute_set_id.is_some()
        || (existing.status != "active" && new_status == "active")
    {
        validate_product_attributes(
            &set_items,
            &new_attributes,
            false,
            enforce_required,
            "attributes",
        )?;
    }

    if let Some(ref translations) = input.translations {
        for tr in translations {
            validate_product_attributes(
                &set_items,
                &tr.attributes_i18n,
                true,
                enforce_required,
                &format!("translations.{}.attributes_i18n", tr.store_id),
            )?;
        }
    } else if existing.status != "active" && new_status == "active" {
        let existing_trs = sqlx::query!(
            "SELECT store_id, attributes_i18n FROM product_translations WHERE product_id = $1",
            product_id,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
        for tr in existing_trs {
            validate_product_attributes(
                &set_items,
                &tr.attributes_i18n,
                true,
                true,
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
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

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
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
    }

    if let Some(ref translations) = input.translations {
        for tr in translations {
            let slug = tr.slug.trim();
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
                tr.description.as_deref().map(str::trim),
                tr.meta_title.as_deref().map(str::trim),
                tr.meta_description.as_deref().map(str::trim),
                tr.attributes_i18n,
            )
            .execute(&mut *tx)
            .await
            .map_err(|err| map_slug_conflict(err, slug))?;

            // Automatic 301 redirect in `route_aliases` (`is_system_managed = TRUE`) when slug changes.
            let _ =
                sync_canonical_route_alias_tx(&mut tx, tr.store_id, "product", product_id, slug)
                    .await?;
        }
    }

    if let Some(ref category_ids) = input.category_ids {
        replace_product_categories_tx(&mut tx, product_id, category_ids).await?;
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
        .fetch_optional(&mut *tx)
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
            .execute(&mut *tx)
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
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
    }

    // Any transition into `active` (first activation or reactivation after archival) snapshots
    // the effective prices, so changes made while unpublished are not missing from the audit trail.
    if existing.status != "active" && new_status == "active" {
        snapshot_active_prices_to_history_tx(&mut tx, product_id).await?;
    }

    if new_status == "active" && matches!(new_visibility.as_str(), "catalog_search" | "search") {
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    } else if existing.status == "active" || new_status == "archived" {
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_DELETE_PRODUCT, product_id).await?;
    }

    tx.commit().await.map_err(db_err)?;
    get_admin_product(pool, product_id).await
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

    let row = sqlx::query!(
        r#"
        SELECT
            status,
            EXISTS(SELECT 1 FROM price_history WHERE product_id = $1) AS "has_price_history!",
            EXISTS(SELECT 1 FROM order_items WHERE product_id = $1) AS "has_orders!",
            EXISTS(SELECT 1 FROM inventory_reservations WHERE product_id = $1) AS "has_reservations!"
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

    if row.status != "draft" || row.has_price_history || row.has_orders || row.has_reservations {
        return Err(GelyanError::Conflict {
            code: "product_not_deletable".to_owned(),
            message: "only never-activated draft products without orders or price history can be deleted; archive this product instead".to_owned(),
        });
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

    let media_keys: Vec<String> = sqlx::query_scalar!(
        "SELECT storage_key FROM product_media WHERE product_id = $1",
        product_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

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

fn validate_sku(sku: &str, fields: &mut BTreeMap<String, Vec<String>>) {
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

fn validate_inventory_input(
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

fn map_slug_conflict(err: sqlx::Error, slug: &str) -> GelyanError {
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
