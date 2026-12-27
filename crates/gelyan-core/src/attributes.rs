//! Hybrid typed attribute registry (`attribute_definitions`, `attribute_options`, `attribute_sets`,
//! `attribute_set_items`) and strict Rust validation of global `products.attributes` and
//! translatable `product_translations.attributes_i18n`.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use gelyan_ext::{MediaImageVariant, MediaStorage};
use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

use crate::media::{
    MediaCleanup, StoredMediaVariant, delete_blobs, media_image_variants, media_storage_keys,
    process_swatch_image_set_off_runtime, variant_storage_key,
};
use crate::swatches::normalize_swatch_option_value;

/// Async job type enqueued when filterable/searchable attribute definitions change.
pub const JOB_TYPE_SEARCH_SYNC_SETTINGS: &str = "search.sync_settings";

/// Allowed `attribute_definitions.data_type` values (matching DB `CHECK` constraint).
pub const ALLOWED_ATTRIBUTE_DATA_TYPES: &[&str] = &[
    "text",
    "integer",
    "decimal",
    "boolean",
    "select",
    "multiselect",
    "date",
];

/// Allowed `attribute_options.swatch_type` values (matching DB `CHECK` constraint).
pub const ALLOWED_SWATCH_TYPES: &[&str] = &["text", "color", "image"];

/// Allowed `attribute_definitions.display_mode` values (matching DB `CHECK` constraint).
pub const ALLOWED_DISPLAY_MODES: &[&str] = &["dropdown", "text_swatch", "visual_swatch"];

/// Single normalized option belonging to a `select` or `multiselect` attribute definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributeOptionView {
    pub id: Uuid,
    pub attribute_id: Uuid,
    pub code: String,
    pub label_i18n: serde_json::Value,
    pub swatch_type: String,
    pub swatch_value: Option<String>,
    pub swatch_image_url: Option<String>,
    pub swatch_image_variants: Vec<MediaImageVariant>,
    pub sort_order: i32,
}

/// Typed attribute definition with its ordered options (when `select` / `multiselect`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributeDefinitionView {
    pub id: Uuid,
    pub code: String,
    pub label_i18n: serde_json::Value,
    pub data_type: String,
    pub is_translatable: bool,
    pub is_filterable: bool,
    /// Filter on the search page (P1.4f; defaults to `is_filterable` at creation).
    pub is_filterable_in_search: bool,
    /// Ascending order of this filter in the storefront filter panel.
    pub facet_position: i32,
    pub is_searchable: bool,
    pub is_variant_axis: bool,
    pub is_required: bool,
    pub display_mode: String,
    pub update_preview_image: bool,
    pub use_product_image_for_swatch: bool,
    pub show_in_product_list: bool,
    pub sort_order: i32,
    pub created_at: OffsetDateTime,
    pub options: Vec<AttributeOptionView>,
}

/// Assignment of an attribute definition inside an attribute set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributeSetItemView {
    pub attribute_id: Uuid,
    pub attribute_code: String,
    pub group_name: String,
    pub sort_order: i32,
    pub attribute: AttributeDefinitionView,
}

/// Attribute set grouping typed attributes for products.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttributeSetView {
    pub id: Uuid,
    pub code: String,
    pub name: String,
    pub created_at: OffsetDateTime,
    pub items: Vec<AttributeSetItemView>,
}

/// Input for creating an [`AttributeDefinitionView`].
#[derive(Debug, Clone, Default)]
pub struct CreateAttributeDefinitionInput {
    pub code: String,
    pub label_i18n: serde_json::Value,
    pub data_type: String,
    pub is_translatable: bool,
    pub is_filterable: bool,
    /// `None` takes the category flag (`is_filterable`).
    pub is_filterable_in_search: Option<bool>,
    pub facet_position: Option<i32>,
    pub is_searchable: bool,
    pub is_variant_axis: bool,
    pub is_required: bool,
    pub display_mode: Option<String>,
    pub update_preview_image: bool,
    pub use_product_image_for_swatch: bool,
    pub show_in_product_list: bool,
    pub sort_order: i32,
}

/// Partial update input for an [`AttributeDefinitionView`].
///
/// `code`, `data_type`, and `is_translatable` are immutable after creation so existing
/// `products.attributes` and `product_translations.attributes_i18n` payloads cannot be corrupted.
#[derive(Debug, Clone, Default)]
pub struct UpdateAttributeDefinitionInput {
    pub label_i18n: Option<serde_json::Value>,
    pub is_filterable: Option<bool>,
    pub is_filterable_in_search: Option<bool>,
    pub facet_position: Option<i32>,
    pub is_searchable: Option<bool>,
    pub is_variant_axis: Option<bool>,
    pub is_required: Option<bool>,
    pub display_mode: Option<String>,
    pub update_preview_image: Option<bool>,
    pub use_product_image_for_swatch: Option<bool>,
    pub show_in_product_list: Option<bool>,
    pub sort_order: Option<i32>,
}

/// Input for creating an [`AttributeOptionView`].
#[derive(Debug, Clone)]
pub struct CreateAttributeOptionInput {
    pub code: String,
    pub label_i18n: serde_json::Value,
    pub swatch_type: String,
    pub swatch_value: Option<String>,
    pub sort_order: i32,
}

/// Partial update input for an [`AttributeOptionView`].
#[derive(Debug, Clone, Default)]
pub struct UpdateAttributeOptionInput {
    pub label_i18n: Option<serde_json::Value>,
    pub swatch_type: Option<String>,
    pub swatch_value: Option<Option<String>>,
    pub sort_order: Option<i32>,
}

/// Attribute set membership item passed when creating or updating an attribute set.
#[derive(Debug, Clone)]
pub struct AttributeSetItemInput {
    pub attribute_id: Uuid,
    pub group_name: String,
    pub sort_order: i32,
}

/// Input for creating an [`AttributeSetView`].
#[derive(Debug, Clone)]
pub struct CreateAttributeSetInput {
    pub code: String,
    pub name: String,
    pub items: Vec<AttributeSetItemInput>,
}

/// Partial update input for an [`AttributeSetView`].
#[derive(Debug, Clone, Default)]
pub struct UpdateAttributeSetInput {
    pub name: Option<String>,
    pub items: Option<Vec<AttributeSetItemInput>>,
}

