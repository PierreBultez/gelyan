//! Asynchronous catalog search indexing (`async_jobs` worker handlers + `gelyan-cli search reindex`)
//! backed by [`gelyan_ext::SearchEngine`] (**Meilisearch Community Edition** in runtime,
//! [`gelyan_ext::NoopSearchEngine`] in tests without a live daemon).
//!
//! Search engine HTTP calls NEVER execute inside an open PostgreSQL transaction.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_ext::{
    SearchDocument, SearchEngine, SearchIndexSettings, SearchQuery, SearchResults,
    money_to_search_price_for_locale,
};
use gelyan_types::{GelyanError, Money, round_currency};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::attributes::JOB_TYPE_SEARCH_SYNC_SETTINGS;
use crate::catalog::{
    ActiveStoreRow, load_configurable_card_summary, parse_currency, resolve_active_store,
};
use crate::pricing::{JOB_TYPE_SEARCH_DELETE_PRODUCT, JOB_TYPE_SEARCH_UPSERT_PRODUCT};
use crate::swatches::load_store_swatch_settings;
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob};

/// Summary returned by [`reindex_search`] (`gelyan-cli search reindex`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReindexReport {
    pub stores: Vec<StoreReindexSummary>,
}

/// Per-store counts from a full reindex run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreReindexSummary {
    pub store_code: String,
    pub documents_indexed: usize,
    pub searchable_attributes: Vec<String>,
    pub filterable_attributes: Vec<String>,
}

/// Build per-store Meilisearch index settings directly from `attribute_definitions`.
pub async fn build_search_index_settings(
    pool: &PgPool,
) -> Result<SearchIndexSettings, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT code, data_type, is_searchable, is_filterable
        FROM attribute_definitions
        ORDER BY sort_order ASC, code ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut searchable = vec![
        "name".to_owned(),
        "sku".to_owned(),
        "variant_skus".to_owned(),
        "short_description".to_owned(),
        "category_names".to_owned(),
    ];
    let mut filterable = vec![
        "price_minor".to_owned(),
        "in_stock".to_owned(),
        "category_ids".to_owned(),
        "product_type".to_owned(),
    ];

    for r in rows {
        if r.is_searchable {
            searchable.push(format!("attributes.{}", r.code));
            if r.data_type == "select" || r.data_type == "multiselect" {
                searchable.push(format!("attributes.{}_labels", r.code));
            }
        }
        if r.is_filterable {
            filterable.push(format!("attributes.{}", r.code));
        }
    }

    Ok(SearchIndexSettings {
        searchable_attributes: searchable,
        filterable_attributes: filterable,
        sortable_attributes: vec!["price_minor".to_owned(), "name".to_owned()],
    })
}

