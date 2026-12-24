//! Configurable product variant axes, canonical `variant_combination_key` computation,
//! bulk variant generation, manual attach/detach, and parent price aggregation
//! (`docs/specs/configurable-products-and-swatches.md` §§1, 2.3, 4.1, 5.3).

use std::collections::{BTreeMap, BTreeSet};

use gelyan_ext::MediaStorage;
use gelyan_types::{CurrencyCode, DEFAULT_DISPLAY_LOCALE, GelyanError, Money, round_currency};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::media::clone_product_media_blobs;
use crate::photos::enqueue_photo_search_jobs_tx;
use crate::pricing::{
    JOB_TYPE_SEARCH_UPSERT_PRODUCT, enqueue_search_product_job_tx,
    snapshot_active_prices_to_history_tx,
};
use crate::products::{
    ALLOWED_PRODUCT_VISIBILITIES, ProductInventoryInput, ensure_admin_product_required_attributes,
    map_slug_conflict, validate_inventory_input, validate_sku,
};
use crate::routing::sync_canonical_route_alias_tx;

/// Supported P1.1 `products.product_type` values.
pub const ALLOWED_PRODUCT_TYPES: &[&str] = &["simple", "virtual", "configurable"];

/// Maximum number of variant axes allowed on a configurable product (Spec §5.3.1).
pub const MAX_VARIANT_AXES: usize = 4;

/// Maximum number of generated combinations allowed per atomic generation request (Spec §5.3.2).
pub const MAX_GENERATED_VARIANTS_PER_REQUEST: usize = 200;

/// Compute the deterministic, collision-free `variant_combination_key` for a variant.
///
/// Always sorted by `attribute_id ASC` (independent of UI display `position`) so reordering axes
/// never changes keys (`<attribute_id_1>=<option_code_1>|<attribute_id_2>=<option_code_2>`).
#[must_use]
pub fn compute_variant_combination_key(pairs: &[(Uuid, &str)]) -> String {
    let mut sorted: Vec<(Uuid, &str)> = pairs.to_vec();
    sorted.sort_by_key(|(attr_id, _)| *attr_id);
    sorted
        .into_iter()
        .map(|(attr_id, code)| format!("{attr_id}={code}"))
        .collect::<Vec<_>>()
        .join("|")
}

/// Candidate priced variant used for pure parent summary price aggregation (`Spec §4.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PricedVariantCandidate {
    pub id: Uuid,
    pub effective_price: Decimal,
    pub in_stock: bool,
}

/// Aggregated parent price summary computed from a configurable product's active priced variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AggregatedParentPrice {
    pub min_variant_id: Uuid,
    pub min_effective_price: Decimal,
    pub max_effective_price: Decimal,
    pub has_price_range: bool,
    pub in_stock: bool,
}

/// Pure parent price & range aggregation (`Spec §4.1`):
/// - Prefers in-stock variants when at least one active priced variant is in stock.
/// - Otherwise evaluates all active priced variants with `in_stock = false`.
/// - Returns `None` when no active priced variants exist.
#[must_use]
pub fn aggregate_configurable_price_pool(
    candidates: &[PricedVariantCandidate],
) -> Option<AggregatedParentPrice> {
    if candidates.is_empty() {
        return None;
    }
    let any_in_stock = candidates.iter().any(|c| c.in_stock);
    let pool: Vec<&PricedVariantCandidate> = if any_in_stock {
        candidates.iter().filter(|c| c.in_stock).collect()
    } else {
        candidates.iter().collect()
    };

    let mut min_entry = pool[0];
    let mut max_price = pool[0].effective_price;
    for &entry in &pool[1..] {
        if entry.effective_price < min_entry.effective_price
            || (entry.effective_price == min_entry.effective_price && entry.id < min_entry.id)
        {
            min_entry = entry;
        }
        if entry.effective_price > max_price {
            max_price = entry.effective_price;
        }
    }

    Some(AggregatedParentPrice {
        min_variant_id: min_entry.id,
        min_effective_price: min_entry.effective_price,
        max_effective_price: max_price,
        has_price_range: min_entry.effective_price < max_price,
        in_stock: any_in_stock,
    })
}

// ============================================================================
// Admin DTOs / Views for Configurable Products & Variants
// ============================================================================

/// Variant axis attached to a configurable product (`product_variant_axes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminVariantAxisView {
    pub attribute_id: Uuid,
    pub attribute_code: String,
    pub label_i18n: serde_json::Value,
    pub display_mode: String,
    pub position: i32,
}

/// Summary row for a single variant attached to a configurable parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminProductVariantSummaryView {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub name: String,
    pub status: String,
    pub visibility: String,
    pub option_values: BTreeMap<String, String>,
    pub price_display: Option<String>,
    pub currency_code: Option<String>,
    pub is_on_sale: bool,
    pub available_qty: Option<String>,
    pub manage_stock: bool,
    pub in_stock: bool,
    pub weight_grams: Option<i32>,
    pub thumbnail_url: Option<String>,
}

/// Inherited GPSR & Art. L221-28 fields resolved from a variant's parent configurable product.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminInheritedGpsrView {
    pub gpsr_manufacturer: Option<serde_json::Value>,
    pub gpsr_eu_responsible: Option<serde_json::Value>,
    pub gpsr_safety_warnings_i18n: Option<serde_json::Value>,
    pub is_withdrawal_excluded: bool,
    pub withdrawal_exclusion_reason: Option<String>,
}

/// Standalone product candidate returned by `GET /products/{id}/attachable-candidates`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachableVariantCandidateView {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub name: String,
    pub status: String,
    pub has_all_axis_values: bool,
    pub missing_axis_codes: Vec<String>,
    pub combination_available: bool,
    pub option_values: BTreeMap<String, String>,
}

/// Input entry for `PUT /products/{id}/variant-axes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantAxisInput {
    pub attribute_id: Uuid,
    pub position: i32,
}

/// Axis + selected option codes for `POST /products/{id}/variants/generate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerateVariantAxisInput {
    pub attribute_id: Uuid,
    pub position: i32,
    pub option_codes: Vec<String>,
}

/// Bulk price rule for variant generation.
#[derive(Debug, Clone, Default)]
pub enum VariantPriceRule {
    #[default]
    None,
    Single {
        price: Decimal,
        tax_included: bool,
        currency_code: CurrencyCode,
    },
    ByAttribute {
        attribute_id: Uuid,
        values: BTreeMap<String, Decimal>,
        tax_included: bool,
        currency_code: CurrencyCode,
    },
}

/// Bulk stock rule for variant generation.
#[derive(Debug, Clone, Default)]
pub enum VariantStockRule {
    #[default]
    None,
    Single {
        quantity: Decimal,
        manage_stock: bool,
        allow_backorder: bool,
        low_stock_threshold: Option<Decimal>,
    },
    ByAttribute {
        attribute_id: Uuid,
        values: BTreeMap<String, Decimal>,
        manage_stock: bool,
        allow_backorder: bool,
        low_stock_threshold: Option<Decimal>,
    },
}

/// Bulk weight rule for physical (`simple`) variant generation.
#[derive(Debug, Clone, Default)]
pub enum VariantWeightRule {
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

/// Bulk image cloning rule for variant generation (clones blobs cleanly per child).
#[derive(Debug, Clone, Default)]
pub enum VariantImageRule {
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

/// Per-combination override submitted in Step 4 of the configuration wizard.
#[derive(Debug, Clone, Default)]
pub struct VariantGenerationOverride {
    pub combination: BTreeMap<String, String>,
    pub sku: Option<String>,
    pub name: Option<String>,
    pub price: Option<Decimal>,
    pub quantity: Option<Decimal>,
    pub weight_grams: Option<i32>,
    pub skip: bool,
}

/// Input for `POST /products/{id}/variants/generate`.
#[derive(Debug, Clone)]
pub struct GenerateVariantsInput {
    pub axes: Vec<GenerateVariantAxisInput>,
    pub variant_product_type: String,
    pub default_status: String,
    pub default_visibility: String,
    pub price_rule: VariantPriceRule,
    pub stock_rule: VariantStockRule,
    pub weight_rule: VariantWeightRule,
    pub image_rule: VariantImageRule,
    pub overrides: Vec<VariantGenerationOverride>,
}

/// Result of `POST /products/{id}/variants/generate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerateVariantsOutput {
    pub created_variants: Vec<AdminProductVariantSummaryView>,
    pub skipped_existing_count: usize,
}

// ============================================================================
// Read Helpers
// ============================================================================

/// Load ordered variant axes for a configurable product inside an active transaction.
pub(crate) async fn load_product_variant_axes_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
) -> Result<Vec<AdminVariantAxisView>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            pva.attribute_id,
            ad.code AS attribute_code,
            ad.label_i18n,
            ad.display_mode,
            pva.position
        FROM product_variant_axes pva
        JOIN attribute_definitions ad ON ad.id = pva.attribute_id
        WHERE pva.product_id = $1
        ORDER BY pva.position ASC, ad.sort_order ASC, ad.code ASC
        "#,
        product_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    Ok(rows
        .into_iter()
        .map(|r| AdminVariantAxisView {
            attribute_id: r.attribute_id,
            attribute_code: r.attribute_code,
            label_i18n: r.label_i18n,
            display_mode: r.display_mode,
            position: r.position,
        })
        .collect())
}