/// Validate a snake_case identifier (`^[a-z][a-z0-9_]{0,63}$`).
pub(crate) fn is_valid_code(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// Validate an option code (`^[a-z0-9][a-z0-9_-]{0,63}$`).
fn is_valid_option_code(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Data types an attribute filter supports (spec §2, `chk_attribute_definitions_filter_types`).
pub const FILTERABLE_DATA_TYPES: &[&str] = &["select", "multiselect", "boolean"];

/// Filter flags are limited to select, multi-select and boolean attributes, never to an
/// attribute whose code is a reserved storefront URL parameter, and `facet_position` stays
/// within 0–10 000 (`chk_attribute_definitions_filter_*`).
fn validate_filter_settings(
    code: &str,
    data_type: &str,
    is_filterable: bool,
    is_filterable_in_search: bool,
    facet_position: i32,
    fields: &mut BTreeMap<String, Vec<String>>,
) {
    if is_filterable || is_filterable_in_search {
        let field = if is_filterable {
            "is_filterable"
        } else {
            "is_filterable_in_search"
        };
        if !FILTERABLE_DATA_TYPES.contains(&data_type) {
            fields.insert(
                field.to_owned(),
                vec!["only select, multiselect and boolean attributes can be filters".to_owned()],
            );
        } else if crate::listing::is_reserved_filter_code(code) {
            fields.insert(
                field.to_owned(),
                vec![format!(
                    "'{code}' is reserved (storefront parameters {}, built-in facets {}, campaign parameters utm_*, {}) and cannot be a filter",
                    crate::listing::RESERVED_LISTING_PARAMETERS.join(", "),
                    crate::listing::BUILT_IN_FACET_CODES.join(", "),
                    crate::listing::CAMPAIGN_PARAMETERS.join(", ")
                )],
            );
        }
    }
    if !(0..=10_000).contains(&facet_position) {
        fields.insert(
            "facet_position".to_owned(),
            vec!["must be between 0 and 10000".to_owned()],
        );
    }
}

fn validate_label_i18n(
    value: &serde_json::Value,
    field_name: &str,
    fields: &mut BTreeMap<String, Vec<String>>,
) {
    match value.as_object() {
        None => {
            fields.insert(
                field_name.to_owned(),
                vec!["must be a JSON object mapping locale codes to labels".to_owned()],
            );
        }
        Some(map) => {
            if map.is_empty() {
                fields.insert(
                    field_name.to_owned(),
                    vec!["must contain at least one localized label".to_owned()],
                );
                return;
            }
            for (locale, label) in map {
                if locale.trim().is_empty() || locale.len() > 16 {
                    fields
                        .entry(field_name.to_owned())
                        .or_default()
                        .push(format!("invalid locale key '{locale}'"));
                }
                match label.as_str() {
                    Some(s) if !s.trim().is_empty() => {}
                    _ => {
                        fields
                            .entry(field_name.to_owned())
                            .or_default()
                            .push(format!(
                                "label for locale '{locale}' must be a non-empty string"
                            ));
                    }
                }
            }
        }
    }
}

fn swatch_cleanup(
    attribute_id: Uuid,
    option_id: Uuid,
    primary: Option<&str>,
    variants: &serde_json::Value,
) -> Option<MediaCleanup> {
    let primary = primary?;
    let option_prefix = format!("swatches/{attribute_id}/{option_id}");
    let owned = primary == format!("{option_prefix}.webp")
        || primary
            .strip_prefix(&format!("{option_prefix}/"))
            .and_then(|name| name.strip_suffix(".webp"))
            .and_then(|version| Uuid::parse_str(version).ok())
            .is_some();
    if !owned {
        return None;
    }
    let mut allowed = BTreeSet::from([primary.to_owned()]);
    for width in crate::media::SWATCH_IMAGE_WIDTHS {
        for format in ["webp", "avif"] {
            allowed.insert(variant_storage_key(primary, *width, format));
        }
    }
    let keys = media_storage_keys(primary, variants)
        .into_iter()
        .filter(|key| allowed.contains(key))
        .collect();
    Some(MediaCleanup {
        primary: primary.to_owned(),
        keys,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_option_view(
    id: Uuid,
    attribute_id: Uuid,
    code: String,
    label_i18n: serde_json::Value,
    swatch_type: String,
    swatch_value: Option<String>,
    raw_swatch_variants: &serde_json::Value,
    sort_order: i32,
) -> AttributeOptionView {
    let swatch_image_url = if swatch_type == "image" {
        swatch_value.as_deref().map(|key| format!("/media/{key}"))
    } else {
        None
    };
    let swatch_image_variants = if swatch_type == "image" {
        if let Some(key) = swatch_value.as_deref() {
            media_image_variants(key, None, None, raw_swatch_variants)
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    AttributeOptionView {
        id,
        attribute_id,
        code,
        label_i18n,
        swatch_type,
        swatch_value,
        swatch_image_url,
        swatch_image_variants,
        sort_order,
    }
}

fn validate_attribute_swatch_settings(
    data_type: &str,
    display_mode: &str,
    update_preview_image: bool,
    use_product_image_for_swatch: bool,
    show_in_product_list: bool,
    fields: &mut BTreeMap<String, Vec<String>>,
) {
    if !ALLOWED_DISPLAY_MODES.contains(&display_mode) {
        fields.insert(
            "display_mode".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_DISPLAY_MODES.join(", ")
            )],
        );
    } else if display_mode != "dropdown" && data_type != "select" {
        fields.insert(
            "display_mode".to_owned(),
            vec!["swatch display modes are only allowed on 'select' attributes".to_owned()],
        );
    }

    if data_type != "select" {
        if update_preview_image {
            fields.insert(
                "update_preview_image".to_owned(),
                vec!["only 'select' attributes can enable update_preview_image".to_owned()],
            );
        }
        if use_product_image_for_swatch {
            fields.insert(
                "use_product_image_for_swatch".to_owned(),
                vec!["only 'select' attributes can enable use_product_image_for_swatch".to_owned()],
            );
        }
        if show_in_product_list {
            fields.insert(
                "show_in_product_list".to_owned(),
                vec!["only 'select' attributes can enable show_in_product_list".to_owned()],
            );
        }
    }
}

fn attribute_used_as_variant_axis_err(message: &str) -> GelyanError {
    GelyanError::Conflict {
        code: "attribute_used_as_variant_axis".to_owned(),
        message: message.to_owned(),
    }
}

async fn enqueue_attribute_product_refreshes_tx(
    tx: &mut Transaction<'_, Postgres>,
    attribute_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        SELECT 'default', $2, jsonb_build_object('product_id', affected.product_id), 5
        FROM (
            SELECT pva.product_id
            FROM product_variant_axes pva WHERE pva.attribute_id = $1
            UNION
            SELECT p.id
            FROM products p, attribute_definitions ad
            WHERE ad.id = $1 AND p.status = 'active' AND p.attributes ? ad.code
            UNION
            SELECT p.parent_id
            FROM products p, attribute_definitions ad
            WHERE ad.id = $1 AND p.status = 'active' AND p.parent_id IS NOT NULL AND p.attributes ? ad.code
            UNION
            SELECT affected.product_id
            FROM product_translations pt
            JOIN products p ON p.id = pt.product_id AND p.status = 'active'
            CROSS JOIN LATERAL (VALUES (p.id), (p.parent_id)) affected(product_id)
            JOIN attribute_definitions ad ON ad.id = $1 AND pt.attributes_i18n ? ad.code
            WHERE affected.product_id IS NOT NULL
        ) affected
        "#,
        attribute_id,
        crate::pricing::JOB_TYPE_SEARCH_UPSERT_PRODUCT,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

// ============================================================================
// Attribute Definitions CRUD
// ============================================================================

/// List all attribute definitions with their ordered options.
pub async fn list_attribute_definitions(
    pool: &PgPool,
) -> Result<Vec<AttributeDefinitionView>, GelyanError> {
    let defs = sqlx::query!(
        r#"
        SELECT
            id, code, label_i18n, data_type, is_translatable,
            is_filterable, is_filterable_in_search, facet_position, is_searchable, is_variant_axis, is_required,
            display_mode, update_preview_image, use_product_image_for_swatch,
            show_in_product_list, sort_order, created_at
        FROM attribute_definitions
        ORDER BY sort_order ASC, code ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let opts = sqlx::query!(
        r#"
        SELECT id, attribute_id, code, label_i18n, swatch_type, swatch_value,
               swatch_image_variants, sort_order
        FROM attribute_options
        ORDER BY sort_order ASC, code ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut options_by_attr: BTreeMap<Uuid, Vec<AttributeOptionView>> = BTreeMap::new();
    for opt in opts {
        options_by_attr
            .entry(opt.attribute_id)
            .or_default()
            .push(build_option_view(
                opt.id,
                opt.attribute_id,
                opt.code,
                opt.label_i18n,
                opt.swatch_type,
                opt.swatch_value,
                &opt.swatch_image_variants,
                opt.sort_order,
            ));
    }

    Ok(defs
        .into_iter()
        .map(|d| AttributeDefinitionView {
            options: options_by_attr.remove(&d.id).unwrap_or_default(),
            id: d.id,
            code: d.code,
            label_i18n: d.label_i18n,
            data_type: d.data_type,
            is_translatable: d.is_translatable,
            is_filterable: d.is_filterable,
            is_filterable_in_search: d.is_filterable_in_search,
            facet_position: d.facet_position,
            is_searchable: d.is_searchable,
            is_variant_axis: d.is_variant_axis,
            is_required: d.is_required,
            display_mode: d.display_mode,
            update_preview_image: d.update_preview_image,
            use_product_image_for_swatch: d.use_product_image_for_swatch,
            show_in_product_list: d.show_in_product_list,
            sort_order: d.sort_order,
            created_at: d.created_at,
        })
        .collect())
}

/// Count products with a stored value for each attribute, including translated values.
pub async fn count_attribute_product_usage(
    pool: &PgPool,
) -> Result<BTreeMap<Uuid, i64>, GelyanError> {
    sqlx::query_as::<_, (Uuid, i64)>(
        r#"
        SELECT d.id, COUNT(usage.product_id)
        FROM attribute_definitions d
        LEFT JOIN LATERAL (
            SELECT id AS product_id FROM products WHERE attributes ? d.code
            UNION
            SELECT product_id FROM product_translations WHERE attributes_i18n ? d.code
        ) usage ON TRUE
        GROUP BY d.id
        "#,
    )
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().collect())
    .map_err(db_err)
}

/// Count products assigned to each attribute set.
pub async fn count_attribute_set_product_usage(
    pool: &PgPool,
) -> Result<BTreeMap<Uuid, i64>, GelyanError> {
    sqlx::query_as::<_, (Uuid, i64)>(
        "SELECT attribute_set_id, COUNT(*) FROM products GROUP BY attribute_set_id",
    )
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().collect())
    .map_err(db_err)
}

/// Fetch a single attribute definition by UUID including its ordered options.
pub async fn get_attribute_definition(
    pool: &PgPool,
    id: Uuid,
) -> Result<AttributeDefinitionView, GelyanError> {
    let d = sqlx::query!(
        r#"
        SELECT
            id, code, label_i18n, data_type, is_translatable,
            is_filterable, is_filterable_in_search, facet_position, is_searchable, is_variant_axis, is_required,
            display_mode, update_preview_image, use_product_image_for_swatch,
            show_in_product_list, sort_order, created_at
        FROM attribute_definitions
        WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("attribute definition {id}"),
    })?;

    let opts = sqlx::query!(
        r#"
        SELECT id, attribute_id, code, label_i18n, swatch_type, swatch_value,
               swatch_image_variants, sort_order
        FROM attribute_options
        WHERE attribute_id = $1
        ORDER BY sort_order ASC, code ASC
        "#,
        id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    Ok(AttributeDefinitionView {
        id: d.id,
        code: d.code,
        label_i18n: d.label_i18n,
        data_type: d.data_type,
        is_translatable: d.is_translatable,
        is_filterable: d.is_filterable,
        is_filterable_in_search: d.is_filterable_in_search,
        facet_position: d.facet_position,
        is_searchable: d.is_searchable,
        is_variant_axis: d.is_variant_axis,
        is_required: d.is_required,
        display_mode: d.display_mode,
        update_preview_image: d.update_preview_image,
        use_product_image_for_swatch: d.use_product_image_for_swatch,
        show_in_product_list: d.show_in_product_list,
        sort_order: d.sort_order,
        created_at: d.created_at,
        options: opts
            .into_iter()
            .map(|opt| {
                build_option_view(
                    opt.id,
                    opt.attribute_id,
                    opt.code,
                    opt.label_i18n,
                    opt.swatch_type,
                    opt.swatch_value,
                    &opt.swatch_image_variants,
                    opt.sort_order,
                )
            })
            .collect(),
    })
}

/// Create a new typed attribute definition and enqueue search settings sync when indexed.
pub async fn create_attribute_definition(
    pool: &PgPool,
    input: &CreateAttributeDefinitionInput,
) -> Result<AttributeDefinitionView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let view = create_attribute_definition_tx(&mut tx, input).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(view)
}

/// [`create_attribute_definition`] inside the caller's transaction.
pub(crate) async fn create_attribute_definition_tx(
    tx: &mut Transaction<'_, Postgres>,
    input: &CreateAttributeDefinitionInput,
) -> Result<AttributeDefinitionView, GelyanError> {
    let code = input.code.trim();
    let data_type = input.data_type.trim();
    let display_mode = input
        .display_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("dropdown");
    let mut fields = BTreeMap::new();

    if !is_valid_code(code) {
        fields.insert(
            "code".to_owned(),
            vec!["must match ^[a-z][a-z0-9_]{0,63}$".to_owned()],
        );
    }
    if !ALLOWED_ATTRIBUTE_DATA_TYPES.contains(&data_type) {
        fields.insert(
            "data_type".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_ATTRIBUTE_DATA_TYPES.join(", ")
            )],
        );
    }
    validate_label_i18n(&input.label_i18n, "label_i18n", &mut fields);

    if input.is_variant_axis && data_type != "select" {
        fields.insert(
            "is_variant_axis".to_owned(),
            vec!["only 'select' attributes can be marked as a variant axis".to_owned()],
        );
    }
    if input.is_variant_axis && input.is_translatable {
        fields.insert(
            "is_variant_axis".to_owned(),
            vec!["variant axis attributes cannot be translatable".to_owned()],
        );
    }
    validate_attribute_swatch_settings(
        data_type,
        display_mode,
        input.update_preview_image,
        input.use_product_image_for_swatch,
        input.show_in_product_list,
        &mut fields,
    );
    let is_filterable_in_search = input.is_filterable_in_search.unwrap_or(input.is_filterable);
    let facet_position = input
        .facet_position
        .unwrap_or(input.sort_order.clamp(0, 10_000));
    validate_filter_settings(
        code,
        data_type,
        input.is_filterable,
        is_filterable_in_search,
        facet_position,
        &mut fields,
    );

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid attribute definition".to_owned(),
            fields,
        });
    }

    let row = sqlx::query!(
        r#"
        INSERT INTO attribute_definitions (
            code, label_i18n, data_type, is_translatable,
            is_filterable, is_searchable, is_variant_axis, is_required,
            display_mode, update_preview_image, use_product_image_for_swatch,
            show_in_product_list, sort_order, is_filterable_in_search, facet_position
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
        RETURNING
            id, code, label_i18n, data_type, is_translatable,
            is_filterable, is_filterable_in_search, facet_position, is_searchable, is_variant_axis, is_required,
            display_mode, update_preview_image, use_product_image_for_swatch,
            show_in_product_list, sort_order, created_at
        "#,
        code,
        input.label_i18n,
        data_type,
        input.is_translatable,
        input.is_filterable,
        input.is_searchable,
        input.is_variant_axis,
        input.is_required,
        display_mode,
        input.update_preview_image,
        input.use_product_image_for_swatch,
        input.show_in_product_list,
        input.sort_order,
        is_filterable_in_search,
        facet_position,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| {
        map_unique_err(
            err,
            "attribute_code_already_exists",
            &format!("attribute definition '{code}' already exists"),
        )
    })?;

    if row.is_filterable || row.is_filterable_in_search || row.is_searchable {
        crate::search::enqueue_all_stores_reindex_tx(tx).await?;
    }

    Ok(AttributeDefinitionView {
        id: row.id,
        code: row.code,
        label_i18n: row.label_i18n,
        data_type: row.data_type,
        is_translatable: row.is_translatable,
        is_filterable: row.is_filterable,
        is_filterable_in_search: row.is_filterable_in_search,
        facet_position: row.facet_position,
        is_searchable: row.is_searchable,
        is_variant_axis: row.is_variant_axis,
        is_required: row.is_required,
        display_mode: row.display_mode,
        update_preview_image: row.update_preview_image,
        use_product_image_for_swatch: row.use_product_image_for_swatch,
        show_in_product_list: row.show_in_product_list,
        sort_order: row.sort_order,
        created_at: row.created_at,
        options: Vec::new(),
    })
}

/// Update mutable metadata on an existing attribute definition.
pub async fn update_attribute_definition(
    pool: &PgPool,
    id: Uuid,
    input: &UpdateAttributeDefinitionInput,
) -> Result<AttributeDefinitionView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let existing = sqlx::query!(
        r#"
        SELECT
            id, code, label_i18n, data_type, is_translatable,
            is_filterable, is_filterable_in_search, facet_position, is_searchable,
            is_variant_axis, is_required,
            display_mode, update_preview_image, use_product_image_for_swatch,
            show_in_product_list, sort_order
        FROM attribute_definitions
        WHERE id = $1
        FOR UPDATE
        "#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("attribute definition {id}"),
    })?;

    let mut fields = BTreeMap::new();
    let label_i18n = match &input.label_i18n {
        Some(v) => {
            validate_label_i18n(v, "label_i18n", &mut fields);
            v.clone()
        }
        None => existing.label_i18n,
    };
    let is_filterable = input.is_filterable.unwrap_or(existing.is_filterable);
    let is_filterable_in_search = input
        .is_filterable_in_search
        .unwrap_or(existing.is_filterable_in_search);
    let facet_position = input.facet_position.unwrap_or(existing.facet_position);
    let is_searchable = input.is_searchable.unwrap_or(existing.is_searchable);
    let is_variant_axis = input.is_variant_axis.unwrap_or(existing.is_variant_axis);
    let is_required = input.is_required.unwrap_or(existing.is_required);
    let display_mode = input
        .display_mode
        .as_deref()
        .map(str::trim)
        .unwrap_or(&existing.display_mode)
        .to_owned();
    let update_preview_image = input
        .update_preview_image
        .unwrap_or(existing.update_preview_image);
    let use_product_image_for_swatch = input
        .use_product_image_for_swatch
        .unwrap_or(existing.use_product_image_for_swatch);
    let show_in_product_list = input
        .show_in_product_list
        .unwrap_or(existing.show_in_product_list);
    let sort_order = input.sort_order.unwrap_or(existing.sort_order);

    if is_variant_axis && existing.data_type != "select" {
        fields.insert(
            "is_variant_axis".to_owned(),
            vec!["only 'select' attributes can be marked as a variant axis".to_owned()],
        );
    }
    if is_variant_axis && existing.is_translatable {
        fields.insert(
            "is_variant_axis".to_owned(),
            vec!["variant axis attributes cannot be translatable".to_owned()],
        );
    }
    validate_attribute_swatch_settings(
        &existing.data_type,
        &display_mode,
        update_preview_image,
        use_product_image_for_swatch,
        show_in_product_list,
        &mut fields,
    );
    validate_filter_settings(
        &existing.code,
        &existing.data_type,
        is_filterable,
        is_filterable_in_search,
        facet_position,
        &mut fields,
    );

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid attribute definition update".to_owned(),
            fields,
        });
    }

    if existing.is_variant_axis && !is_variant_axis {
        let axis_usage: i64 = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!" FROM product_variant_axes WHERE attribute_id = $1"#,
            id,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        if axis_usage > 0 {
            return Err(attribute_used_as_variant_axis_err(&format!(
                "attribute '{}' is currently used as a variant axis on {axis_usage} configurable product(s)",
                existing.code
            )));
        }
    }

    let search_flags_changed = is_filterable != existing.is_filterable
        || is_filterable_in_search != existing.is_filterable_in_search
        || facet_position != existing.facet_position
        || is_searchable != existing.is_searchable;

    sqlx::query!(
        r#"
        UPDATE attribute_definitions
        SET label_i18n = $2,
            is_filterable = $3,
            is_searchable = $4,
            is_variant_axis = $5,
            is_required = $6,
            display_mode = $7,
            update_preview_image = $8,
            use_product_image_for_swatch = $9,
            show_in_product_list = $10,
            sort_order = $11,
            is_filterable_in_search = $12,
            facet_position = $13
        WHERE id = $1
        "#,
        id,
        label_i18n,
        is_filterable,
        is_searchable,
        is_variant_axis,
        is_required,
        display_mode,
        update_preview_image,
        use_product_image_for_swatch,
        show_in_product_list,
        sort_order,
        is_filterable_in_search,
        facet_position,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    if search_flags_changed {
        crate::search::enqueue_all_stores_reindex_tx(&mut tx).await?;
    }

    enqueue_attribute_product_refreshes_tx(&mut tx, id).await?;

    tx.commit().await.map_err(db_err)?;
    get_attribute_definition(pool, id).await
}