/// Build a single [`SearchDocument`] for `(store_id, product_id)`.
///
/// Returns `Ok(None)` when the product is not indexable in that store (draft/archived,
/// visibility not `catalog_search`/`search`, channel disabled, missing translation, or missing active base price).
pub async fn build_search_document_for_store(
    pool: &PgPool,
    store_id: Uuid,
    product_id: Uuid,
) -> Result<Option<SearchDocument>, GelyanError> {
    let store = sqlx::query!(
        r#"
        SELECT
            s.id, s.code AS store_code, s.name AS store_name, s.locale, s.base_url,
            s.channel_id, c.code AS channel_code, c.base_currency,
            cur.symbol AS currency_symbol, cur.minor_units,
            c.default_country, c.default_tax_included,
            le.legal_name AS legal_entity_name, le.is_vat_exempt, le.vat_exemption_mention
        FROM stores s
        JOIN channels c ON c.id = s.channel_id
        JOIN currencies cur ON cur.code = c.base_currency
        JOIN legal_entities le ON le.id = c.legal_entity_id
        WHERE s.id = $1 AND s.is_active = TRUE AND c.is_active = TRUE
        "#,
        store_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some(store) = store else {
        return Ok(None);
    };

    let row = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            p.product_type,
            p.attributes,
            pt.name,
            pt.slug,
            pt.short_description,
            pt.attributes_i18n,
            COALESCE(ra.path, pt.slug) AS "path!",
            pp.price AS "price?",
            pp.tax_included AS "tax_included?",
            promo.promotional_price AS "promo_price?",
            promo.tax_included AS "promo_tax_included?",
            inv.quantity AS "quantity?",
            inv.reserved_qty AS "reserved_qty?",
            inv.manage_stock AS "manage_stock?",
            inv.allow_backorder AS "allow_backorder?",
            media.storage_key AS "image_key?",
            media.width AS "image_width?",
            media.height AS "image_height?",
            media.variants AS "image_variants?"
        FROM products p
        JOIN product_channels pc
          ON pc.product_id = p.id
         AND pc.channel_id = $1
         AND pc.is_enabled = TRUE
        JOIN product_translations pt
          ON pt.product_id = p.id
         AND pt.store_id = $2
        LEFT JOIN LATERAL (
            SELECT price, tax_included
            FROM product_prices
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND min_qty = 1
              AND valid_period @> now()
            ORDER BY updated_at DESC
            LIMIT 1
        ) pp ON p.product_type <> 'configurable'
        LEFT JOIN LATERAL (
            SELECT promotional_price, tax_included
            FROM product_promotions
            WHERE product_id = p.id
              AND channel_id = $1
              AND customer_group_id IS NULL
              AND currency_code = $3
              AND valid_period @> now()
            ORDER BY promotional_price ASC
            LIMIT 1
        ) promo ON p.product_type <> 'configurable'
        LEFT JOIN route_aliases ra
          ON ra.store_id = $2
         AND ra.target_type = 'product'
         AND ra.target_id = p.id
         AND ra.http_status = 200
        LEFT JOIN inventory_items inv
          ON inv.product_id = p.id
         AND inv.source_code = 'default'
        LEFT JOIN LATERAL (
            SELECT storage_key, width, height, variants
            FROM product_media
            WHERE product_id = p.id
            ORDER BY CASE WHEN role = 'main' THEN 0 ELSE 1 END ASC, position ASC, created_at ASC
            LIMIT 1
        ) media ON TRUE
        WHERE p.id = $4
          AND p.status = 'active'
          AND p.visibility IN ('catalog_search', 'search')
          AND (p.product_type = 'configurable' OR pp.price IS NOT NULL)
        "#,
        store.channel_id,
        store.id,
        store.base_currency.trim(),
        product_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some(row) = row else {
        return Ok(None);
    };

    let currency = parse_currency(&store.base_currency)?;
    let minor_units = store.minor_units as u32;

    let mut image_url = row.image_key.as_ref().map(|k| format!("/media/{k}"));
    let mut image_variants = row.image_key.as_deref().map_or_else(Vec::new, |k| {
        crate::media::media_image_variants(
            k,
            row.image_width,
            row.image_height,
            row.image_variants
                .as_ref()
                .unwrap_or(&serde_json::Value::Null),
        )
    });

    let (money, has_price_range, in_stock, variant_skus, list_swatches, effective_global_attrs) =
        if row.product_type == "configurable" {
            let active_store = ActiveStoreRow {
                store_id: store.id,
                store_code: store.store_code.clone(),
                store_name: store.store_name.clone(),
                locale: store.locale.clone(),
                base_url: store.base_url.clone(),
                channel_id: store.channel_id,
                channel_code: store.channel_code.clone(),
                currency_code: store.base_currency.clone(),
                currency_symbol: store.currency_symbol.clone(),
                currency_minor_units: store.minor_units,
                default_country: store.default_country.clone(),
                default_tax_included: store.default_tax_included,
                legal_entity_name: store.legal_entity_name.clone(),
                is_vat_exempt: store.is_vat_exempt,
                vat_exemption_mention: store.vat_exemption_mention.clone(),
            };
            let swatch_settings =
                load_store_swatch_settings(pool, store.channel_id, store.id).await?;
            let Some(cfg) = load_configurable_card_summary(
                pool,
                &active_store,
                currency,
                minor_units,
                row.id,
                &swatch_settings,
                OffsetDateTime::now_utc(),
            )
            .await?
            else {
                return Ok(None);
            };
            if image_url.is_none() {
                image_url = cfg.fallback_image_url;
                image_variants = cfg.fallback_image_variants;
            }
            let merged_attrs =
                merge_parent_and_variant_attributes(&row.attributes, &cfg.variant_attributes);
            let swatches_json = cfg
                .list_swatches
                .as_ref()
                .and_then(|s| serde_json::to_value(s).ok());
            (
                cfg.price,
                cfg.has_price_range,
                cfg.in_stock,
                cfg.variant_skus,
                swatches_json,
                merged_attrs,
            )
        } else {
            let (Some(base_price), Some(base_tax_included)) = (row.price, row.tax_included) else {
                return Ok(None);
            };
            let effective_price = match (row.promo_price, row.promo_tax_included) {
                (Some(p), Some(p_inc)) if p_inc == base_tax_included && p < base_price => p,
                _ => base_price,
            };
            let rounded = round_currency(effective_price, minor_units);
            let m = Money::new(rounded, currency);
            let stock = match (
                row.manage_stock,
                row.allow_backorder,
                row.quantity,
                row.reserved_qty,
            ) {
                (Some(false), _, _, _) | (_, Some(true), _, _) => true,
                (Some(true), Some(false), Some(qty), Some(res)) => (qty - res) > Decimal::ZERO,
                _ => false,
            };
            (m, false, stock, Vec::new(), None, row.attributes)
        };

    let (price_minor, price_display) =
        money_to_search_price_for_locale(money, minor_units, &store.locale).ok_or_else(|| {
            GelyanError::Internal {
                message: format!("price out of i64 minor units range for product {}", row.sku),
            }
        })?;

    let cat_rows = sqlx::query!(
        r#"
        SELECT pc.category_id, ct.name AS "name?"
        FROM product_categories pc
        JOIN categories c ON c.id = pc.category_id AND c.is_active = TRUE
        LEFT JOIN category_translations ct
          ON ct.category_id = c.id AND ct.store_id = $2
        WHERE pc.product_id = $1
        ORDER BY pc.position ASC
        "#,
        product_id,
        store.id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let category_ids: Vec<Uuid> = cat_rows.iter().map(|c| c.category_id).collect();
    let category_names: Vec<String> = cat_rows
        .into_iter()
        .filter_map(|c| c.name)
        .filter(|n| !n.trim().is_empty())
        .collect();

    // Merge global `attributes` + localized `attributes_i18n` and enrich select/multiselect option labels.
    let lang = store
        .locale
        .split('-')
        .next()
        .unwrap_or("fr")
        .to_ascii_lowercase();
    let flattened_attrs =
        flatten_and_enrich_attributes(pool, &effective_global_attrs, &row.attributes_i18n, &lang)
            .await?;

    Ok(Some(SearchDocument {
        product_id: row.id,
        sku: row.sku,
        product_type: row.product_type,
        name: row.name,
        slug: row.slug,
        path: row.path,
        short_description: row.short_description,
        price_minor,
        price_display,
        has_price_range,
        currency: currency.as_str().to_owned(),
        in_stock,
        variant_skus,
        category_ids,
        category_names,
        image_variants,
        image_url,
        list_swatches,
        attributes: flattened_attrs,
    }))
}

fn merge_parent_and_variant_attributes(
    parent_attrs: &serde_json::Value,
    variant_attrs: &[serde_json::Value],
) -> serde_json::Value {
    let mut merged = parent_attrs.as_object().cloned().unwrap_or_default();
    let mut string_unions: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for (k, v) in &merged {
        if let Some(s) = v.as_str() {
            string_unions
                .entry(k.clone())
                .or_default()
                .insert(s.to_owned());
        } else if let Some(arr) = v.as_array() {
            for elem in arr {
                if let Some(s) = elem.as_str() {
                    string_unions
                        .entry(k.clone())
                        .or_default()
                        .insert(s.to_owned());
                }
            }
        }
    }

    for child in variant_attrs {
        let Some(obj) = child.as_object() else {
            continue;
        };
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                string_unions
                    .entry(k.clone())
                    .or_default()
                    .insert(s.to_owned());
            } else if let Some(arr) = v.as_array() {
                for elem in arr {
                    if let Some(s) = elem.as_str() {
                        string_unions
                            .entry(k.clone())
                            .or_default()
                            .insert(s.to_owned());
                    }
                }
            } else if !merged.contains_key(k) {
                merged.insert(k.clone(), v.clone());
            }
        }
    }

    for (k, vals) in string_unions {
        let arr: Vec<serde_json::Value> = vals.into_iter().map(serde_json::Value::String).collect();
        merged.insert(k, serde_json::Value::Array(arr));
    }

    serde_json::Value::Object(merged)
}