/// Load variant summaries for a configurable product inside an active transaction.
pub(crate) async fn load_product_variants_tx(
    tx: &mut Transaction<'_, Postgres>,
    parent_id: Uuid,
    axes: &[AdminVariantAxisView],
) -> Result<Vec<AdminProductVariantSummaryView>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            p.product_type,
            p.status,
            p.visibility,
            p.weight_grams,
            p.attributes,
            COALESCE(tr.name, p.sku) AS "name!",
            price.base_price,
            price.promo_price,
            price.currency_code,
            price.minor_units,
            COALESCE(price.is_on_sale, FALSE) AS "is_on_sale!",
            COALESCE(inv.manage_stock, TRUE) AS "manage_stock!",
            COALESCE(inv.allow_backorder, FALSE) AS "allow_backorder!",
            (inv.quantity - inv.reserved_qty) AS available_qty,
            thumb.storage_key AS thumbnail_key
        FROM products p
        LEFT JOIN LATERAL (
            SELECT pt.name
            FROM product_translations pt
            JOIN stores s ON s.id = pt.store_id
            WHERE pt.product_id = p.id
            ORDER BY s.is_active DESC, s.is_default DESC, s.created_at, s.id
            LIMIT 1
        ) tr ON TRUE
        LEFT JOIN admin_catalog_public_price price ON price.product_id = p.id
        LEFT JOIN inventory_items inv ON inv.product_id = p.id AND inv.source_code = 'default'
        LEFT JOIN LATERAL (
            SELECT m.storage_key
            FROM product_media m
            WHERE m.product_id = p.id
            ORDER BY (m.role = 'main') DESC, m.position ASC, m.id ASC
            LIMIT 1
        ) thumb ON TRUE
        WHERE p.parent_id = $1
        ORDER BY p.sku ASC
        "#,
        parent_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let mut option_values = BTreeMap::new();
        for axis in axes {
            if let Some(val) = r
                .attributes
                .get(&axis.attribute_code)
                .and_then(serde_json::Value::as_str)
            {
                option_values.insert(axis.attribute_code.clone(), val.to_owned());
            }
        }

        let price_display = match (r.base_price, r.currency_code.as_deref(), r.minor_units) {
            (Some(base), Some(code), Some(minor)) => {
                let effective = r.promo_price.map_or(base, |pr| pr.min(base));
                let currency = code.parse::<CurrencyCode>().ok();
                currency.map(|cur| {
                    let rounded = round_currency(effective, minor as u32);
                    Money::new(rounded, cur)
                        .display_for_locale_with_minor_units(DEFAULT_DISPLAY_LOCALE, minor as u32)
                })
            }
            _ => None,
        };

        let in_stock = !r.manage_stock
            || r.allow_backorder
            || r.available_qty.is_some_and(|q| q > Decimal::ZERO);

        out.push(AdminProductVariantSummaryView {
            id: r.id,
            sku: r.sku,
            product_type: r.product_type,
            name: r.name,
            status: r.status,
            visibility: r.visibility,
            option_values,
            price_display,
            currency_code: r.currency_code,
            is_on_sale: r.is_on_sale,
            available_qty: r.available_qty.map(|q| q.normalize().to_string()),
            manage_stock: r.manage_stock,
            in_stock,
            weight_grams: r.weight_grams,
            thumbnail_url: r.thumbnail_key.map(|k| format!("/media/{k}")),
        });
    }
    Ok(out)
}

/// List all variants attached to a configurable product (`GET /api/admin/v1/products/{id}/variants`).
pub async fn list_product_variants(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<AdminProductVariantSummaryView>, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let product_type: Option<String> = sqlx::query_scalar!(
        "SELECT product_type FROM products WHERE id = $1",
        product_id
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    match product_type.as_deref() {
        None => {
            return Err(GelyanError::NotFound {
                resource: format!("product {product_id}"),
            });
        }
        Some("configurable") => {}
        Some(_) => {
            return Err(GelyanError::Validation {
                code: "product_not_configurable".to_owned(),
                message: "only configurable products have variants".to_owned(),
                fields: BTreeMap::new(),
            });
        }
    }

    let axes = load_product_variant_axes_tx(&mut tx, product_id).await?;
    let variants = load_product_variants_tx(&mut tx, product_id, &axes).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(variants)
}

// ============================================================================
// PUT /products/{id}/variant-axes
// ============================================================================

/// Replace the ordered set of variant axes on a configurable product (1..=4 axes).
///
/// Locks the parent row `FOR UPDATE`, validates all axes against `parent.attribute_set_id`,
/// verifies all existing attached children have non-null valid values and remain unique under
/// the new key, recomputes `variant_combination_key`, and enqueues parent search sync.
pub async fn set_product_variant_axes(
    pool: &PgPool,
    product_id: Uuid,
    axes: &[VariantAxisInput],
) -> Result<Vec<AdminVariantAxisView>, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    let out = set_product_variant_axes_tx(&mut tx, product_id, axes).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(out)
}