/// Delete an attribute definition (cascades its options and set links; syncs search settings if indexed).
///
/// Rejected with `409 attribute_in_use` while any product still stores a value for it (in
/// `products.attributes` or `product_translations.attributes_i18n`): deleting it would leave orphan
/// keys that make those products impossible to save (strict validation) and stale in search.
pub async fn delete_attribute_definition(pool: &PgPool, id: Uuid) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let code: String = sqlx::query_scalar!(
        "SELECT code FROM attribute_definitions WHERE id = $1 FOR UPDATE",
        id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("attribute definition {id}"),
    })?;
    let axis_usage: i64 = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!" FROM product_variant_axes WHERE attribute_id = $1"#,
        id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if axis_usage > 0 {
        return Err(attribute_used_as_variant_axis_err(&format!(
            "attribute '{code}' is currently used as a variant axis on {axis_usage} configurable product(s)"
        )));
    }
    let usage: i64 = sqlx::query_scalar!(
        r#"
        SELECT (
            (SELECT COUNT(*) FROM products WHERE attributes ? $1)
          + (SELECT COUNT(DISTINCT product_id) FROM product_translations WHERE attributes_i18n ? $1)
        ) AS "usage!"
        "#,
        code,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if usage > 0 {
        return Err(attribute_in_use_err(&format!(
            "attribute '{code}' still has values on {usage} product(s); clear them before deleting it"
        )));
    }
    let images = sqlx::query!(
        "SELECT id, swatch_value, swatch_image_variants FROM attribute_options WHERE attribute_id = $1 AND swatch_type = 'image' ORDER BY id FOR UPDATE",
        id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    for image in images {
        if let Some(cleanup) = swatch_cleanup(
            id,
            image.id,
            image.swatch_value.as_deref(),
            &image.swatch_image_variants,
        ) {
            cleanup.enqueue(&mut *tx, 0).await?;
        }
    }
    let deleted = sqlx::query!(
        r#"
        DELETE FROM attribute_definitions
        WHERE id = $1
        RETURNING is_filterable, is_filterable_in_search, is_searchable
        "#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let Some(row) = deleted else {
        return Err(GelyanError::NotFound {
            resource: format!("attribute definition {id}"),
        });
    };

    if row.is_filterable || row.is_filterable_in_search || row.is_searchable {
        crate::search::enqueue_all_stores_reindex_tx(&mut tx).await?;
    }

    tx.commit().await.map_err(db_err)?;
    Ok(())
}

// ============================================================================
// Attribute Options CRUD
// ============================================================================

/// Create a normalized option on a `select` or `multiselect` attribute definition.
pub async fn create_attribute_option(
    pool: &PgPool,
    attribute_id: Uuid,
    input: &CreateAttributeOptionInput,
) -> Result<AttributeOptionView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let out = create_attribute_option_tx(&mut tx, attribute_id, input).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(out)
}