async fn flatten_and_enrich_attributes(
    pool: &PgPool,
    global_attrs: &serde_json::Value,
    i18n_attrs: &serde_json::Value,
    lang: &str,
) -> Result<serde_json::Value, GelyanError> {
    let mut merged = serde_json::Map::new();
    if let Some(obj) = global_attrs.as_object() {
        for (k, v) in obj {
            merged.insert(k.clone(), v.clone());
        }
    }
    if let Some(obj) = i18n_attrs.as_object() {
        for (k, v) in obj {
            merged.insert(k.clone(), v.clone());
        }
    }

    if merged.is_empty() {
        return Ok(serde_json::Value::Object(merged));
    }

    let opt_rows = sqlx::query!(
        r#"
        SELECT ad.code AS attr_code, ao.code AS opt_code, ao.label_i18n
        FROM attribute_options ao
        JOIN attribute_definitions ad ON ad.id = ao.attribute_id
        WHERE ad.data_type IN ('select', 'multiselect')
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut option_labels: HashMap<(String, String), String> = HashMap::new();
    for r in opt_rows {
        let label = r
            .label_i18n
            .get(lang)
            .and_then(|v| v.as_str())
            .or_else(|| r.label_i18n.get("fr").and_then(|v| v.as_str()))
            .or_else(|| r.label_i18n.get("en").and_then(|v| v.as_str()))
            .unwrap_or(r.opt_code.as_str())
            .to_owned();
        option_labels.insert((r.attr_code, r.opt_code), label);
    }

    let mut extra_labels: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    for (k, v) in &merged {
        if let Some(code) = v.as_str()
            && let Some(label) = option_labels.get(&(k.clone(), code.to_owned()))
        {
            extra_labels.insert(
                format!("{k}_labels"),
                serde_json::Value::String(label.clone()),
            );
        } else if let Some(arr) = v.as_array() {
            let labels: Vec<serde_json::Value> = arr
                .iter()
                .filter_map(|el| el.as_str())
                .filter_map(|code| option_labels.get(&(k.clone(), code.to_owned())))
                .map(|lbl| serde_json::Value::String(lbl.clone()))
                .collect();
            if !labels.is_empty() {
                extra_labels.insert(format!("{k}_labels"), serde_json::Value::Array(labels));
            }
        }
    }

    for (k, v) in extra_labels {
        merged.insert(k, v);
    }

    Ok(serde_json::Value::Object(merged))
}

/// Synchronize a single product across every active store index (upsert if indexable, delete otherwise).
pub async fn sync_product_in_search(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    product_id: Uuid,
) -> Result<(), GelyanError> {
    let stores = sqlx::query!(
        r#"
        SELECT s.id, s.code
        FROM stores s
        JOIN channels c ON c.id = s.channel_id
        WHERE s.is_active = TRUE AND c.is_active = TRUE
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    for store in stores {
        match build_search_document_for_store(pool, store.id, product_id).await? {
            Some(doc) => {
                engine.upsert_documents(&store.code, &[doc]).await?;
            }
            None => {
                engine.delete_documents(&store.code, &[product_id]).await?;
            }
        }
    }
    Ok(())
}

/// Delete a product from every active store index.
pub async fn delete_product_from_search(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    product_id: Uuid,
) -> Result<(), GelyanError> {
    let store_codes: Vec<String> = sqlx::query_scalar!(
        r#"
        SELECT s.code
        FROM stores s
        JOIN channels c ON c.id = s.channel_id
        WHERE s.is_active = TRUE AND c.is_active = TRUE
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    for code in store_codes {
        engine.delete_documents(&code, &[product_id]).await?;
    }
    Ok(())
}

/// Synchronize Meilisearch `searchableAttributes`, `filterableAttributes`, and `sortableAttributes`
/// from `attribute_definitions` across all active stores.
pub async fn sync_search_settings_all_stores(
    pool: &PgPool,
    engine: &dyn SearchEngine,
) -> Result<SearchIndexSettings, GelyanError> {
    let settings = build_search_index_settings(pool).await?;
    let store_codes: Vec<String> = sqlx::query_scalar!(
        r#"
        SELECT s.code
        FROM stores s
        JOIN channels c ON c.id = s.channel_id
        WHERE s.is_active = TRUE AND c.is_active = TRUE
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    for code in store_codes {
        engine.configure_index(&code, &settings).await?;
    }
    Ok(settings)
}

/// Full reindex of one store (or all active stores when `store_code` is `None`).
///
/// Used by `gelyan-cli search reindex` and `npm run dev`.
pub async fn reindex_search(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    store_code: Option<&str>,
) -> Result<ReindexReport, GelyanError> {
    let settings = build_search_index_settings(pool).await?;

    let stores = if let Some(code) = store_code.map(str::trim).filter(|s| !s.is_empty()) {
        let row = sqlx::query!(
            r#"
            SELECT s.id, s.code
            FROM stores s
            JOIN channels c ON c.id = s.channel_id
            WHERE s.code = $1 AND s.is_active = TRUE AND c.is_active = TRUE
            "#,
            code,
        )
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("store '{code}'"),
        })?;
        vec![(row.id, row.code)]
    } else {
        sqlx::query!(
            r#"
            SELECT s.id, s.code
            FROM stores s
            JOIN channels c ON c.id = s.channel_id
            WHERE s.is_active = TRUE AND c.is_active = TRUE
            ORDER BY s.is_default DESC, s.created_at ASC
            "#
        )
        .fetch_all(pool)
        .await
        .map_err(db_err)?
        .into_iter()
        .map(|r| (r.id, r.code))
        .collect()
    };

    let product_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM products
        WHERE status = 'active'
          AND visibility IN ('catalog_search', 'search')
        ORDER BY created_at ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut summaries = Vec::with_capacity(stores.len());

    for (store_id, code) in stores {
        engine.configure_index(&code, &settings).await?;
        engine.clear_index(&code).await?;

        let mut docs = Vec::new();
        for &pid in &product_ids {
            if let Some(doc) = build_search_document_for_store(pool, store_id, pid).await? {
                docs.push(doc);
            }
        }

        for chunk in docs.chunks(200) {
            engine.upsert_documents(&code, chunk).await?;
        }

        summaries.push(StoreReindexSummary {
            store_code: code,
            documents_indexed: docs.len(),
            searchable_attributes: settings.searchable_attributes.clone(),
            filterable_attributes: settings.filterable_attributes.clone(),
        });
    }

    Ok(ReindexReport { stores: summaries })
}

/// Execute a storefront search query against the active [`SearchEngine`] for the resolved store.
pub async fn search_storefront_products(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    store_code: Option<&str>,
    query: &str,
    limit: usize,
    offset: usize,
) -> Result<SearchResults, GelyanError> {
    let store = resolve_active_store(pool, store_code).await?;
    let clamped_limit = limit.clamp(1, 50);
    engine
        .search(&SearchQuery {
            store_code: store.store_code,
            query: query.trim().to_owned(),
            limit: clamped_limit,
            offset,
        })
        .await
}

/// Built-in [`AsyncJobHandler`] dispatching `search.upsert_product`, `search.delete_product`,
/// and `search.sync_settings` jobs from the `SKIP LOCKED` worker.
pub struct SearchAsyncJobHandler {
    pool: PgPool,
    engine: Arc<dyn SearchEngine>,
}

impl SearchAsyncJobHandler {
    #[must_use]
    pub fn new(pool: PgPool, engine: Arc<dyn SearchEngine>) -> Self {
        Self { pool, engine }
    }
}

#[async_trait]
impl AsyncJobHandler for SearchAsyncJobHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        match job.job_type.as_str() {
            JOB_TYPE_SEARCH_UPSERT_PRODUCT => {
                let product_id = parse_product_id_payload(&job.payload, &job.job_type)?;
                sync_product_in_search(&self.pool, self.engine.as_ref(), product_id).await
            }
            JOB_TYPE_SEARCH_DELETE_PRODUCT => {
                let product_id = parse_product_id_payload(&job.payload, &job.job_type)?;
                // State-based, never blind: retried or out-of-order delete jobs (e.g. an
                // `archive` job retried after a later re-activation was already indexed) must
                // not remove a product that is indexable *now*. A product that still exists is
                // re-synchronized from its current state (upsert or delete per store); only a
                // physically deleted product is removed unconditionally.
                let still_exists: bool = sqlx::query_scalar!(
                    r#"SELECT EXISTS(SELECT 1 FROM products WHERE id = $1) AS "exists!""#,
                    product_id,
                )
                .fetch_one(&self.pool)
                .await
                .map_err(db_err)?;
                if still_exists {
                    sync_product_in_search(&self.pool, self.engine.as_ref(), product_id).await
                } else {
                    delete_product_from_search(&self.pool, self.engine.as_ref(), product_id).await
                }
            }
            JOB_TYPE_SEARCH_SYNC_SETTINGS => {
                let _ = sync_search_settings_all_stores(&self.pool, self.engine.as_ref()).await?;
                Ok(())
            }
            other => Err(GelyanError::Internal {
                message: format!("SearchAsyncJobHandler received unsupported job type '{other}'"),
            }),
        }
    }
}

fn parse_product_id_payload(
    payload: &serde_json::Value,
    job_type: &str,
) -> Result<Uuid, GelyanError> {
    payload
        .get("product_id")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| GelyanError::Validation {
            code: "invalid_job_payload".to_owned(),
            message: format!("job '{job_type}' missing valid product_id UUID"),
            fields: BTreeMap::new(),
        })
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "search indexing database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}