/// [`set_product_variant_axes`] inside the caller's transaction (P1.4d import batches).
pub(crate) async fn set_product_variant_axes_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    axes: &[VariantAxisInput],
) -> Result<Vec<AdminVariantAxisView>, GelyanError> {
    validate_axes_count_and_duplicates(axes)?;

    let parent = lock_configurable_parent_tx(tx, product_id).await?;

    let resolved_axes = validate_axes_for_set_tx(tx, parent.attribute_set_id, axes).await?;

    // Validate & recompute `variant_combination_key` on all existing children.
    let children = sqlx::query!(
        r#"
        SELECT id, sku, attributes
        FROM products
        WHERE parent_id = $1
        ORDER BY id ASC
        FOR NO KEY UPDATE
        "#,
        product_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut new_keys: Vec<(Uuid, String)> = Vec::with_capacity(children.len());
    let mut seen_keys: BTreeSet<String> = BTreeSet::new();

    for ch in &children {
        let mut pairs: Vec<(Uuid, &str)> = Vec::with_capacity(resolved_axes.len());
        for ax in &resolved_axes {
            let val = ch
                .attributes
                .get(&ax.code)
                .and_then(serde_json::Value::as_str)
                .filter(|code| ax.valid_options.contains_key(*code));
            let Some(opt_code) = val else {
                let mut fields = BTreeMap::new();
                fields.insert(
                    "axes".to_owned(),
                    vec![format!(
                        "existing variant '{}' is missing a valid value for axis '{}'",
                        ch.sku, ax.code
                    )],
                );
                return Err(GelyanError::Validation {
                    code: "variant_missing_axis_value".to_owned(),
                    message: format!(
                        "existing variant '{}' does not have a valid value for axis '{}'",
                        ch.sku, ax.code
                    ),
                    fields,
                });
            };
            pairs.push((ax.attribute_id, opt_code));
        }
        let key = compute_variant_combination_key(&pairs);
        if !seen_keys.insert(key.clone()) {
            return Err(GelyanError::Conflict {
                code: "variant_combination_conflict".to_owned(),
                message: "updating variant axes would cause duplicate combinations among existing variants".to_owned(),
            });
        }
        new_keys.push((ch.id, key));
    }

    // Replace `product_variant_axes`.
    sqlx::query!(
        "DELETE FROM product_variant_axes WHERE product_id = $1",
        product_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    for ax in &resolved_axes {
        sqlx::query!(
            r#"
            INSERT INTO product_variant_axes (product_id, attribute_id, position)
            VALUES ($1, $2, $3)
            "#,
            product_id,
            ax.attribute_id,
            ax.position,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    // Update child keys safely (two-phase via temporary unique key so swaps never hit unique index).
    if !new_keys.is_empty() {
        sqlx::query!(
            "UPDATE products SET variant_combination_key = '__rekey_' || id::text WHERE parent_id = $1",
            product_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

        for (child_id, key) in new_keys {
            sqlx::query!(
                "UPDATE products SET variant_combination_key = $2, updated_at = now() WHERE id = $1",
                child_id,
                key,
            )
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
        }
    }

    enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    // The axes decide which variants share a photo.
    enqueue_photo_search_jobs_tx(tx, product_id).await?;
    let out = load_product_variant_axes_tx(tx, product_id).await?;
    Ok(out)
}

// ============================================================================
// POST /products/{id}/variants/generate
// ============================================================================

/// Atomically generate cartesian-product variants for a configurable product (cap 200/request).
pub async fn generate_product_variants(
    pool: &PgPool,
    storage: Option<&dyn MediaStorage>,
    product_id: Uuid,
    input: &GenerateVariantsInput,
) -> Result<GenerateVariantsOutput, GelyanError> {
    let variant_type = input.variant_product_type.trim();
    let default_status = input.default_status.trim();
    let default_visibility = input.default_visibility.trim();

    let mut fields = BTreeMap::new();
    if variant_type != "simple" && variant_type != "virtual" {
        fields.insert(
            "variant_product_type".to_owned(),
            vec!["must be 'simple' or 'virtual'".to_owned()],
        );
    }
    if default_status != "draft" && default_status != "active" {
        fields.insert(
            "default_status".to_owned(),
            vec!["must be 'draft' or 'active'".to_owned()],
        );
    }
    if !ALLOWED_PRODUCT_VISIBILITIES.contains(&default_visibility) {
        fields.insert(
            "default_visibility".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_PRODUCT_VISIBILITIES.join(", ")
            )],
        );
    }
    if variant_type == "virtual" && !matches!(input.weight_rule, VariantWeightRule::None) {
        fields.insert(
            "weight_rule".to_owned(),
            vec!["virtual variants cannot have weight_grams".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid variant generation request".to_owned(),
            fields,
        });
    }

    let axis_inputs: Vec<VariantAxisInput> = input
        .axes
        .iter()
        .map(|a| VariantAxisInput {
            attribute_id: a.attribute_id,
            position: a.position,
        })
        .collect();
    validate_axes_count_and_duplicates(&axis_inputs)?;

    // Check cartesian product size before locking/touching the DB.
    let mut total_combinations: usize = 1;
    for ax in &input.axes {
        let unique_opts: BTreeSet<&str> = ax
            .option_codes
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if unique_opts.is_empty() {
            let mut f = BTreeMap::new();
            f.insert(
                "axes".to_owned(),
                vec!["each axis must select at least one option".to_owned()],
            );
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "axis option list cannot be empty".to_owned(),
                fields: f,
            });
        }
        total_combinations = total_combinations.saturating_mul(unique_opts.len());
        if total_combinations > MAX_GENERATED_VARIANTS_PER_REQUEST {
            return Err(GelyanError::Validation {
                code: "variant_generation_limit_exceeded".to_owned(),
                message: format!(
                    "cartesian product exceeds maximum of {MAX_GENERATED_VARIANTS_PER_REQUEST} variants per request"
                ),
                fields: BTreeMap::new(),
            });
        }
    }

    let initial_keys = load_variant_keys(pool, product_id).await?;
    let staged_media =
        stage_variant_media(pool, storage, product_id, &input.axes, &input.image_rule).await?;

    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    let parent = lock_configurable_parent_tx(&mut tx, product_id).await?;
    let resolved_axes =
        validate_axes_for_set_tx(&mut tx, parent.attribute_set_id, &axis_inputs).await?;

    // Map axis attribute_id -> deduplicated ordered option codes validated against attribute_options.
    let mut axis_selected_codes: Vec<(&ResolvedAxis, Vec<String>)> =
        Vec::with_capacity(resolved_axes.len());
    for (ax_in, resolved) in input.axes.iter().zip(resolved_axes.iter()) {
        let mut seen = BTreeSet::new();
        let mut codes = Vec::new();
        for raw_code in &ax_in.option_codes {
            let code = raw_code.trim();
            if !resolved.valid_options.contains_key(code) {
                let mut f = BTreeMap::new();
                f.insert(
                    "axes".to_owned(),
                    vec![format!(
                        "unknown option '{code}' for attribute '{}'",
                        resolved.code
                    )],
                );
                return Err(GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: format!("unknown option '{code}' for axis '{}'", resolved.code),
                    fields: f,
                });
            }
            if seen.insert(code.to_owned()) {
                codes.push(code.to_owned());
            }
        }
        axis_selected_codes.push((resolved, codes));
    }

    // Sync `product_variant_axes` (preserving existing axes if any; ensuring existing children stay valid).
    let existing_axis_ids: BTreeSet<Uuid> = sqlx::query_scalar!(
        "SELECT attribute_id FROM product_variant_axes WHERE product_id = $1",
        product_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?
    .into_iter()
    .collect();

    let new_axis_ids: BTreeSet<Uuid> = resolved_axes.iter().map(|a| a.attribute_id).collect();
    if !existing_axis_ids.is_empty() && existing_axis_ids != new_axis_ids {
        // Check whether existing children exist; if so, reject incompatible axis set changes here
        // (merchants should use PUT /variant-axes explicitly when changing axes with existing children).
        let child_count: i64 = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!" FROM products WHERE parent_id = $1"#,
            product_id,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        if child_count > 0 {
            return Err(GelyanError::Conflict {
                code: "variant_axes_mismatch".to_owned(),
                message: "parent already has variants with a different set of axes; update axes via PUT /variant-axes first".to_owned(),
            });
        }
        sqlx::query!(
            "DELETE FROM product_variant_axes WHERE product_id = $1",
            product_id,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    for ax in &resolved_axes {
        sqlx::query!(
            r#"
            INSERT INTO product_variant_axes (product_id, attribute_id, position)
            VALUES ($1, $2, $3)
            ON CONFLICT (product_id, attribute_id) DO UPDATE SET position = EXCLUDED.position
            "#,
            product_id,
            ax.attribute_id,
            ax.position,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // Load existing combination keys for idempotent skipping.
    let existing_keys = load_variant_keys(&mut *tx, product_id).await?;

    // Load parent channels & translations to inherit onto generated children.
    let parent_channels = sqlx::query!(
        r#"
        SELECT pc.channel_id, pc.is_enabled, c.base_currency, c.default_tax_included, c.is_active, cur.minor_units
        FROM product_channels pc JOIN channels c ON c.id = pc.channel_id
        JOIN currencies cur ON cur.code = c.base_currency
        WHERE pc.product_id = $1 ORDER BY c.id
        "#,
        product_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let parent_translations = sqlx::query!(
        r#"
        SELECT pt.store_id, s.locale, pt.name, pt.slug, pt.attributes_i18n, s.channel_id, s.is_active
        FROM product_translations pt
        JOIN stores s ON s.id = pt.store_id
        WHERE pt.product_id = $1
        "#,
        product_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    // Resolve currency minor units if a price rule is provided.
    let price_currency_minor = match &input.price_rule {
        VariantPriceRule::None
            if input
                .overrides
                .iter()
                .any(|entry| entry.price.is_some() && !entry.skip) =>
        {
            let enabled = parent_channels.iter().filter(|channel| channel.is_enabled);
            let mut contexts = enabled.map(|channel| {
                (
                    channel.base_currency.trim(),
                    channel.default_tax_included,
                    channel.minor_units,
                )
            });
            let Some((code, tax_included, minor)) = contexts.next() else {
                return Err(invalid_generation_field(
                    "overrides.price",
                    "a price override requires an enabled channel",
                ));
            };
            if contexts.any(|other| other != (code, tax_included, minor)) {
                return Err(invalid_generation_field(
                    "overrides.price",
                    "a price override without a price rule requires a common currency and tax basis",
                ));
            }
            Some((
                code.parse::<CurrencyCode>()
                    .map_err(|error| GelyanError::Internal {
                        message: format!("invalid channel currency: {error}"),
                    })?,
                minor,
                tax_included,
            ))
        }
        VariantPriceRule::None => None,
        VariantPriceRule::Single {
            currency_code,
            tax_included,
            ..
        }
        | VariantPriceRule::ByAttribute {
            currency_code,
            tax_included,
            ..
        } => {
            let minor: i16 = sqlx::query_scalar!(
                "SELECT minor_units FROM currencies WHERE code = $1",
                currency_code.as_str(),
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?
            .ok_or_else(|| {
                let mut f = BTreeMap::new();
                f.insert(
                    "price_rule.currency_code".to_owned(),
                    vec!["unknown currency".to_owned()],
                );
                GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: "unknown currency code".to_owned(),
                    fields: f,
                }
            })?;
            Some((*currency_code, minor, *tax_included))
        }
    };

    if let VariantPriceRule::ByAttribute {
        attribute_id,
        values,
        ..
    } = &input.price_rule
    {
        validate_generation_rule_axis(&axis_selected_codes, *attribute_id, values, "price_rule")?;
    }
    if let VariantStockRule::ByAttribute {
        attribute_id,
        values,
        ..
    } = &input.stock_rule
    {
        validate_generation_rule_axis(&axis_selected_codes, *attribute_id, values, "stock_rule")?;
    }
    if let VariantWeightRule::ByAttribute {
        attribute_id,
        values,
    } = &input.weight_rule
    {
        validate_generation_rule_axis(&axis_selected_codes, *attribute_id, values, "weight_rule")?;
    }
    if let VariantImageRule::ByAttribute {
        attribute_id,
        values,
    } = &input.image_rule
    {
        validate_generation_rule_axis(&axis_selected_codes, *attribute_id, values, "image_rule")?;
    }

    // Index overrides by canonical combination key.
    let mut overrides_by_key: BTreeMap<String, &VariantGenerationOverride> = BTreeMap::new();
    for ov in &input.overrides {
        let pairs = axis_selected_codes
            .iter()
            .map(|(axis, selected)| {
                ov.combination
                    .get(&axis.code)
                    .filter(|code| selected.contains(code))
                    .map(|code| (axis.attribute_id, code.as_str()))
                    .ok_or_else(|| {
                        invalid_generation_field(
                            "overrides.combination",
                            "each override must identify a requested combination",
                        )
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if ov.combination.len() != pairs.len() {
            return Err(invalid_generation_field(
                "overrides.combination",
                "the override contains an extra axis",
            ));
        }
        if overrides_by_key
            .insert(compute_variant_combination_key(&pairs), ov)
            .is_some()
        {
            return Err(invalid_generation_field(
                "overrides.combination",
                "a combination has more than one override",
            ));
        }
    }

    // Build cartesian product of combinations.
    let combinations = build_cartesian_combinations(&axis_selected_codes);

    let mut skipped_existing_count: usize = 0;
    let mut created_ids: Vec<Uuid> = Vec::new();

    for combo in combinations {
        let pairs: Vec<(Uuid, &str)> = combo
            .iter()
            .map(|(ax, code)| (ax.attribute_id, code.as_str()))
            .collect();
        let combo_key = compute_variant_combination_key(&pairs);

        if existing_keys.contains(&combo_key) {
            if !initial_keys.contains(&combo_key) {
                return Err(GelyanError::Conflict {
                    code: "variant_combination_conflict".to_owned(),
                    message:
                        "another request attached this combination while generation was starting"
                            .to_owned(),
                });
            }
            skipped_existing_count += 1;
            continue;
        }

        let ov = overrides_by_key.get(&combo_key).copied();
        if ov.is_some_and(|o| o.skip) {
            continue;
        }

        // Resolve SKU (override or auto-generated sanitized unique SKU).
        let base_sku = if let Some(custom_sku) = ov
            .and_then(|o| o.sku.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            custom_sku.to_owned()
        } else {
            let suffix = combo
                .iter()
                .map(|(_, code)| code.to_ascii_uppercase())
                .collect::<Vec<_>>()
                .join("-");
            sanitize_sku(&format!("{}-{suffix}", parent.sku))
        };
        let mut fields = BTreeMap::new();
        if let Some(sku) = ov.and_then(|override_| override_.sku.as_deref()) {
            validate_sku(sku.trim(), &mut fields);
        }
        if ov
            .and_then(|override_| override_.name.as_deref())
            .is_some_and(|name| name.trim().is_empty())
        {
            fields.insert(
                "overrides.name".to_owned(),
                vec!["must not be empty".to_owned()],
            );
        }
        let unique_sku = ensure_unique_sku_tx(&mut tx, &base_sku).await?;

        // Resolve weight (for simple only).
        let weight_grams: Option<i32> = if variant_type == "virtual" {
            if ov.and_then(|o| o.weight_grams).is_some() {
                let mut f = BTreeMap::new();
                f.insert(
                    "overrides".to_owned(),
                    vec!["virtual variants cannot specify weight_grams".to_owned()],
                );
                return Err(GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: "virtual variants cannot have weight_grams".to_owned(),
                    fields: f,
                });
            }
            None
        } else {
            ov.and_then(|o| o.weight_grams)
                .or_else(|| resolve_weight_rule(&input.weight_rule, &combo))
        };

        if default_status == "active"
            && variant_type == "simple"
            && !weight_grams.is_some_and(|w| w > 0)
        {
            let mut f = BTreeMap::new();
            f.insert(
                "weight_rule".to_owned(),
                vec![format!(
                    "active physical variant '{unique_sku}' requires weight_grams > 0"
                )],
            );
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "active simple variants require weight_grams > 0".to_owned(),
                fields: f,
            });
        }

        let inv = resolve_stock_rule(&input.stock_rule, &combo, variant_type, ov);
        validate_inventory_input(&inv, Decimal::ZERO, &mut fields);
        let stock_limit = Decimal::from(1_000_000_000_000_i64);
        if inv.quantity < Decimal::ZERO || inv.quantity >= stock_limit {
            fields.insert(
                "stock_rule.quantity".to_owned(),
                vec!["quantity is out of range".to_owned()],
            );
        }
        if inv
            .low_stock_threshold
            .is_some_and(|threshold| threshold >= stock_limit)
        {
            fields.insert(
                "stock_rule.low_stock_threshold".to_owned(),
                vec!["stock threshold is out of range".to_owned()],
            );
        }
        if weight_grams.is_some_and(|weight| weight < 0) {
            fields.insert(
                "weight_rule".to_owned(),
                vec!["weight must be non-negative".to_owned()],
            );
        }
        let price = resolve_price_rule(&input.price_rule, &combo, ov, price_currency_minor);
        if let Some((amount, _, _, minor)) = price
            && (amount < Decimal::ZERO
                || round_currency(amount, minor as u32) >= Decimal::from(1_000_000_000_000_000_i64))
        {
            fields.insert(
                "price_rule.price".to_owned(),
                vec!["price is out of range".to_owned()],
            );
        }
        let enabled_channels = parent_channels
            .iter()
            .filter(|channel| channel.is_enabled && channel.is_active);
        if default_status == "active" {
            let has_channels = enabled_channels.clone().next().is_some();
            let all_channels_priced = price.is_some_and(|(_, _, currency, _)| {
                enabled_channels
                    .clone()
                    .all(|channel| channel.base_currency.trim() == currency.as_str())
            });
            if !has_channels || !all_channels_priced {
                fields.insert("price_rule".to_owned(), vec!["active variants require a public price in every enabled channel's currency".to_owned()]);
            }
            if !enabled_channels.clone().all(|channel| {
                parent_translations.iter().any(|translation| {
                    translation.is_active && translation.channel_id == channel.channel_id
                })
            }) {
                fields.insert(
                    "default_status".to_owned(),
                    vec![
                        "active variants require a translation on each enabled channel".to_owned(),
                    ],
                );
            }
        }
        if !fields.is_empty() {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid generated variant".to_owned(),
                fields,
            });
        }

        // Build child global attributes JSON (start from parent non-axis attributes + combo axes).
        let mut child_attrs = parent.attributes.as_object().cloned().unwrap_or_default();
        for (ax, code) in &combo {
            child_attrs.insert(ax.code.clone(), json!(code));
        }
        let child_attrs_json = serde_json::Value::Object(child_attrs);

        // Insert child product row.
        let staged = staged_media.get(&combo_key);
        let child_id = staged.map_or_else(Uuid::now_v7, |media| media.product_id);
        sqlx::query!(
            r#"
            INSERT INTO products (
                id, sku, product_type, parent_id, variant_combination_key,
                attribute_set_id, tax_class_id, status, visibility,
                weight_grams, attributes
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            "#,
            child_id,
            unique_sku,
            variant_type,
            product_id,
            combo_key,
            parent.attribute_set_id,
            parent.tax_class_id,
            default_status,
            default_visibility,
            weight_grams,
            child_attrs_json,
        )
        .execute(&mut *tx)
        .await
        .map_err(|error| map_variant_insert_err(error, &unique_sku))?;

        // Copy parent channels.
        for ch in &parent_channels {
            sqlx::query!(
                r#"
                INSERT INTO product_channels (product_id, channel_id, is_enabled)
                VALUES ($1, $2, $3)
                ON CONFLICT (product_id, channel_id) DO NOTHING
                "#,
                child_id,
                ch.channel_id,
                ch.is_enabled,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }

        // Generate localized translations + optional canonical route_alias.
        for pt in &parent_translations {
            let labels_suffix = combo
                .iter()
                .map(|(ax, code)| ax.localized_option_label(code, &pt.locale))
                .collect::<Vec<_>>()
                .join(" / ");
            let name = ov
                .and_then(|o| o.name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{} — {labels_suffix}", pt.name));
            let base_slug = sanitize_slug(&format!(
                "{}-{}",
                pt.slug,
                combo
                    .iter()
                    .map(|(_, code)| code.as_str())
                    .collect::<Vec<_>>()
                    .join("-")
            ));
            let unique_slug = ensure_unique_slug_tx(&mut tx, pt.store_id, &base_slug).await?;

            sqlx::query!(
                r#"
                INSERT INTO product_translations (
                    product_id, store_id, name, slug, attributes_i18n
                )
                VALUES ($1, $2, $3, $4, $5)
                "#,
                child_id,
                pt.store_id,
                name,
                unique_slug,
                pt.attributes_i18n,
            )
            .execute(&mut *tx)
            .await
            .map_err(|error| map_slug_conflict(error, &unique_slug))?;

            if default_visibility != "not_visible" {
                let _ = sync_canonical_route_alias_tx(
                    &mut tx,
                    pt.store_id,
                    "product",
                    child_id,
                    &unique_slug,
                )
                .await?;
            }
        }

        // Insert inventory row (default `manage_stock = false` for `virtual`).
        sqlx::query!(
            r#"
            INSERT INTO inventory_items (
                product_id, source_code, quantity, reserved_qty,
                manage_stock, allow_backorder, low_stock_threshold
            )
            VALUES ($1, 'default', $2, 0, $3, $4, $5)
            "#,
            child_id,
            inv.quantity,
            inv.manage_stock,
            inv.allow_backorder,
            inv.low_stock_threshold,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        // Insert price rows across enabled parent channels if price_rule / override supplies a price.
        if let Some((price_val, tax_included, currency_code, minor_units)) = price {
            let rounded = round_currency(price_val, minor_units as u32);
            for ch in &parent_channels {
                if !ch.is_enabled || ch.base_currency.trim() != currency_code.as_str() {
                    continue;
                }
                sqlx::query!(
                    r#"
                    INSERT INTO product_prices (
                        product_id, channel_id, customer_group_id, min_qty,
                        currency_code, tax_included, price, valid_period
                    )
                    VALUES ($1, $2, NULL, 1, $3, $4, $5, tstzrange(now(), NULL, '[)'))
                    "#,
                    child_id,
                    ch.channel_id,
                    currency_code.as_str(),
                    tax_included,
                    rounded,
                )
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            }
        }

        if let Some(media) = staged {
            sqlx::query!(
                r#"
                INSERT INTO product_media
                    (id, product_id, storage_key, mime_type, alt_i18n, role, position, width, height, variants)
                VALUES ($1, $2, $3, $4, $5, 'main', 0, $6, $7, $8)
                "#,
                media.media_id,
                child_id,
                media.storage_key,
                media.source.mime_type,
                media.source.alt_i18n,
                media.source.width,
                media.source.height,
                media.variants,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }

        // Snapshot `price_history` ONLY when `default_status == "active"`.
        if default_status == "active" {
            ensure_admin_product_required_attributes(&mut tx, child_id).await?;
            snapshot_active_prices_to_history_tx(&mut tx, child_id).await?;
            if matches!(default_visibility, "catalog_search" | "search") {
                enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, child_id)
                    .await?;
            }
        }

        created_ids.push(child_id);
    }

    enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;

    let all_axes = load_product_variant_axes_tx(&mut tx, product_id).await?;
    let all_variants = load_product_variants_tx(&mut tx, product_id, &all_axes).await?;
    let created_set: BTreeSet<Uuid> = created_ids.into_iter().collect();
    let created_variants = all_variants
        .into_iter()
        .filter(|v| created_set.contains(&v.id))
        .collect();

    tx.commit().await.map_err(db_err)?;

    Ok(GenerateVariantsOutput {
        created_variants,
        skipped_existing_count,
    })
}

// ============================================================================
// POST /products/{id}/variants/attach & DELETE /products/{id}/variants/{variant_id}
// ============================================================================

/// Attach existing standalone `simple` or `virtual` products as variants of a configurable parent.
pub async fn attach_product_variants(
    pool: &PgPool,
    parent_id: Uuid,
    product_ids: &[Uuid],
) -> Result<Vec<AdminProductVariantSummaryView>, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    let out = attach_product_variants_tx(&mut tx, parent_id, product_ids).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(out)
}

/// [`attach_product_variants`] inside the caller's transaction (P1.4d import batches).
pub(crate) async fn attach_product_variants_tx(
    tx: &mut Transaction<'_, Postgres>,
    parent_id: Uuid,
    product_ids: &[Uuid],
) -> Result<Vec<AdminProductVariantSummaryView>, GelyanError> {
    if product_ids.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "product_ids must not be empty".to_owned(),
            fields: BTreeMap::from([(
                "product_ids".to_owned(),
                vec!["at least one product_id is required".to_owned()],
            )]),
        });
    }

    let parent = lock_configurable_parent_tx(tx, parent_id).await?;

    let axes_rows = sqlx::query!(
        r#"
        SELECT pva.attribute_id, pva.position, ad.code
        FROM product_variant_axes pva
        JOIN attribute_definitions ad ON ad.id = pva.attribute_id
        WHERE pva.product_id = $1
        ORDER BY pva.position ASC, ad.code ASC
        "#,
        parent_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    if axes_rows.is_empty() {
        return Err(GelyanError::Validation {
            code: "configurable_has_no_axes".to_owned(),
            message: "configure variant axes on the parent product before attaching variants"
                .to_owned(),
            fields: BTreeMap::new(),
        });
    }

    let axis_ids: Vec<Uuid> = axes_rows.iter().map(|a| a.attribute_id).collect();
    let valid_opts = sqlx::query!(
        "SELECT attribute_id, code FROM attribute_options WHERE attribute_id = ANY($1) ORDER BY attribute_id, id FOR KEY SHARE",
        &axis_ids,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut opts_by_attr: BTreeMap<Uuid, BTreeSet<String>> = BTreeMap::new();
    for o in valid_opts {
        opts_by_attr
            .entry(o.attribute_id)
            .or_default()
            .insert(o.code);
    }

    let mut existing_keys: BTreeSet<String> = sqlx::query_scalar!(
        r#"
        SELECT variant_combination_key AS "key!"
        FROM products
        WHERE parent_id = $1 AND variant_combination_key IS NOT NULL
        "#,
        parent_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?
    .into_iter()
    .collect();

    let mut unique_ids: Vec<Uuid> = Vec::new();
    let mut seen_ids = BTreeSet::new();
    for &pid in product_ids {
        if seen_ids.insert(pid) {
            unique_ids.push(pid);
        }
    }
    // Lock candidate products in ascending UUID order to avoid deadlocks.
    unique_ids.sort();

    let mut updates: Vec<(Uuid, String)> = Vec::with_capacity(unique_ids.len());
    for candidate_id in unique_ids {
        if candidate_id == parent_id {
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "a configurable product cannot be attached to itself".to_owned(),
                fields: BTreeMap::new(),
            });
        }

        let cand = sqlx::query!(
            r#"
            SELECT id, sku, product_type, parent_id, attribute_set_id, attributes
            FROM products
            WHERE id = $1
            FOR UPDATE
            "#,
            candidate_id,
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("product {candidate_id}"),
        })?;

        if cand.product_type != "simple" && cand.product_type != "virtual" {
            return Err(GelyanError::Validation {
                code: "invalid_variant_type".to_owned(),
                message: format!(
                    "product '{}' has type '{}' and cannot be attached as a variant",
                    cand.sku, cand.product_type
                ),
                fields: BTreeMap::new(),
            });
        }
        if cand.parent_id.is_some() {
            return Err(GelyanError::Conflict {
                code: "variant_already_attached".to_owned(),
                message: format!(
                    "product '{}' is already attached to a configurable parent",
                    cand.sku
                ),
            });
        }
        if cand.attribute_set_id != parent.attribute_set_id {
            return Err(GelyanError::Conflict {
                code: "attribute_set_mismatch".to_owned(),
                message: format!(
                    "product '{}' does not share the parent's attribute set",
                    cand.sku
                ),
            });
        }

        let mut pairs: Vec<(Uuid, &str)> = Vec::with_capacity(axes_rows.len());
        for ax in &axes_rows {
            let val = cand
                .attributes
                .get(&ax.code)
                .and_then(serde_json::Value::as_str)
                .filter(|code| {
                    opts_by_attr
                        .get(&ax.attribute_id)
                        .is_some_and(|set| set.contains(*code))
                });
            let Some(opt_code) = val else {
                return Err(GelyanError::Validation {
                    code: "variant_missing_axis_value".to_owned(),
                    message: format!(
                        "product '{}' is missing a valid value for axis '{}'",
                        cand.sku, ax.code
                    ),
                    fields: BTreeMap::new(),
                });
            };
            pairs.push((ax.attribute_id, opt_code));
        }

        let combo_key = compute_variant_combination_key(&pairs);
        if !existing_keys.insert(combo_key.clone()) {
            return Err(GelyanError::Conflict {
                code: "variant_combination_conflict".to_owned(),
                message: format!(
                    "combination for product '{}' already exists on this configurable product",
                    cand.sku
                ),
            });
        }

        updates.push((candidate_id, combo_key));
    }

    for (cand_id, combo_key) in updates {
        sqlx::query!(
            r#"
            UPDATE products
            SET parent_id = $2,
                variant_combination_key = $3,
                updated_at = now()
            WHERE id = $1
            "#,
            cand_id,
            parent_id,
            combo_key,
        )
        .execute(&mut **tx)
        .await
        .map_err(|err| map_variant_insert_err(err, ""))?;
    }

    enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, parent_id).await?;
    // Listed variants may now share a photo.
    enqueue_photo_search_jobs_tx(tx, parent_id).await?;
    let axes = load_product_variant_axes_tx(tx, parent_id).await?;
    let variants = load_product_variants_tx(tx, parent_id, &axes).await?;
    Ok(variants)
}

/// Dissociate a variant from its configurable parent (`parent_id = NULL`,
/// `variant_combination_key = NULL`), preserving its SKU, stock, prices, and order history.
pub async fn detach_product_variant(
    pool: &PgPool,
    parent_id: Uuid,
    variant_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    let _parent = lock_configurable_parent_tx(&mut tx, parent_id).await?;

    let updated = sqlx::query!(
        r#"
        UPDATE products
        SET parent_id = NULL,
            variant_combination_key = NULL,
            updated_at = now()
        WHERE id = $1 AND parent_id = $2
        RETURNING id
        "#,
        variant_id,
        parent_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    if updated.is_none() {
        return Err(GelyanError::NotFound {
            resource: format!("variant {variant_id} of product {parent_id}"),
        });
    }

    enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, parent_id).await?;
    // The siblings may lose a photo it lent, and it may lose one they lent.
    enqueue_photo_search_jobs_tx(&mut tx, parent_id).await?;
    enqueue_photo_search_jobs_tx(&mut tx, variant_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(())
}

// ============================================================================
// GET /products/{id}/attachable-candidates
// ============================================================================

/// Search standalone (`parent_id IS NULL`) `simple` / `virtual` products in the same
/// `attribute_set_id`, annotating whether each candidate satisfies all parent axes and has an
/// available combination key.
pub async fn list_attachable_variant_candidates(
    pool: &PgPool,
    parent_id: Uuid,
    q: Option<&str>,
    limit: i64,
) -> Result<Vec<AttachableVariantCandidateView>, GelyanError> {
    let limit = limit.clamp(1, 100);
    let mut tx = pool.begin().await.map_err(db_err)?;

    let parent = sqlx::query!(
        "SELECT id, product_type, attribute_set_id FROM products WHERE id = $1",
        parent_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {parent_id}"),
    })?;

    if parent.product_type != "configurable" {
        return Err(GelyanError::Validation {
            code: "product_not_configurable".to_owned(),
            message: "only configurable products can attach variants".to_owned(),
            fields: BTreeMap::new(),
        });
    }

    let axes = load_product_variant_axes_tx(&mut tx, parent_id).await?;
    let axis_ids: Vec<Uuid> = axes.iter().map(|a| a.attribute_id).collect();
    let valid_opts = if axis_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query!(
            "SELECT attribute_id, code FROM attribute_options WHERE attribute_id = ANY($1)",
            &axis_ids,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?
    };
    let mut opts_by_attr: BTreeMap<Uuid, BTreeSet<String>> = BTreeMap::new();
    for o in valid_opts {
        opts_by_attr
            .entry(o.attribute_id)
            .or_default()
            .insert(o.code);
    }

    let existing_keys: BTreeSet<String> = sqlx::query_scalar!(
        r#"
        SELECT variant_combination_key AS "key!"
        FROM products
        WHERE parent_id = $1 AND variant_combination_key IS NOT NULL
        "#,
        parent_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?
    .into_iter()
    .collect();

    let pattern = q
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", crate::orders::escape_ilike_pattern(s)));

    let rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            p.product_type,
            p.status,
            p.attributes,
            COALESCE(tr.name, p.sku) AS "name!"
        FROM products p
        LEFT JOIN LATERAL (
            SELECT pt.name
            FROM product_translations pt
            JOIN stores s ON s.id = pt.store_id
            WHERE pt.product_id = p.id
            ORDER BY s.is_active DESC, s.is_default DESC, s.created_at, s.id
            LIMIT 1
        ) tr ON TRUE
        WHERE p.parent_id IS NULL
          AND p.product_type IN ('simple', 'virtual')
          AND p.attribute_set_id = $1
          AND p.status <> 'archived'
          AND ($2::text IS NULL OR p.sku ILIKE $2 ESCAPE '\' OR COALESCE(tr.name, p.sku) ILIKE $2 ESCAPE '\')
        ORDER BY p.sku ASC
        LIMIT $3
        "#,
        parent.attribute_set_id,
        pattern,
        limit,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    tx.commit().await.map_err(db_err)?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let mut option_values = BTreeMap::new();
        let mut missing_axis_codes = Vec::new();
        let mut pairs: Vec<(Uuid, &str)> = Vec::with_capacity(axes.len());

        for ax in &axes {
            let val = r
                .attributes
                .get(&ax.attribute_code)
                .and_then(serde_json::Value::as_str)
                .filter(|code| {
                    opts_by_attr
                        .get(&ax.attribute_id)
                        .is_some_and(|set| set.contains(*code))
                });
            if let Some(code) = val {
                option_values.insert(ax.attribute_code.clone(), code.to_owned());
                pairs.push((ax.attribute_id, code));
            } else {
                missing_axis_codes.push(ax.attribute_code.clone());
            }
        }

        let has_all_axis_values = !axes.is_empty() && missing_axis_codes.is_empty();
        let combination_available = has_all_axis_values
            && !existing_keys.contains(&compute_variant_combination_key(&pairs));

        out.push(AttachableVariantCandidateView {
            id: r.id,
            sku: r.sku,
            product_type: r.product_type,
            name: r.name,
            status: r.status,
            has_all_axis_values,
            missing_axis_codes,
            combination_available,
            option_values,
        });
    }

    Ok(out)
}

// ============================================================================
// Internal helpers
// ============================================================================

struct LockedParentRow {
    sku: String,
    attribute_set_id: Uuid,
    tax_class_id: Uuid,
    attributes: serde_json::Value,
}

async fn lock_configurable_parent_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
) -> Result<LockedParentRow, GelyanError> {
    let row = sqlx::query!(
        r#"
        SELECT id, sku, product_type, attribute_set_id, tax_class_id, attributes
        FROM products
        WHERE id = $1
        FOR UPDATE
        "#,
        product_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product {product_id}"),
    })?;

    if row.product_type != "configurable" {
        return Err(GelyanError::Validation {
            code: "product_not_configurable".to_owned(),
            message: format!(
                "product '{}' has type '{}' and is not configurable",
                row.sku, row.product_type
            ),
            fields: BTreeMap::new(),
        });
    }

    Ok(LockedParentRow {
        sku: row.sku,
        attribute_set_id: row.attribute_set_id,
        tax_class_id: row.tax_class_id,
        attributes: row.attributes,
    })
}

struct ResolvedAxis {
    attribute_id: Uuid,
    code: String,
    position: i32,
    /// `option_code -> label_i18n`
    valid_options: BTreeMap<String, serde_json::Value>,
}

impl ResolvedAxis {
    fn localized_option_label(&self, code: &str, locale: &str) -> String {
        if let Some(labels) = self.valid_options.get(code).and_then(|v| v.as_object()) {
            if let Some(s) = labels.get(locale).and_then(|v| v.as_str()) {
                return s.to_owned();
            }
            if let Some(s) = labels.get(DEFAULT_DISPLAY_LOCALE).and_then(|v| v.as_str()) {
                return s.to_owned();
            }
            if let Some(s) = labels.values().find_map(|v| v.as_str()) {
                return s.to_owned();
            }
        }
        code.to_owned()
    }
}

#[derive(Clone)]
struct SourceMediaRow {
    storage_key: String,
    mime_type: String,
    alt_i18n: serde_json::Value,
    width: Option<i32>,
    height: Option<i32>,
    variants: serde_json::Value,
}

fn validate_axes_count_and_duplicates(axes: &[VariantAxisInput]) -> Result<(), GelyanError> {
    let mut fields = BTreeMap::new();
    if axes.is_empty() || axes.len() > MAX_VARIANT_AXES {
        fields.insert(
            "axes".to_owned(),
            vec![format!(
                "must specify between 1 and {MAX_VARIANT_AXES} variant axes"
            )],
        );
    }
    let mut seen = BTreeSet::new();
    for ax in axes {
        if ax.position < 0 {
            fields
                .entry("axes".to_owned())
                .or_default()
                .push("axis position must be >= 0".to_owned());
        }
        if !seen.insert(ax.attribute_id) {
            fields
                .entry("axes".to_owned())
                .or_default()
                .push(format!("duplicate axis attribute_id {}", ax.attribute_id));
        }
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid variant axes".to_owned(),
            fields,
        });
    }
    Ok(())
}

async fn validate_axes_for_set_tx(
    tx: &mut Transaction<'_, Postgres>,
    attribute_set_id: Uuid,
    axes: &[VariantAxisInput],
) -> Result<Vec<ResolvedAxis>, GelyanError> {
    let attr_ids: Vec<Uuid> = axes.iter().map(|a| a.attribute_id).collect();
    let defs = sqlx::query!(
        r#"
        SELECT
            ad.id,
            ad.code,
            ad.data_type,
            ad.is_translatable,
            ad.is_variant_axis,
            EXISTS(
                SELECT 1 FROM attribute_set_items asi
                 WHERE asi.attribute_set_id = $2 AND asi.attribute_id = ad.id
            ) AS "in_set!"
        FROM attribute_definitions ad
        WHERE ad.id = ANY($1)
        "#,
        &attr_ids,
        attribute_set_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let by_id: BTreeMap<Uuid, _> = defs.into_iter().map(|d| (d.id, d)).collect();
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for ax in axes {
        let Some(def) = by_id.get(&ax.attribute_id) else {
            fields
                .entry("axes".to_owned())
                .or_default()
                .push(format!("unknown attribute_id {}", ax.attribute_id));
            continue;
        };
        if !def.in_set {
            fields.entry("axes".to_owned()).or_default().push(format!(
                "attribute '{}' does not belong to this product's attribute set",
                def.code
            ));
        }
        if def.data_type != "select" || def.is_translatable || !def.is_variant_axis {
            fields.entry("axes".to_owned()).or_default().push(format!(
                "attribute '{}' must be a non-translatable select attribute with is_variant_axis = true",
                def.code
            ));
        }
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid variant axes for attribute set".to_owned(),
            fields,
        });
    }

    let opts = sqlx::query!(
        r#"
        SELECT attribute_id, code, label_i18n
        FROM attribute_options
        WHERE attribute_id = ANY($1)
        ORDER BY attribute_id, id
        FOR KEY SHARE
        "#,
        &attr_ids,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut opts_map: BTreeMap<Uuid, BTreeMap<String, serde_json::Value>> = BTreeMap::new();
    for o in opts {
        opts_map
            .entry(o.attribute_id)
            .or_default()
            .insert(o.code, o.label_i18n);
    }

    let mut out = Vec::with_capacity(axes.len());
    for ax in axes {
        if let Some(def) = by_id.get(&ax.attribute_id) {
            out.push(ResolvedAxis {
                attribute_id: ax.attribute_id,
                code: def.code.clone(),
                position: ax.position,
                valid_options: opts_map.remove(&ax.attribute_id).unwrap_or_default(),
            });
        }
    }
    Ok(out)
}

fn build_cartesian_combinations<'a>(
    axes: &'a [(&'a ResolvedAxis, Vec<String>)],
) -> Vec<Vec<(&'a ResolvedAxis, String)>> {
    let mut acc: Vec<Vec<(&'a ResolvedAxis, String)>> = vec![Vec::new()];
    for (ax, codes) in axes {
        let mut next = Vec::with_capacity(acc.len() * codes.len());
        for prefix in &acc {
            for code in codes {
                let mut item = prefix.clone();
                item.push((*ax, code.clone()));
                next.push(item);
            }
        }
        acc = next;
    }
    acc
}

fn resolve_price_rule(
    rule: &VariantPriceRule,
    combo: &[(&ResolvedAxis, String)],
    ov: Option<&VariantGenerationOverride>,
    currency_minor: Option<(CurrencyCode, i16, bool)>,
) -> Option<(Decimal, bool, CurrencyCode, i16)> {
    let (currency, minor, default_tax_included) = currency_minor?;
    match rule {
        VariantPriceRule::None => ov
            .and_then(|entry| entry.price)
            .map(|price| (price, default_tax_included, currency, minor)),
        VariantPriceRule::Single {
            price,
            tax_included,
            ..
        } => Some((
            ov.and_then(|o| o.price).unwrap_or(*price),
            *tax_included,
            currency,
            minor,
        )),
        VariantPriceRule::ByAttribute {
            attribute_id,
            values,
            tax_included,
            ..
        } => {
            let matched = combo
                .iter()
                .find(|(ax, _)| ax.attribute_id == *attribute_id)
                .and_then(|(_, code)| values.get(code))
                .copied();
            let effective = ov.and_then(|o| o.price).or(matched)?;
            Some((effective, *tax_included, currency, minor))
        }
    }
}

fn resolve_stock_rule(
    rule: &VariantStockRule,
    combo: &[(&ResolvedAxis, String)],
    variant_type: &str,
    ov: Option<&VariantGenerationOverride>,
) -> ProductInventoryInput {
    let default_manage = variant_type != "virtual";
    match rule {
        VariantStockRule::None => ProductInventoryInput {
            quantity: ov.and_then(|o| o.quantity).unwrap_or(Decimal::ZERO),
            manage_stock: default_manage,
            allow_backorder: false,
            low_stock_threshold: None,
        },
        VariantStockRule::Single {
            quantity,
            manage_stock,
            allow_backorder,
            low_stock_threshold,
        } => ProductInventoryInput {
            quantity: ov.and_then(|o| o.quantity).unwrap_or(*quantity),
            manage_stock: *manage_stock,
            allow_backorder: *allow_backorder,
            low_stock_threshold: *low_stock_threshold,
        },
        VariantStockRule::ByAttribute {
            attribute_id,
            values,
            manage_stock,
            allow_backorder,
            low_stock_threshold,
        } => {
            let matched = combo
                .iter()
                .find(|(ax, _)| ax.attribute_id == *attribute_id)
                .and_then(|(_, code)| values.get(code))
                .copied()
                .unwrap_or(Decimal::ZERO);
            ProductInventoryInput {
                quantity: ov.and_then(|o| o.quantity).unwrap_or(matched),
                manage_stock: *manage_stock,
                allow_backorder: *allow_backorder,
                low_stock_threshold: *low_stock_threshold,
            }
        }
    }
}

fn resolve_weight_rule(rule: &VariantWeightRule, combo: &[(&ResolvedAxis, String)]) -> Option<i32> {
    match rule {
        VariantWeightRule::None => None,
        VariantWeightRule::Single { weight_grams } => Some(*weight_grams),
        VariantWeightRule::ByAttribute {
            attribute_id,
            values,
        } => combo
            .iter()
            .find(|(ax, _)| ax.attribute_id == *attribute_id)
            .and_then(|(_, code)| values.get(code))
            .copied(),
    }
}

struct StagedVariantMedia {
    product_id: Uuid,
    media_id: Uuid,
    storage_key: String,
    variants: serde_json::Value,
    source: SourceMediaRow,
}

async fn load_variant_keys<'e>(
    db: impl sqlx::Executor<'e, Database = Postgres>,
    parent_id: Uuid,
) -> Result<BTreeSet<String>, GelyanError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT variant_combination_key AS "key!" FROM products WHERE parent_id = $1 AND variant_combination_key IS NOT NULL"#,
        parent_id,
    ).fetch_all(db).await.map_err(db_err)?.into_iter().collect())
}