/// [`create_attribute_option`] inside the caller's transaction (P1.4d import batches).
pub(crate) async fn create_attribute_option_tx(
    tx: &mut Transaction<'_, Postgres>,
    attribute_id: Uuid,
    input: &CreateAttributeOptionInput,
) -> Result<AttributeOptionView, GelyanError> {
    let attr = sqlx::query!(
        "SELECT data_type FROM attribute_definitions WHERE id = $1",
        attribute_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("attribute definition {attribute_id}"),
    })?;

    let mut fields = BTreeMap::new();
    if attr.data_type != "select" && attr.data_type != "multiselect" {
        fields.insert(
            "attribute_id".to_owned(),
            vec![format!(
                "options are only allowed on 'select' or 'multiselect' attributes (got '{}')",
                attr.data_type
            )],
        );
    }

    let code = input.code.trim();
    if !is_valid_option_code(code) {
        fields.insert(
            "code".to_owned(),
            vec!["must match ^[a-z0-9][a-z0-9_-]{0,63}$".to_owned()],
        );
    }
    validate_label_i18n(&input.label_i18n, "label_i18n", &mut fields);

    let swatch_type = input.swatch_type.trim();
    if !ALLOWED_SWATCH_TYPES.contains(&swatch_type) {
        fields.insert(
            "swatch_type".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_SWATCH_TYPES.join(", ")
            )],
        );
    }
    if swatch_type == "image" && input.swatch_value.is_some() {
        fields.insert(
            "swatch_value".to_owned(),
            vec!["use the swatch image upload endpoint to assign a file".to_owned()],
        );
    }
    let swatch_value = if ALLOWED_SWATCH_TYPES.contains(&swatch_type) {
        match normalize_swatch_option_value(swatch_type, input.swatch_value.as_deref()) {
            Ok(v) => v,
            Err(GelyanError::Validation {
                fields: err_fields, ..
            }) => {
                for (k, v) in err_fields {
                    fields.entry(k).or_default().extend(v);
                }
                None
            }
            Err(err) => return Err(err),
        }
    } else {
        None
    };

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid attribute option".to_owned(),
            fields,
        });
    }

    let row = sqlx::query!(
        r#"
        INSERT INTO attribute_options (
            attribute_id, code, label_i18n, swatch_type, swatch_value, sort_order
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id, attribute_id, code, label_i18n, swatch_type, swatch_value,
                  swatch_image_variants, sort_order
        "#,
        attribute_id,
        code,
        input.label_i18n,
        swatch_type,
        swatch_value,
        input.sort_order,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(|err| {
        map_unique_err(
            err,
            "attribute_option_code_already_exists",
            &format!("option code '{code}' already exists for this attribute"),
        )
    })?;

    Ok(build_option_view(
        row.id,
        row.attribute_id,
        row.code,
        row.label_i18n,
        row.swatch_type,
        row.swatch_value,
        &row.swatch_image_variants,
        row.sort_order,
    ))
}

/// Update an existing attribute option (without media storage cleanup).
pub async fn update_attribute_option(
    pool: &PgPool,
    attribute_id: Uuid,
    option_id: Uuid,
    input: &UpdateAttributeOptionInput,
) -> Result<AttributeOptionView, GelyanError> {
    update_attribute_option_with_storage(pool, None, attribute_id, option_id, input).await
}

/// Update an existing attribute option, cleaning up old swatch image blobs when `swatch_type`
/// changes away from `'image'`.
pub async fn update_attribute_option_with_storage(
    pool: &PgPool,
    storage: Option<&dyn MediaStorage>,
    attribute_id: Uuid,
    option_id: Uuid,
    input: &UpdateAttributeOptionInput,
) -> Result<AttributeOptionView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let existing = sqlx::query!(
        r#"
        SELECT id, attribute_id, code, label_i18n, swatch_type, swatch_value,
               swatch_image_variants, sort_order
        FROM attribute_options
        WHERE id = $1 AND attribute_id = $2
        FOR UPDATE
        "#,
        option_id,
        attribute_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("attribute option {option_id}"),
    })?;

    let mut fields = BTreeMap::new();
    let label_i18n = match &input.label_i18n {
        Some(v) => {
            validate_label_i18n(v, "label_i18n", &mut fields);
            v.clone()
        }
        None => existing.label_i18n,
    };
    let swatch_type = input
        .swatch_type
        .as_deref()
        .map(str::trim)
        .unwrap_or(&existing.swatch_type)
        .to_owned();
    if !ALLOWED_SWATCH_TYPES.contains(&swatch_type.as_str()) {
        fields.insert(
            "swatch_type".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_SWATCH_TYPES.join(", ")
            )],
        );
    }
    if swatch_type == "image" && input.swatch_value.as_ref().is_some_and(Option::is_some) {
        fields.insert(
            "swatch_value".to_owned(),
            vec!["use the swatch image upload endpoint to assign a file".to_owned()],
        );
    }
    let raw_swatch_value = match &input.swatch_value {
        Some(opt) => opt.as_deref(),
        None if swatch_type == existing.swatch_type => existing.swatch_value.as_deref(),
        None => None,
    };
    let swatch_value = if ALLOWED_SWATCH_TYPES.contains(&swatch_type.as_str()) {
        match normalize_swatch_option_value(&swatch_type, raw_swatch_value) {
            Ok(v) => v,
            Err(GelyanError::Validation {
                fields: err_fields, ..
            }) => {
                for (k, v) in err_fields {
                    fields.entry(k).or_default().extend(v);
                }
                None
            }
            Err(err) => return Err(err),
        }
    } else {
        None
    };
    let sort_order = input.sort_order.unwrap_or(existing.sort_order);

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid attribute option update".to_owned(),
            fields,
        });
    }

    let clearing_image =
        existing.swatch_type == "image" && (swatch_type != "image" || swatch_value.is_none());
    let cleanup = if clearing_image {
        swatch_cleanup(
            attribute_id,
            option_id,
            existing.swatch_value.as_deref(),
            &existing.swatch_image_variants,
        )
    } else {
        None
    };
    let next_variants = if clearing_image {
        json!([])
    } else {
        existing.swatch_image_variants
    };
    if let Some(cleanup) = &cleanup {
        cleanup.enqueue(&mut *tx, 0).await?;
    }

    let row = sqlx::query!(
        r#"
        UPDATE attribute_options
        SET label_i18n = $3,
            swatch_type = $4,
            swatch_value = $5,
            swatch_image_variants = $6,
            sort_order = $7
        WHERE id = $1 AND attribute_id = $2
        RETURNING id, attribute_id, code, label_i18n, swatch_type, swatch_value,
                  swatch_image_variants, sort_order
        "#,
        option_id,
        attribute_id,
        label_i18n,
        swatch_type,
        swatch_value,
        next_variants,
        sort_order,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    enqueue_attribute_product_refreshes_tx(&mut tx, attribute_id).await?;
    tx.commit().await.map_err(db_err)?;

    if let (Some(cleanup), Some(store)) = (cleanup, storage)
        && let Err(error) = cleanup.run(pool, store).await
    {
        tracing::warn!(%error, "swatch cleanup will retry in the worker");
    }

    Ok(build_option_view(
        row.id,
        row.attribute_id,
        row.code,
        row.label_i18n,
        row.swatch_type,
        row.swatch_value,
        &row.swatch_image_variants,
        row.sort_order,
    ))
}

/// Upload a visual swatch image for an attribute option: crops 1:1 square, encodes deterministic
/// 64×64 & 128×128 WebP + AVIF variants, persists them in `storage`, and updates the option row.
pub async fn upload_attribute_option_swatch_image(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    attribute_id: Uuid,
    option_id: Uuid,
    raw_bytes: Vec<u8>,
) -> Result<AttributeOptionView, GelyanError> {
    let encoded = process_swatch_image_set_off_runtime(raw_bytes).await?;
    let version = Uuid::now_v7();
    let primary_key = format!("swatches/{attribute_id}/{option_id}/{version}.webp");
    let staged =
        MediaCleanup {
            primary: primary_key.clone(),
            keys: std::iter::once(primary_key.clone())
                .chain(encoded.variants.iter().map(|variant| {
                    variant_storage_key(&primary_key, variant.width, variant.format)
                }))
                .collect(),
        };
    // Persist recovery before writing blobs, including cancellation or an ambiguous SQL commit.
    staged.enqueue(pool, 60).await?;
    let mut written_keys: Vec<String> = Vec::with_capacity(1 + encoded.variants.len());
    let mut stored_variants: Vec<StoredMediaVariant> = Vec::with_capacity(4);

    let put_res: Result<(), GelyanError> = async {
        storage
            .put(&primary_key, encoded.main.bytes, encoded.main.mime_type)
            .await?;
        written_keys.push(primary_key.clone());
        stored_variants.push(StoredMediaVariant {
            format: "webp".to_owned(),
            width: 128,
            height: 128,
            storage_key: primary_key.clone(),
        });
        for variant in encoded.variants {
            let key = variant_storage_key(&primary_key, variant.width, variant.format);
            let w = i32::try_from(variant.width).map_err(|_| GelyanError::Internal {
                message: "swatch image dimension overflow".to_owned(),
            })?;
            let h = i32::try_from(variant.height).map_err(|_| GelyanError::Internal {
                message: "swatch image dimension overflow".to_owned(),
            })?;
            storage.put(&key, variant.bytes, variant.mime_type).await?;
            written_keys.push(key.clone());
            stored_variants.push(StoredMediaVariant {
                format: variant.format.to_owned(),
                width: w,
                height: h,
                storage_key: key,
            });
        }
        Ok(())
    }
    .await;

    if let Err(err) = put_res {
        delete_blobs(storage, &written_keys).await;
        return Err(err);
    }

    let variants_json =
        serde_json::to_value(&stored_variants).map_err(|err| GelyanError::Internal {
            message: format!("failed to serialize swatch image variants: {err}"),
        })?;

    let mut tx = pool.begin().await.map_err(db_err)?;
    let previous = sqlx::query!(
        "SELECT swatch_type, swatch_value, swatch_image_variants FROM attribute_options WHERE id = $1 AND attribute_id = $2 FOR UPDATE",
        option_id,
        attribute_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound { resource: format!("attribute option {option_id}") })?;
    let cleanup = if previous.swatch_type == "image" {
        swatch_cleanup(
            attribute_id,
            option_id,
            previous.swatch_value.as_deref(),
            &previous.swatch_image_variants,
        )
    } else {
        None
    };
    if let Some(cleanup) = &cleanup {
        cleanup.enqueue(&mut *tx, 0).await?;
    }
    let row = sqlx::query!(
        r#"
        UPDATE attribute_options
        SET swatch_type = 'image',
            swatch_value = $3,
            swatch_image_variants = $4
        WHERE id = $1 AND attribute_id = $2
        RETURNING id, attribute_id, code, label_i18n, swatch_type, swatch_value,
                  swatch_image_variants, sort_order
        "#,
        option_id,
        attribute_id,
        primary_key,
        variants_json,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    enqueue_attribute_product_refreshes_tx(&mut tx, attribute_id).await?;
    tx.commit().await.map_err(db_err)?;
    if let Some(cleanup) = cleanup
        && let Err(error) = cleanup.run(pool, storage).await
    {
        tracing::warn!(%error, "swatch cleanup will retry in the worker");
    }

    Ok(build_option_view(
        row.id,
        row.attribute_id,
        row.code,
        row.label_i18n,
        row.swatch_type,
        row.swatch_value,
        &row.swatch_image_variants,
        row.sort_order,
    ))
}

/// Remove the uploaded swatch image from an attribute option, resetting `swatch_type = 'text'`,
/// clearing `swatch_value` & `swatch_image_variants`, and deleting stored blobs after commit.
pub async fn delete_attribute_option_swatch_image(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    attribute_id: Uuid,
    option_id: Uuid,
) -> Result<AttributeOptionView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let existing = sqlx::query!(
        r#"
        SELECT id, attribute_id, code, label_i18n, swatch_type, swatch_value, swatch_image_variants, sort_order
        FROM attribute_options
        WHERE id = $1 AND attribute_id = $2
        FOR UPDATE
        "#,
        option_id,
        attribute_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("attribute option {option_id}"),
    })?;

    if existing.swatch_type != "image" {
        return Ok(build_option_view(
            existing.id,
            existing.attribute_id,
            existing.code,
            existing.label_i18n,
            existing.swatch_type,
            existing.swatch_value,
            &existing.swatch_image_variants,
            existing.sort_order,
        ));
    }
    let cleanup = swatch_cleanup(
        attribute_id,
        option_id,
        existing.swatch_value.as_deref(),
        &existing.swatch_image_variants,
    );
    if let Some(cleanup) = &cleanup {
        cleanup.enqueue(&mut *tx, 0).await?;
    }
    let row = sqlx::query!(
        r#"
        UPDATE attribute_options
        SET swatch_type = 'text',
            swatch_value = NULL,
            swatch_image_variants = '[]'::jsonb
        WHERE id = $1 AND attribute_id = $2
        RETURNING id, attribute_id, code, label_i18n, swatch_type, swatch_value,
                  swatch_image_variants, sort_order
        "#,
        option_id,
        attribute_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    enqueue_attribute_product_refreshes_tx(&mut tx, attribute_id).await?;
    tx.commit().await.map_err(db_err)?;

    if let Some(cleanup) = cleanup
        && let Err(error) = cleanup.run(pool, storage).await
    {
        tracing::warn!(%error, "swatch cleanup will retry in the worker");
    }

    Ok(build_option_view(
        row.id,
        row.attribute_id,
        row.code,
        row.label_i18n,
        row.swatch_type,
        row.swatch_value,
        &row.swatch_image_variants,
        row.sort_order,
    ))
}

/// Delete an attribute option (without media storage cleanup).
pub async fn delete_attribute_option(
    pool: &PgPool,
    attribute_id: Uuid,
    option_id: Uuid,
) -> Result<(), GelyanError> {
    delete_attribute_option_with_storage(pool, None, attribute_id, option_id).await
}