async fn stage_variant_media(
    pool: &PgPool,
    storage: Option<&dyn MediaStorage>,
    parent_id: Uuid,
    axes: &[GenerateVariantAxisInput],
    rule: &VariantImageRule,
) -> Result<BTreeMap<String, StagedVariantMedia>, GelyanError> {
    let source_ids: Vec<Uuid> = match rule {
        VariantImageRule::None => return Ok(BTreeMap::new()),
        VariantImageRule::Single { source_media_id } => vec![*source_media_id],
        VariantImageRule::ByAttribute {
            attribute_id,
            values,
        } => {
            if !axes.iter().any(|axis| axis.attribute_id == *attribute_id) {
                return Err(invalid_generation_field(
                    "image_rule",
                    "the image rule must refer to a requested axis",
                ));
            }
            values.values().copied().collect()
        }
    };
    let storage = storage.ok_or_else(|| GelyanError::ServiceUnavailable {
        message: "variant image generation requires media storage".to_owned(),
    })?;
    let rows = sqlx::query!(
        "SELECT id, storage_key, mime_type, alt_i18n, width, height, variants FROM product_media WHERE id = ANY($1) AND product_id = $2",
        &source_ids,
        parent_id,
    ).fetch_all(pool).await.map_err(db_err)?;
    let sources: BTreeMap<Uuid, SourceMediaRow> = rows
        .into_iter()
        .map(|row| {
            (
                row.id,
                SourceMediaRow {
                    storage_key: row.storage_key,
                    mime_type: row.mime_type,
                    alt_i18n: row.alt_i18n,
                    width: row.width,
                    height: row.height,
                    variants: row.variants,
                },
            )
        })
        .collect();
    if source_ids.iter().any(|id| !sources.contains_key(id)) {
        return Err(invalid_generation_field(
            "image_rule",
            "each source media must belong to the parent product",
        ));
    }
    let mut combinations: Vec<Vec<(Uuid, &str)>> = vec![vec![]];
    for axis in axes {
        let codes: BTreeSet<_> = axis
            .option_codes
            .iter()
            .map(|code| code.trim())
            .filter(|code| !code.is_empty())
            .collect();
        combinations = combinations
            .iter()
            .flat_map(|prefix| {
                codes.iter().map(|code| {
                    let mut combination = prefix.clone();
                    combination.push((axis.attribute_id, *code));
                    combination
                })
            })
            .collect();
    }
    let mut staged = BTreeMap::new();
    for combination in combinations {
        let key = compute_variant_combination_key(&combination);
        let source = match rule {
            VariantImageRule::None => None,
            VariantImageRule::Single { source_media_id } => sources.get(source_media_id),
            VariantImageRule::ByAttribute {
                attribute_id,
                values,
            } => combination
                .iter()
                .find(|(axis, _)| axis == attribute_id)
                .and_then(|(_, code)| values.get(*code))
                .and_then(|id| sources.get(id)),
        };
        if let Some(source) = source {
            let product_id = Uuid::now_v7();
            let media_id = Uuid::now_v7();
            let (storage_key, variants) = clone_product_media_blobs(
                pool,
                storage,
                &source.storage_key,
                &source.mime_type,
                &source.variants,
                product_id,
                media_id,
            )
            .await?;
            staged.insert(
                key,
                StagedVariantMedia {
                    product_id,
                    media_id,
                    storage_key,
                    variants,
                    source: source.clone(),
                },
            );
        }
    }
    Ok(staged)
}