/// Delete an attribute option and clean up its swatch image blobs after commit.
///
/// Rejected with `409 attribute_in_use` while any product still selects this option code
/// (`select` value or `multiselect` element, global or translatable).
pub async fn delete_attribute_option_with_storage(
    pool: &PgPool,
    storage: Option<&dyn MediaStorage>,
    attribute_id: Uuid,
    option_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let row = sqlx::query!(
        r#"
        SELECT ad.code AS attr_code, ao.code AS opt_code,
               ao.swatch_type, ao.swatch_value, ao.swatch_image_variants
        FROM attribute_options ao
        JOIN attribute_definitions ad ON ad.id = ao.attribute_id
        WHERE ao.id = $1 AND ao.attribute_id = $2
        FOR UPDATE OF ao
        "#,
        option_id,
        attribute_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("attribute option {option_id}"),
    })?;

    let used_by_variants = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM products p
            JOIN product_variant_axes pva ON pva.product_id = p.parent_id AND pva.attribute_id = $1
            WHERE p.status = 'active' AND p.attributes ->> $2::text = $3
        ) AS "used!"
        "#,
        attribute_id,
        row.attr_code,
        row.opt_code,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if used_by_variants {
        return Err(attribute_used_as_variant_axis_err(
            "the option is selected on an active variant",
        ));
    }

    let usage: i64 = sqlx::query_scalar!(
        r#"
        SELECT (
            (SELECT COUNT(*) FROM products
              WHERE attributes -> $1 = to_jsonb($2::text)
                 OR attributes -> $1 @> jsonb_build_array($2::text))
          + (SELECT COUNT(DISTINCT product_id) FROM product_translations
              WHERE attributes_i18n -> $1 = to_jsonb($2::text)
                 OR attributes_i18n -> $1 @> jsonb_build_array($2::text))
        ) AS "usage!"
        "#,
        row.attr_code,
        row.opt_code,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if usage > 0 {
        return Err(attribute_in_use_err(&format!(
            "option '{}' of attribute '{}' is still selected on {usage} product(s)",
            row.opt_code, row.attr_code
        )));
    }

    let cleanup = if row.swatch_type == "image" {
        swatch_cleanup(
            attribute_id,
            option_id,
            row.swatch_value.as_deref(),
            &row.swatch_image_variants,
        )
    } else {
        None
    };
    if let Some(cleanup) = &cleanup {
        cleanup.enqueue(&mut *tx, 0).await?;
    }

    sqlx::query!(
        "DELETE FROM attribute_options WHERE id = $1 AND attribute_id = $2",
        option_id,
        attribute_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    enqueue_attribute_product_refreshes_tx(&mut tx, attribute_id).await?;
    tx.commit().await.map_err(db_err)?;

    if let (Some(cleanup), Some(store)) = (cleanup, storage)
        && let Err(error) = cleanup.run(pool, store).await
    {
        tracing::warn!(%error, "swatch cleanup will retry in the worker");
    }
    Ok(())
}

fn attribute_in_use_err(message: &str) -> GelyanError {
    GelyanError::Conflict {
        code: "attribute_in_use".to_owned(),
        message: message.to_owned(),
    }
}

// ============================================================================
// Attribute Sets CRUD
// ============================================================================

/// List all attribute sets with their ordered attribute definitions.
pub async fn list_attribute_sets(pool: &PgPool) -> Result<Vec<AttributeSetView>, GelyanError> {
    let sets = sqlx::query!(
        "SELECT id, code, name, created_at FROM attribute_sets ORDER BY name ASC, code ASC"
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let defs_by_id: BTreeMap<Uuid, AttributeDefinitionView> = list_attribute_definitions(pool)
        .await?
        .into_iter()
        .map(|d| (d.id, d))
        .collect();

    let links = sqlx::query!(
        r#"
        SELECT attribute_set_id, attribute_id, group_name, sort_order
        FROM attribute_set_items
        ORDER BY group_name ASC, sort_order ASC, attribute_id ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut items_by_set: BTreeMap<Uuid, Vec<AttributeSetItemView>> = BTreeMap::new();
    for link in links {
        if let Some(attr) = defs_by_id.get(&link.attribute_id) {
            items_by_set
                .entry(link.attribute_set_id)
                .or_default()
                .push(AttributeSetItemView {
                    attribute_id: link.attribute_id,
                    attribute_code: attr.code.clone(),
                    group_name: link.group_name,
                    sort_order: link.sort_order,
                    attribute: attr.clone(),
                });
        }
    }

    Ok(sets
        .into_iter()
        .map(|s| AttributeSetView {
            items: items_by_set.remove(&s.id).unwrap_or_default(),
            id: s.id,
            code: s.code,
            name: s.name,
            created_at: s.created_at,
        })
        .collect())
}

/// Fetch a single attribute set by UUID with its ordered attribute definitions.
pub async fn get_attribute_set(pool: &PgPool, id: Uuid) -> Result<AttributeSetView, GelyanError> {
    let set_row = sqlx::query!(
        "SELECT id, code, name, created_at FROM attribute_sets WHERE id = $1",
        id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("attribute set {id}"),
    })?;

    let defs = load_attribute_definitions_for_set_pool(pool, id).await?;
    Ok(AttributeSetView {
        id: set_row.id,
        code: set_row.code,
        name: set_row.name,
        created_at: set_row.created_at,
        items: defs,
    })
}

async fn load_attribute_definitions_for_set_pool(
    pool: &PgPool,
    set_id: Uuid,
) -> Result<Vec<AttributeSetItemView>, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let res = load_attribute_definitions_for_set_tx(&mut tx, set_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(res)
}

pub(crate) async fn load_attribute_definitions_for_set_tx(
    tx: &mut Transaction<'_, Postgres>,
    set_id: Uuid,
) -> Result<Vec<AttributeSetItemView>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            asi.group_name,
            asi.sort_order AS item_sort_order,
            ad.id,
            ad.code,
            ad.label_i18n,
            ad.data_type,
            ad.is_translatable,
            ad.is_filterable,
            ad.is_filterable_in_search,
            ad.facet_position,
            ad.is_searchable,
            ad.is_variant_axis,
            ad.is_required,
            ad.display_mode,
            ad.update_preview_image,
            ad.use_product_image_for_swatch,
            ad.show_in_product_list,
            ad.sort_order,
            ad.created_at
        FROM attribute_set_items asi
        JOIN attribute_definitions ad ON ad.id = asi.attribute_id
        WHERE asi.attribute_set_id = $1
        ORDER BY asi.group_name ASC, asi.sort_order ASC, ad.code ASC
        "#,
        set_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let attr_ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let opts = if attr_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query!(
            r#"
            SELECT id, attribute_id, code, label_i18n, swatch_type, swatch_value,
                   swatch_image_variants, sort_order
            FROM attribute_options
            WHERE attribute_id = ANY($1)
            ORDER BY sort_order ASC, code ASC
            "#,
            &attr_ids,
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(db_err)?
    };

    let mut options_by_attr: BTreeMap<Uuid, Vec<AttributeOptionView>> = BTreeMap::new();
    for opt in opts {
        options_by_attr
            .entry(opt.attribute_id)
            .or_default()
            .push(build_option_view(
                opt.id,
                opt.attribute_id,
                opt.code,
                opt.label_i18n,
                opt.swatch_type,
                opt.swatch_value,
                &opt.swatch_image_variants,
                opt.sort_order,
            ));
    }

    Ok(rows
        .into_iter()
        .map(|r| {
            let attribute = AttributeDefinitionView {
                options: options_by_attr.remove(&r.id).unwrap_or_default(),
                id: r.id,
                code: r.code.clone(),
                label_i18n: r.label_i18n,
                data_type: r.data_type,
                is_translatable: r.is_translatable,
                is_filterable: r.is_filterable,
                is_filterable_in_search: r.is_filterable_in_search,
                facet_position: r.facet_position,
                is_searchable: r.is_searchable,
                is_variant_axis: r.is_variant_axis,
                is_required: r.is_required,
                display_mode: r.display_mode,
                update_preview_image: r.update_preview_image,
                use_product_image_for_swatch: r.use_product_image_for_swatch,
                show_in_product_list: r.show_in_product_list,
                sort_order: r.sort_order,
                created_at: r.created_at,
            };
            AttributeSetItemView {
                attribute_id: r.id,
                attribute_code: r.code,
                group_name: r.group_name,
                sort_order: r.item_sort_order,
                attribute,
            }
        })
        .collect())
}

/// Create a new attribute set and assign its attributes.
pub async fn create_attribute_set(
    pool: &PgPool,
    input: &CreateAttributeSetInput,
) -> Result<AttributeSetView, GelyanError> {
    let code = input.code.trim();
    let name = input.name.trim();
    let mut fields = BTreeMap::new();

    if !is_valid_code(code) {
        fields.insert(
            "code".to_owned(),
            vec!["must match ^[a-z][a-z0-9_]{0,63}$".to_owned()],
        );
    }
    if name.is_empty() {
        fields.insert("name".to_owned(), vec!["must not be empty".to_owned()]);
    }
    validate_set_items(&input.items, &mut fields);

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid attribute set".to_owned(),
            fields,
        });
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    let set_id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO attribute_sets (code, name)
        VALUES ($1, $2)
        RETURNING id
        "#,
        code,
        name,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| {
        map_unique_err(
            err,
            "attribute_set_code_already_exists",
            &format!("attribute set '{code}' already exists"),
        )
    })?;

    replace_attribute_set_items_tx(&mut tx, set_id, &input.items).await?;
    tx.commit().await.map_err(db_err)?;

    get_attribute_set(pool, set_id).await
}

/// Update an attribute set's name and/or assigned attribute list.
pub async fn update_attribute_set(
    pool: &PgPool,
    id: Uuid,
    input: &UpdateAttributeSetInput,
) -> Result<AttributeSetView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    update_attribute_set_tx(&mut tx, id, input).await?;
    tx.commit().await.map_err(db_err)?;
    get_attribute_set(pool, id).await
}

/// [`update_attribute_set`] inside the caller's transaction.
pub(crate) async fn update_attribute_set_tx(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    input: &UpdateAttributeSetInput,
) -> Result<(), GelyanError> {
    let mut fields = BTreeMap::new();
    if let Some(ref name) = input.name
        && name.trim().is_empty()
    {
        fields.insert("name".to_owned(), vec!["must not be empty".to_owned()]);
    }
    if let Some(ref items) = input.items {
        validate_set_items(items, &mut fields);
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid attribute set update".to_owned(),
            fields,
        });
    }

    let exists: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM attribute_sets WHERE id = $1) AS "exists!""#,
        id,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if !exists {
        return Err(GelyanError::NotFound {
            resource: format!("attribute set {id}"),
        });
    }

    if let Some(ref name) = input.name {
        sqlx::query!(
            "UPDATE attribute_sets SET name = $2 WHERE id = $1",
            id,
            name.trim(),
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    if let Some(ref items) = input.items {
        // Removing an attribute from a set is refused while products of this set still store a
        // value for it (they would fail strict validation on their next save).
        let kept: Vec<Uuid> = items.iter().map(|i| i.attribute_id).collect();
        let still_used: Vec<String> = sqlx::query_scalar!(
            r#"
            SELECT ad.code
            FROM attribute_set_items asi
            JOIN attribute_definitions ad ON ad.id = asi.attribute_id
            WHERE asi.attribute_set_id = $1
              AND NOT (asi.attribute_id = ANY($2::uuid[]))
              AND (
                  EXISTS(SELECT 1 FROM products p
                         WHERE p.attribute_set_id = $1 AND p.attributes ? ad.code)
               OR EXISTS(SELECT 1 FROM product_translations pt
                         JOIN products p ON p.id = pt.product_id
                         WHERE p.attribute_set_id = $1 AND pt.attributes_i18n ? ad.code)
               OR EXISTS(SELECT 1 FROM product_variant_axes pva
                         WHERE pva.attribute_set_id = $1 AND pva.attribute_id = ad.id)
              )
            ORDER BY ad.code
            "#,
            id,
            &kept,
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(db_err)?;
        if !still_used.is_empty() {
            return Err(attribute_in_use_err(&format!(
                "cannot remove attribute(s) {} from this set: products of this set still store values for them",
                still_used.join(", ")
            )));
        }
        replace_attribute_set_items_tx(tx, id, items).await?;
    }

    Ok(())
}

/// Delete an attribute set (rejected with `409` if referenced by any product).
pub async fn delete_attribute_set(pool: &PgPool, id: Uuid) -> Result<(), GelyanError> {
    let res = sqlx::query!("DELETE FROM attribute_sets WHERE id = $1", id)
        .execute(pool)
        .await;

    match res {
        Ok(done) if done.rows_affected() == 0 => Err(GelyanError::NotFound {
            resource: format!("attribute set {id}"),
        }),
        Ok(_) => Ok(()),
        Err(sqlx::Error::Database(ref db_info)) if db_info.code().as_deref() == Some("23503") => {
            Err(GelyanError::Conflict {
                code: "attribute_set_in_use".to_owned(),
                message: "cannot delete an attribute set still assigned to products".to_owned(),
            })
        }
        Err(err) => Err(db_err(err)),
    }
}

fn validate_set_items(items: &[AttributeSetItemInput], fields: &mut BTreeMap<String, Vec<String>>) {
    let mut seen = BTreeSet::new();
    for item in items {
        if !seen.insert(item.attribute_id) {
            fields
                .entry("items".to_owned())
                .or_default()
                .push(format!("duplicate attribute_id {}", item.attribute_id));
        }
        if item.group_name.trim().is_empty() {
            fields
                .entry("items".to_owned())
                .or_default()
                .push("group_name must not be empty".to_owned());
        }
    }
}

async fn replace_attribute_set_items_tx(
    tx: &mut Transaction<'_, Postgres>,
    set_id: Uuid,
    items: &[AttributeSetItemInput],
) -> Result<(), GelyanError> {
    let keep: Vec<Uuid> = items.iter().map(|item| item.attribute_id).collect();
    sqlx::query!(
        "DELETE FROM attribute_set_items WHERE attribute_set_id = $1 AND NOT (attribute_id = ANY($2))",
        set_id,
        &keep,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    for item in items {
        let res = sqlx::query!(
            r#"
            INSERT INTO attribute_set_items (attribute_set_id, attribute_id, group_name, sort_order)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (attribute_set_id, attribute_id) DO UPDATE
            SET group_name = EXCLUDED.group_name, sort_order = EXCLUDED.sort_order
            "#,
            set_id,
            item.attribute_id,
            item.group_name.trim(),
            item.sort_order,
        )
        .execute(&mut **tx)
        .await;

        if let Err(err) = res {
            if let sqlx::Error::Database(ref db_info) = err
                && db_info.code().as_deref() == Some("23503")
            {
                let mut fields = BTreeMap::new();
                fields.insert(
                    "items".to_owned(),
                    vec![format!("unknown attribute_id {}", item.attribute_id)],
                );
                return Err(GelyanError::Validation {
                    code: "validation_failed".to_owned(),
                    message: "attribute set references unknown attribute definition".to_owned(),
                    fields,
                });
            }
            return Err(db_err(err));
        }
    }
    Ok(())
}

// ============================================================================
// Strict Rust Validation of `products.attributes` & `product_translations.attributes_i18n`
// ============================================================================

/// Strictly validate a product's global `attributes` or store-localized `attributes_i18n` JSONB
/// object against the typed definitions registered in its `attribute_set`.
///
/// Rules:
/// - `payload` MUST be a JSON object.
/// - Every key MUST belong to `set_items` AND match `expect_translatable` (no translatable key
///   in global `products.attributes`, no global key in `product_translations.attributes_i18n`).
/// - Every non-null value MUST strictly match its declared `data_type` (decimals strictly as
///   decimal strings, never JSON floats; `select`/`multiselect` codes strictly verified against
///   `attribute_options`; `date` verified as `YYYY-MM-DD`).
/// - When `enforce_required` is `true` (e.g. product `status == 'active'`), every attribute in
///   the set matching `expect_translatable` with `is_required == true` MUST be present and non-null.
pub fn validate_product_attributes(
    set_items: &[AttributeSetItemView],
    payload: &serde_json::Value,
    expect_translatable: bool,
    enforce_required: bool,
    field_prefix: &str,
) -> Result<(), GelyanError> {
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let Some(obj) = payload.as_object() else {
        fields.insert(
            field_prefix.to_owned(),
            vec!["must be a JSON object".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "invalid_product_attributes".to_owned(),
            message: format!("{field_prefix} must be a JSON object"),
            fields,
        });
    };

    let defs_by_code: BTreeMap<&str, &AttributeDefinitionView> = set_items
        .iter()
        .map(|item| (item.attribute.code.as_str(), &item.attribute))
        .collect();

    for (key, value) in obj {
        let full_key = format!("{field_prefix}.{key}");
        let Some(def) = defs_by_code.get(key.as_str()) else {
            fields.insert(
                full_key,
                vec![format!(
                    "attribute '{key}' is not part of the product's attribute set"
                )],
            );
            continue;
        };

        if def.is_translatable != expect_translatable {
            let expected_bucket = if def.is_translatable {
                "product_translations.attributes_i18n"
            } else {
                "products.attributes"
            };
            fields.insert(
                full_key,
                vec![format!(
                    "attribute '{key}' must be stored in {expected_bucket}"
                )],
            );
            continue;
        }

        if value.is_null() {
            if enforce_required && def.is_required {
                fields.insert(
                    full_key,
                    vec![format!("required attribute '{key}' cannot be null")],
                );
            }
            continue;
        }

        validate_single_attribute_value(def, value, &full_key, &mut fields);
    }

    if enforce_required {
        for item in set_items {
            let def = &item.attribute;
            if def.is_translatable == expect_translatable && def.is_required {
                let missing = match obj.get(&def.code) {
                    None | Some(serde_json::Value::Null) => true,
                    Some(serde_json::Value::String(s)) if s.trim().is_empty() => true,
                    Some(serde_json::Value::Array(arr)) if arr.is_empty() => true,
                    _ => false,
                };
                if missing {
                    fields
                        .entry(format!("{field_prefix}.{}", def.code))
                        .or_default()
                        .push(format!("required attribute '{}' is missing", def.code));
                }
            }
        }
    }

    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "invalid_product_attributes".to_owned(),
            message: format!("product attribute validation failed for {field_prefix}"),
            fields,
        });
    }

    Ok(())
}

fn validate_single_attribute_value(
    def: &AttributeDefinitionView,
    value: &serde_json::Value,
    full_key: &str,
    fields: &mut BTreeMap<String, Vec<String>>,
) {
    match def.data_type.as_str() {
        "text" => {
            if !value.is_string() {
                fields.insert(full_key.to_owned(), vec!["must be a string".to_owned()]);
            }
        }
        "integer" => {
            let is_int = value.as_i64().is_some()
                && !value.is_string()
                && !value.is_boolean()
                && !value.to_string().contains('.');
            if !is_int {
                fields.insert(full_key.to_owned(), vec!["must be an integer".to_owned()]);
            }
        }
        "decimal" => match value.as_str() {
            Some(s) if Decimal::from_str(s.trim()).is_ok() => {}
            _ => {
                fields.insert(
                    full_key.to_owned(),
                    vec!["must be a decimal string (e.g. \"12.50\")".to_owned()],
                );
            }
        },
        "boolean" => {
            if !value.is_boolean() {
                fields.insert(full_key.to_owned(), vec!["must be a boolean".to_owned()]);
            }
        }
        "select" => {
            let valid_codes: BTreeSet<&str> = def.options.iter().map(|o| o.code.as_str()).collect();
            match value.as_str() {
                Some(code) if valid_codes.contains(code) => {}
                Some(code) => {
                    fields.insert(
                        full_key.to_owned(),
                        vec![format!(
                            "unknown option code '{code}' for attribute '{}'",
                            def.code
                        )],
                    );
                }
                None => {
                    fields.insert(
                        full_key.to_owned(),
                        vec!["must be an option code string".to_owned()],
                    );
                }
            }
        }
        "multiselect" => {
            let valid_codes: BTreeSet<&str> = def.options.iter().map(|o| o.code.as_str()).collect();
            let Some(arr) = value.as_array() else {
                fields.insert(
                    full_key.to_owned(),
                    vec!["must be an array of option code strings".to_owned()],
                );
                return;
            };
            let mut seen = BTreeSet::new();
            for elem in arr {
                match elem.as_str() {
                    Some(code) if valid_codes.contains(code) => {
                        if !seen.insert(code) {
                            fields
                                .entry(full_key.to_owned())
                                .or_default()
                                .push(format!("duplicate option code '{code}'"));
                        }
                    }
                    Some(code) => {
                        fields.entry(full_key.to_owned()).or_default().push(format!(
                            "unknown option code '{code}' for attribute '{}'",
                            def.code
                        ));
                    }
                    None => {
                        fields
                            .entry(full_key.to_owned())
                            .or_default()
                            .push("every element must be an option code string".to_owned());
                    }
                }
            }
        }
        "date" => {
            let format = time::macros::format_description!("[year]-[month]-[day]");
            match value.as_str() {
                Some(s) if Date::parse(s.trim(), format).is_ok() => {}
                _ => {
                    fields.insert(
                        full_key.to_owned(),
                        vec!["must be an ISO date string YYYY-MM-DD".to_owned()],
                    );
                }
            }
        }
        other => {
            fields.insert(
                full_key.to_owned(),
                vec![format!("unsupported attribute data_type '{other}'")],
            );
        }
    }
}