fn invalid_generation_field(field: &str, message: &str) -> GelyanError {
    GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: "invalid variant generation request".to_owned(),
        fields: BTreeMap::from([(field.to_owned(), vec![message.to_owned()])]),
    }
}

fn validate_generation_rule_axis<T>(
    axes: &[(&ResolvedAxis, Vec<String>)],
    attribute_id: Uuid,
    values: &BTreeMap<String, T>,
    field: &str,
) -> Result<(), GelyanError> {
    let axis = axes
        .iter()
        .find(|(axis, _)| axis.attribute_id == attribute_id)
        .map(|(axis, _)| axis)
        .ok_or_else(|| {
            invalid_generation_field(field, "the rule must refer to a requested axis")
        })?;
    if values.is_empty()
        || values
            .keys()
            .any(|code| !axis.valid_options.contains_key(code))
    {
        return Err(invalid_generation_field(
            field,
            "the rule must supply registered option codes",
        ));
    }
    Ok(())
}

fn sanitize_sku(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        return "VAR".to_owned();
    }
    trimmed.chars().take(60).collect()
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "variant".to_owned()
    } else {
        trimmed.chars().take(120).collect()
    }
}

async fn ensure_unique_sku_tx(
    tx: &mut Transaction<'_, Postgres>,
    base: &str,
) -> Result<String, GelyanError> {
    let mut candidate = base.to_owned();
    for suffix in 2_u32..=999 {
        let exists: bool = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM products WHERE sku = $1) AS "exists!""#,
            candidate,
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;
        if !exists {
            return Ok(candidate);
        }
        let max_prefix = 64_usize.saturating_sub(format!("-{suffix}").len());
        let prefix: String = base.chars().take(max_prefix).collect();
        candidate = format!("{prefix}-{suffix}");
    }
    Err(GelyanError::Conflict {
        code: "sku_already_exists".to_owned(),
        message: format!("unable to allocate unique SKU for base '{base}'"),
    })
}