fn map_unique_err(err: sqlx::Error, code: &str, message: &str) -> GelyanError {
    if let sqlx::Error::Database(ref db_info) = err
        && db_info.code().as_deref() == Some("23505")
    {
        return GelyanError::Conflict {
            code: code.to_owned(),
            message: message.to_owned(),
        };
    }
    db_err(err)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "attribute registry database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_set_items() -> Vec<AttributeSetItemView> {
        let now = OffsetDateTime::now_utc();
        let color_id = Uuid::now_v7();
        let weight_dec_id = Uuid::now_v7();
        let care_id = Uuid::now_v7();
        let tags_id = Uuid::now_v7();
        let release_id = Uuid::now_v7();
        let count_id = Uuid::now_v7();
        let bio_id = Uuid::now_v7();

        let make_item = |def: AttributeDefinitionView| AttributeSetItemView {
            attribute_id: def.id,
            attribute_code: def.code.clone(),
            group_name: "general".to_owned(),
            sort_order: 0,
            attribute: def,
        };

        vec![
            make_item(AttributeDefinitionView {
                id: color_id,
                code: "color".to_owned(),
                label_i18n: json!({"fr": "Couleur"}),
                data_type: "select".to_owned(),
                is_translatable: false,
                is_filterable: true,
                is_filterable_in_search: true,
                facet_position: 0,
                is_searchable: true,
                is_variant_axis: true,
                is_required: true,
                display_mode: "visual_swatch".to_owned(),
                update_preview_image: false,
                use_product_image_for_swatch: false,
                show_in_product_list: false,
                sort_order: 1,
                created_at: now,
                options: vec![
                    AttributeOptionView {
                        id: Uuid::now_v7(),
                        attribute_id: color_id,
                        code: "noir".to_owned(),
                        label_i18n: json!({"fr": "Noir"}),
                        swatch_type: "color".to_owned(),
                        swatch_value: Some("#111111".to_owned()),
                        swatch_image_url: None,
                        swatch_image_variants: Vec::new(),
                        sort_order: 1,
                    },
                    AttributeOptionView {
                        id: Uuid::now_v7(),
                        attribute_id: color_id,
                        code: "ecru".to_owned(),
                        label_i18n: json!({"fr": "Écru"}),
                        swatch_type: "color".to_owned(),
                        swatch_value: Some("#F5F0E6".to_owned()),
                        swatch_image_url: None,
                        swatch_image_variants: Vec::new(),
                        sort_order: 2,
                    },
                ],
            }),
            make_item(AttributeDefinitionView {
                id: weight_dec_id,
                code: "gsm".to_owned(),
                label_i18n: json!({"fr": "Grammage"}),
                data_type: "decimal".to_owned(),
                is_translatable: false,
                is_filterable: false,
                is_filterable_in_search: false,
                facet_position: 0,
                is_searchable: false,
                is_variant_axis: false,
                is_required: false,
                display_mode: "dropdown".to_owned(),
                update_preview_image: false,
                use_product_image_for_swatch: false,
                show_in_product_list: false,
                sort_order: 2,
                created_at: now,
                options: vec![],
            }),
            make_item(AttributeDefinitionView {
                id: tags_id,
                code: "labels".to_owned(),
                label_i18n: json!({"fr": "Labels"}),
                data_type: "multiselect".to_owned(),
                is_translatable: false,
                is_filterable: true,
                is_filterable_in_search: true,
                facet_position: 0,
                is_searchable: false,
                is_variant_axis: false,
                is_required: false,
                display_mode: "dropdown".to_owned(),
                update_preview_image: false,
                use_product_image_for_swatch: false,
                show_in_product_list: false,
                sort_order: 3,
                created_at: now,
                options: vec![AttributeOptionView {
                    id: Uuid::now_v7(),
                    attribute_id: tags_id,
                    code: "gots".to_owned(),
                    label_i18n: json!({"fr": "GOTS"}),
                    swatch_type: "text".to_owned(),
                    swatch_value: None,
                    swatch_image_url: None,
                    swatch_image_variants: Vec::new(),
                    sort_order: 1,
                }],
            }),
            make_item(AttributeDefinitionView {
                id: release_id,
                code: "release_date".to_owned(),
                label_i18n: json!({"fr": "Date de sortie"}),
                data_type: "date".to_owned(),
                is_translatable: false,
                is_filterable: false,
                is_filterable_in_search: false,
                facet_position: 0,
                is_searchable: false,
                is_variant_axis: false,
                is_required: false,
                display_mode: "dropdown".to_owned(),
                update_preview_image: false,
                use_product_image_for_swatch: false,
                show_in_product_list: false,
                sort_order: 4,
                created_at: now,
                options: vec![],
            }),
            make_item(AttributeDefinitionView {
                id: count_id,
                code: "pages".to_owned(),
                label_i18n: json!({"fr": "Pages"}),
                data_type: "integer".to_owned(),
                is_translatable: false,
                is_filterable: false,
                is_filterable_in_search: false,
                facet_position: 0,
                is_searchable: false,
                is_variant_axis: false,
                is_required: false,
                display_mode: "dropdown".to_owned(),
                update_preview_image: false,
                use_product_image_for_swatch: false,
                show_in_product_list: false,
                sort_order: 5,
                created_at: now,
                options: vec![],
            }),
            make_item(AttributeDefinitionView {
                id: bio_id,
                code: "organic".to_owned(),
                label_i18n: json!({"fr": "Bio"}),
                data_type: "boolean".to_owned(),
                is_translatable: false,
                is_filterable: true,
                is_filterable_in_search: true,
                facet_position: 0,
                is_searchable: false,
                is_variant_axis: false,
                is_required: false,
                display_mode: "dropdown".to_owned(),
                update_preview_image: false,
                use_product_image_for_swatch: false,
                show_in_product_list: false,
                sort_order: 6,
                created_at: now,
                options: vec![],
            }),
            make_item(AttributeDefinitionView {
                id: care_id,
                code: "care".to_owned(),
                label_i18n: json!({"fr": "Entretien"}),
                data_type: "text".to_owned(),
                is_translatable: true,
                is_filterable: false,
                is_filterable_in_search: false,
                facet_position: 0,
                is_searchable: true,
                is_variant_axis: false,
                is_required: true,
                display_mode: "dropdown".to_owned(),
                update_preview_image: false,
                use_product_image_for_swatch: false,
                show_in_product_list: false,
                sort_order: 7,
                created_at: now,
                options: vec![],
            }),
        ]
    }

    #[test]
    fn validates_global_and_translatable_attributes_strictly() {
        let items = sample_set_items();

        // Valid global attributes
        let ok_global = json!({
            "color": "noir",
            "gsm": "420.50",
            "labels": ["gots"],
            "release_date": "2026-06-01",
            "pages": 120,
            "organic": true
        });
        assert!(validate_product_attributes(&items, &ok_global, false, true, "attributes").is_ok());

        // Valid translatable attributes
        let ok_i18n = json!({ "care": "Lavage à 30°C" });
        assert!(
            validate_product_attributes(&items, &ok_i18n, true, true, "attributes_i18n").is_ok()
        );

        // Translatable attribute in global bucket -> rejected
        let wrong_bucket = json!({ "color": "noir", "care": "wrong place" });
        assert!(
            validate_product_attributes(&items, &wrong_bucket, false, true, "attributes").is_err()
        );

        // Float decimal -> rejected (must be string)
        let mut float_map = serde_json::Map::new();
        float_map.insert("color".to_owned(), json!("noir"));
        let float_val: serde_json::Value = serde_json::from_str("420.5").expect("json float");
        float_map.insert("gsm".to_owned(), float_val);
        let float_dec = serde_json::Value::Object(float_map);
        assert!(
            validate_product_attributes(&items, &float_dec, false, true, "attributes").is_err()
        );

        // Unknown select option -> rejected
        let bad_option = json!({ "color": "magenta" });
        assert!(
            validate_product_attributes(&items, &bad_option, false, true, "attributes").is_err()
        );

        // Missing required attribute on active -> rejected, on draft -> allowed
        let empty = json!({});
        assert!(validate_product_attributes(&items, &empty, false, true, "attributes").is_err());
        assert!(validate_product_attributes(&items, &empty, false, false, "attributes").is_ok());
    }
}