async fn ensure_unique_slug_tx(
    tx: &mut Transaction<'_, Postgres>,
    store_id: Uuid,
    base: &str,
) -> Result<String, GelyanError> {
    let mut candidate = base.to_owned();
    for suffix in 2_u32..=999 {
        let exists: bool = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM product_translations WHERE store_id = $1 AND slug = $2) AS "exists!""#,
            store_id,
            candidate,
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)?;
        if !exists {
            return Ok(candidate);
        }
        let max_prefix = 128_usize.saturating_sub(format!("-{suffix}").len());
        let prefix: String = base.chars().take(max_prefix).collect();
        candidate = format!("{prefix}-{suffix}");
    }
    Err(GelyanError::Conflict {
        code: "slug_already_exists".to_owned(),
        message: format!("unable to allocate unique slug for base '{base}'"),
    })
}

fn map_variant_insert_err(err: sqlx::Error, sku: &str) -> GelyanError {
    if let sqlx::Error::Database(ref db_info) = err
        && db_info.code().as_deref() == Some("23505")
    {
        if db_info
            .constraint()
            .is_some_and(|c| c.contains("variant_combination"))
        {
            return GelyanError::Conflict {
                code: "variant_combination_conflict".to_owned(),
                message: "a variant with this combination already exists on the parent product"
                    .to_owned(),
            };
        }
        return GelyanError::Conflict {
            code: "sku_already_exists".to_owned(),
            message: format!("product SKU '{sku}' already exists"),
        };
    }
    db_err(err)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "variants database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}
