//! Asynchronous catalog search indexing (`async_jobs` worker handlers + `gelyan-cli search reindex`)
//! backed by [`gelyan_ext::SearchEngine`] (**Meilisearch Community Edition** in runtime,
//! [`gelyan_ext::NoopSearchEngine`] in tests without a live daemon).
//!
//! Search engine HTTP calls NEVER execute inside an open PostgreSQL transaction.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_ext::{
    FacetFieldValue, FacetFields, SEARCH_MAX_TOTAL_HITS, SEARCH_MAX_VALUES_PER_FACET,
    SearchDocument, SearchEngine, SearchFilters, SearchIndexSettings, SearchQuery, SearchResults,
    SearchScope, money_to_search_price_for_locale,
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
use crate::listing::{FilterAttribute, FilterDataType, load_filter_attributes};
use crate::pricing::{JOB_TYPE_SEARCH_DELETE_PRODUCT, JOB_TYPE_SEARCH_UPSERT_PRODUCT};
use crate::swatches::load_store_swatch_settings;
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob};

/// Async job type of a full reindex of one store (settings, then every document).
///
/// At most one is pending per store (`uq_async_jobs_pending_search_reindex_store`), so a burst
/// of settings changes enqueues a single reindex.
pub const JOB_TYPE_SEARCH_REINDEX_STORE: &str = "search.reindex_store";

/// Queue of full store reindexes. It has its own consumer, so a rebuild that lasts minutes never
/// delays the `default` queue (mail, payments, product updates).
pub const SEARCH_REINDEX_QUEUE: &str = "search_reindex";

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

/// Build the index settings of one store from `attribute_definitions` (searchable and filter
/// attributes) and the store's synonyms and stop words.
pub async fn build_search_index_settings(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<SearchIndexSettings, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT code, data_type, is_searchable
        FROM attribute_definitions
        WHERE is_searchable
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
    for r in rows {
        searchable.push(format!("attributes.{}", r.code));
        if r.data_type == "select" || r.data_type == "multiselect" {
            searchable.push(format!("attributes.{}_labels", r.code));
        }
    }

    let mut filterable = vec![
        "price_minor".to_owned(),
        "offers.price_minor".to_owned(),
        "in_stock".to_owned(),
        "category_ids".to_owned(),
        "category_path_ids".to_owned(),
        "product_type".to_owned(),
        "visible_in_search".to_owned(),
        "visible_in_catalog".to_owned(),
    ];
    for attribute in load_filter_attributes(pool).await? {
        filterable.push(attribute.code.field_name());
    }

    let (synonyms, stop_words) = load_store_vocabulary(pool, store_id).await?;

    Ok(SearchIndexSettings {
        searchable_attributes: searchable,
        filterable_attributes: filterable,
        sortable_attributes: vec![
            "price_minor".to_owned(),
            "name_sort".to_owned(),
            "created_at_ts".to_owned(),
        ],
        synonyms,
        stop_words,
        max_total_hits: SEARCH_MAX_TOTAL_HITS,
        max_values_per_facet: SEARCH_MAX_VALUES_PER_FACET,
    })
}

/// Engine synonyms and stop words of one store: a group makes every term a synonym of the
/// others; a one-way entry makes a search for its source also match its terms.
async fn load_store_vocabulary(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<(BTreeMap<String, Vec<String>>, Vec<String>), GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT terms, one_way_source
        FROM search_synonyms
        WHERE store_id = $1
        ORDER BY created_at ASC, id ASC
        "#,
        store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut synonyms: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        match row.one_way_source {
            Some(source) => {
                synonyms
                    .entry(source)
                    .or_default()
                    .extend(row.terms.iter().cloned());
            }
            None => {
                for term in &row.terms {
                    let entry = synonyms.entry(term.clone()).or_default();
                    entry.extend(row.terms.iter().filter(|t| *t != term).cloned());
                }
            }
        }
    }
    let stop_words = sqlx::query_scalar!(
        "SELECT word FROM search_stop_words WHERE store_id = $1 ORDER BY word ASC",
        store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok((
        synonyms
            .into_iter()
            .map(|(term, others)| (term, others.into_iter().collect()))
            .collect(),
        stop_words,
    ))
}

/// Lower-cased name with common Latin accents folded (`Écru` sorts with `ecru`, not after `z`).
#[must_use]
pub fn sortable_name(name: &str) -> String {
    name.trim()
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            other => other,
        })
        .collect::<String>()
        .replace(['œ'], "oe")
        .replace(['æ'], "ae")
}

/// Facet fields of a document: for each filter attribute, the product's option codes that still
/// exist (`"true"` / `"false"` for a boolean), from its merged (parent + active variants) values.
fn build_facet_fields(
    merged: &serde_json::Map<String, serde_json::Value>,
    filter_attributes: &[FilterAttribute],
) -> FacetFields {
    let mut fields = BTreeMap::new();
    for attribute in filter_attributes {
        let Some(raw) = merged.get(attribute.code.as_str()) else {
            continue;
        };
        let (items, is_array): (Vec<&serde_json::Value>, bool) = match raw {
            serde_json::Value::Array(values) => (values.iter().collect(), true),
            other => (vec![other], false),
        };
        let mut codes: Vec<String> = Vec::new();
        for item in items {
            let code = match attribute.data_type {
                FilterDataType::Boolean => match item {
                    serde_json::Value::Bool(b) => Some(b.to_string()),
                    serde_json::Value::String(s) if s == "true" || s == "false" => Some(s.clone()),
                    _ => None,
                },
                FilterDataType::Select | FilterDataType::Multiselect => item
                    .as_str()
                    .filter(|code| attribute.options.iter().any(|o| o.code == *code))
                    .map(str::to_owned),
            };
            if let Some(code) = code
                && !codes.contains(&code)
            {
                codes.push(code);
            }
        }
        if codes.is_empty() {
            continue;
        }
        codes.sort();
        let value = if is_array || attribute.data_type == FilterDataType::Multiselect {
            FacetFieldValue::Many(codes)
        } else {
            FacetFieldValue::One(codes.remove(0))
        };
        fields.insert(attribute.code.clone(), value);
    }
    FacetFields(fields)
}

/// Catalogue-wide data every document needs (filter attributes and option labels), loaded once
/// per reindex instead of once per product.
struct DocumentContext {
    filter_attributes: Vec<FilterAttribute>,
    /// `(attribute code, option code)` → `label_i18n` of every select / multiselect option.
    option_labels_i18n: HashMap<(String, String), serde_json::Value>,
}

impl DocumentContext {
    async fn load(pool: &PgPool) -> Result<Self, GelyanError> {
        let filter_attributes = load_filter_attributes(pool).await?;
        let rows = sqlx::query!(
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
        let option_labels_i18n = rows
            .into_iter()
            .map(|r| ((r.attr_code, r.opt_code), r.label_i18n))
            .collect();
        Ok(Self {
            filter_attributes,
            option_labels_i18n,
        })
    }
}

/// Build a single [`SearchDocument`] for `(store_id, product_id)`.
///
/// Returns `Ok(None)` when the product is not indexable in that store (draft/archived,
/// `not_visible`, channel disabled, missing translation, or missing active base price).
pub async fn build_search_document_for_store(
    pool: &PgPool,
    store_id: Uuid,
    product_id: Uuid,
) -> Result<Option<SearchDocument>, GelyanError> {
    let Some(store) = index_store(pool, store_id).await? else {
        return Ok(None);
    };
    let context = DocumentContext::load(pool).await?;
    Ok(
        build_search_documents(pool, &context, &store, &[product_id])
            .await?
            .pop(),
    )
}

async fn index_store(pool: &PgPool, store_id: Uuid) -> Result<Option<ActiveStoreRow>, GelyanError> {
    sqlx::query_as!(
        ActiveStoreRow,
        r#"
        SELECT
            s.id AS store_id, s.code AS store_code, s.name AS store_name, s.locale, s.base_url,
            s.channel_id, c.code AS channel_code, c.base_currency AS currency_code,
            cur.symbol AS currency_symbol, cur.minor_units AS currency_minor_units,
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
    .map_err(db_err)
}

/// One offer query and two category queries per batch. Only configurable parents need
/// additional reads for their variant summaries, shared with the storefront cards.
async fn build_search_documents(
    pool: &PgPool,
    context: &DocumentContext,
    store: &ActiveStoreRow,
    product_ids: &[Uuid],
) -> Result<Vec<SearchDocument>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            p.id,
            p.sku,
            p.product_type,
            p.attributes,
            p.visibility,
            p.created_at,
            p.unit_measure,
            p.unit_quantity,
            pt.name,
            pt.slug,
            pt.short_description,
            pt.attributes_i18n,
            COALESCE(ra.path, pt.slug) AS "path!",
            pp.price AS "price?",
            pp.tax_included AS "tax_included?",
            tax.rate AS "tax_rate?",
            promo.promotional_price AS "promo_price?",
            promo.tax_included AS "promo_tax_included?",
            inv.quantity AS "quantity?",
            inv.reserved_qty AS "reserved_qty?",
            inv.manage_stock AS "manage_stock?",
            inv.allow_backorder AS "allow_backorder?"
        FROM products p
        JOIN product_channels pc
          ON pc.product_id = p.id
         AND pc.channel_id = $1
         AND pc.is_enabled = TRUE
        JOIN product_translations pt
          ON pt.product_id = p.id
         AND pt.store_id = $2
        LEFT JOIN LATERAL (
            SELECT CASE WHEN $5::boolean THEN 0::numeric ELSE (
                SELECT tr.rate
                FROM tax_rules tr JOIN tax_classes tc ON tc.id = tr.customer_tax_class_id
                WHERE tr.product_tax_class_id = p.tax_class_id AND tc.code = 'customer_retail'
                  AND tr.country_code = $6 AND tr.region_code = '' AND tr.postcode_pattern = ''
                  AND tr.valid_period @> now()
                ORDER BY tr.priority DESC, tr.id
                LIMIT 1
            ) END AS rate
        ) tax ON TRUE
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
            ORDER BY catalog_amount_on_tax_basis(promotional_price, tax_included, $7, COALESCE(tax.rate, 0)), id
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
        WHERE p.id = ANY($4)
          AND p.status = 'active'
          AND p.visibility IN ('catalog_search', 'search', 'catalog')
          AND (p.product_type = 'configurable' OR pp.price IS NOT NULL)
        ORDER BY array_position($4, p.id)
        "#,
        store.channel_id,
        store.store_id,
        store.currency_code.trim(),
        product_ids,
        store.is_vat_exempt,
        store.default_country.trim(),
        store.default_tax_included,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let currency = parse_currency(&store.currency_code)?;
    let minor_units = store.currency_minor_units as u32;
    let mut categories = HashMap::<Uuid, (Vec<Uuid>, Vec<String>)>::new();
    for cat in sqlx::query!(
        r#"
        SELECT pc.product_id, pc.category_id, ct.name AS "name?"
        FROM product_categories pc
        JOIN categories c ON c.id = pc.category_id AND c.is_active = TRUE
        LEFT JOIN category_translations ct
          ON ct.category_id = c.id AND ct.store_id = $2
        WHERE pc.product_id = ANY($1)
        ORDER BY pc.product_id, pc.position, pc.category_id
        "#,
        product_ids,
        store.store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?
    {
        let (ids, names) = categories.entry(cat.product_id).or_default();
        ids.push(cat.category_id);
        if let Some(name) = cat.name.filter(|n| !n.trim().is_empty()) {
            names.push(name);
        }
    }

    let mut paths = HashMap::<Uuid, Vec<Uuid>>::new();
    for path in sqlx::query!(
        r#"
        SELECT DISTINCT pc.product_id, anc.id
        FROM product_categories pc
        JOIN categories c ON c.id = pc.category_id AND c.is_active = TRUE
        JOIN categories anc ON c.path <@ anc.path
        WHERE pc.product_id = ANY($1)
        ORDER BY pc.product_id, anc.id
        "#,
        product_ids,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?
    {
        paths.entry(path.product_id).or_default().push(path.id);
    }

    let photos = crate::catalog::load_photos(pool, product_ids).await?;
    let mut documents = Vec::with_capacity(rows.len());
    let mut swatches = None;
    for row in rows {
        let (mut image_url, mut image_variants) = crate::photos::card_image(&photos, row.id);

        let mut offers = Vec::new();
        let (
            money,
            unit_price_display,
            has_price_range,
            in_stock,
            variant_skus,
            list_swatches,
            effective_attrs,
        ) = if row.product_type == "configurable" {
            let swatch_settings = match &swatches {
                Some(settings) => settings,
                None => swatches.insert(
                    load_store_swatch_settings(pool, store.channel_id, store.store_id).await?,
                ),
            };
            let Some(cfg) = load_configurable_card_summary(
                pool,
                store,
                currency,
                minor_units,
                row.id,
                swatch_settings,
                OffsetDateTime::now_utc(),
                None,
            )
            .await?
            else {
                continue;
            };
            if image_url.is_none()
                && let Some((url, variants)) = cfg.variant_image
            {
                image_url = Some(url);
                image_variants = variants;
            }
            let parent_attrs = merge_localized_attributes(&row.attributes, &row.attributes_i18n);
            for child in &cfg.variants {
                let mut attrs = parent_attrs.clone();
                if let Some(values) = child.attributes.as_object() {
                    attrs.extend(values.clone());
                }
                offers.push(gelyan_ext::SearchOffer {
                    id: child.id,
                    price_minor: child.price.to_minor_units(minor_units).ok_or_else(|| {
                        GelyanError::Internal {
                            message: "variant price out of range".to_owned(),
                        }
                    })?,
                    in_stock: child.in_stock,
                    fields: build_facet_fields(&attrs, &context.filter_attributes),
                });
            }
            let merged_attrs = merge_parent_and_variant_attributes(parent_attrs, &cfg.variants);
            let swatches_json = cfg
                .list_swatches
                .as_ref()
                .and_then(|s| serde_json::to_value(s).ok());
            (
                cfg.price,
                cfg.unit_price_display,
                cfg.has_price_range,
                cfg.in_stock,
                cfg.variant_skus,
                swatches_json,
                merged_attrs,
            )
        } else {
            let (Some(base_price), Some(base_tax_included)) = (row.price, row.tax_included) else {
                continue;
            };
            let (effective_price, _) = crate::catalog::simple_price_on_channel_basis(
                base_price,
                base_tax_included,
                row.promo_price,
                row.promo_tax_included,
                store.default_tax_included,
                row.tax_rate,
                minor_units,
            );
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
            let attrs = merge_localized_attributes(&row.attributes, &row.attributes_i18n);
            let unit_price_display = crate::catalog::card_unit_price_display(
                m,
                minor_units,
                row.unit_measure.as_deref(),
                row.unit_quantity,
                &store.locale,
            );
            (m, unit_price_display, false, stock, Vec::new(), None, attrs)
        };

        let (price_minor, price_display) =
            money_to_search_price_for_locale(money, minor_units, &store.locale).ok_or_else(
                || GelyanError::Internal {
                    message: format!("price out of i64 minor units range for product {}", row.sku),
                },
            )?;

        let (category_ids, category_names) = categories.remove(&row.id).unwrap_or_default();
        let category_path_ids = paths.remove(&row.id).unwrap_or_default();
        let facet_fields = build_facet_fields(&effective_attrs, &context.filter_attributes);

        if offers.is_empty() {
            offers.push(gelyan_ext::SearchOffer {
                id: row.id,
                price_minor,
                in_stock,
                fields: facet_fields.clone(),
            });
        }

        // Merge global `attributes` + localized `attributes_i18n` and enrich select/multiselect option labels.
        let flattened_attrs = enrich_attribute_labels(context, effective_attrs, &store.locale);

        let name_sort = sortable_name(&row.name);
        documents.push(SearchDocument {
            product_id: row.id,
            sku: row.sku,
            product_type: row.product_type,
            visible_in_search: matches!(row.visibility.as_str(), "catalog_search" | "search"),
            visible_in_catalog: matches!(row.visibility.as_str(), "catalog_search" | "catalog"),
            created_at_ts: row.created_at.unix_timestamp(),
            name_sort,
            category_path_ids,
            facet_fields,
            offers,
            name: row.name,
            slug: row.slug,
            path: row.path,
            short_description: row.short_description,
            price_minor,
            price_display,
            unit_price_display,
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
        });
    }
    Ok(documents)
}

fn merge_parent_and_variant_attributes(
    mut merged: serde_json::Map<String, serde_json::Value>,
    variants: &[crate::catalog::CardVariant],
) -> serde_json::Map<String, serde_json::Value> {
    use serde_json::Value;

    let mut unions: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for child in variants.iter().filter_map(|v| v.attributes.as_object()) {
        for (code, value) in child {
            let values = unions
                .entry(code.clone())
                .or_insert_with(|| match merged.remove(code) {
                    Some(Value::Array(values)) => values,
                    Some(value) => vec![value],
                    None => Vec::new(),
                });
            for value in value
                .as_array()
                .map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
            {
                if !value.is_null() && !values.contains(value) {
                    values.push(value.clone());
                }
            }
        }
    }
    for (code, mut values) in unions {
        if values.iter().all(Value::is_string) {
            values.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
        }
        merged.insert(code, Value::Array(values));
    }
    merged
}

fn merge_localized_attributes(
    global_attrs: &serde_json::Value,
    i18n_attrs: &serde_json::Value,
) -> serde_json::Map<String, serde_json::Value> {
    let mut merged = global_attrs.as_object().cloned().unwrap_or_default();
    if let Some(localized) = i18n_attrs.as_object() {
        merged.extend(localized.clone());
    }
    merged
}

fn enrich_attribute_labels(
    context: &DocumentContext,
    mut merged: serde_json::Map<String, serde_json::Value>,
    locale: &str,
) -> serde_json::Value {
    if merged.is_empty() {
        return serde_json::Value::Object(merged);
    }

    let option_labels: HashMap<(String, String), String> = context
        .option_labels_i18n
        .iter()
        .map(|((attr, opt), i18n)| {
            let label = crate::catalog::localized_i18n_label(i18n, locale, opt);
            ((attr.clone(), opt.clone()), label)
        })
        .collect();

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

    serde_json::Value::Object(merged)
}

fn document_key(store_id: Uuid, product_id: Uuid) -> String {
    format!("search.document:{store_id}:{product_id}")
}

/// Never block the default queue behind a replay batch. On contention the existing job
/// backoff retries the write from current SQL state, including for a stale delete job.
async fn try_document_lock(
    pool: &PgPool,
    store_id: Uuid,
    product_id: Uuid,
) -> Result<AdvisoryLock, GelyanError> {
    AdvisoryLock::acquire(pool, &[document_key(store_id, product_id)], false)
        .await?
        .ok_or_else(|| GelyanError::ServiceUnavailable {
            message: "search document update in progress".to_owned(),
        })
}

/// Synchronize a single product across every active store index (upsert if indexable, delete otherwise).
pub async fn sync_product_in_search(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    product_id: Uuid,
) -> Result<(), GelyanError> {
    let context = DocumentContext::load(pool).await?;
    for (store_id, code) in active_stores(pool).await? {
        if !store_index_present(pool, engine, store_id, &code).await? {
            continue;
        }
        let Some(store) = index_store(pool, store_id).await? else {
            continue;
        };
        let lock = try_document_lock(pool, store_id, product_id).await?;
        let result = write_current_documents(pool, engine, &context, &store, &[product_id]).await;
        lock.release().await;
        result?;
    }
    Ok(())
}

/// Delete a product from every active store index.
pub async fn delete_product_from_search(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    product_id: Uuid,
) -> Result<(), GelyanError> {
    for (store_id, code) in active_stores(pool).await? {
        if store_index_present(pool, engine, store_id, &code).await? {
            let lock = try_document_lock(pool, store_id, product_id).await?;
            let result = engine.delete_documents(&code, &[product_id]).await;
            lock.release().await;
            result?;
        }
    }
    Ok(())
}

/// Whether a store index is there for an incremental write. Writing documents to a missing
/// index would recreate it with default settings, and the recorded state (filterable fields,
/// document schema) would describe an index that no longer exists: the state is reset and a
/// full reindex queued instead (it rebuilds every document, this product included).
async fn store_index_present(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    store_id: Uuid,
    store_code: &str,
) -> Result<bool, GelyanError> {
    if engine.index_exists(store_code).await? {
        return Ok(true);
    }
    // A job waits a little for the lock (a storefront report holds it for one round trip), so
    // it never fails just because shoppers hit the lost index; a settings push can hold it for
    // minutes, so the wait is short and bounded, and the job retried with backoff: a burst of
    // such jobs delays the default queue (e-mails, payments) by at most 2 s each.
    match mark_store_index_lost(pool, engine, store_id, store_code, INDEX_REPORT_LOCK_WAIT).await? {
        IndexCheck::Present => Ok(true),
        IndexCheck::Lost => Ok(false),
        // Settings still being applied after the bounded wait (the index is being created):
        // retried later, the write then lands on the configured index.
        IndexCheck::Busy => Err(GelyanError::ServiceUnavailable {
            message: "store search index being configured".to_owned(),
        }),
    }
}

/// How long a search job waits for a store's settings lock before it is retried (a storefront
/// report holds it for one engine round trip).
pub const INDEX_REPORT_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Outcome of [`mark_store_index_lost`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexCheck {
    /// The index exists again (recreated with its settings meanwhile): nothing reset.
    Present,
    /// Still missing: state reset, full reindex queued.
    Lost,
    /// Its settings are being applied right now: nothing reset.
    Busy,
}

/// Synchronize the index settings of every active store (legacy `search.sync_settings` job).
pub async fn sync_search_settings_all_stores(
    pool: &PgPool,
    engine: &dyn SearchEngine,
) -> Result<(), GelyanError> {
    // One store refusing its settings must not keep the others on stale ones: every store is
    // tried, and the first error is returned afterwards so the job is retried.
    let mut first_error = None;
    for (store_id, code) in active_stores(pool).await? {
        if let Err(err) = apply_store_settings(pool, engine, store_id, &code, true).await {
            tracing::warn!(store = %code, error = %err, "search settings not applied to a store");
            first_error.get_or_insert(err);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// Build, push and record the index settings of one store under a per-store lock, so that
/// `search_index_states` is written in the same order as the engine applied the settings (a
/// start-up push racing a reindex can never leave a filter recorded that the engine dropped).
///
/// When the store index did not exist (first start, or deleted since), pushing the settings
/// creates it empty: its recorded state is reset and, with `rebuild_new_index`, a full reindex
/// is enqueued so the empty index is never read as an empty catalogue.
async fn apply_store_settings(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    store_id: Uuid,
    store_code: &str,
    rebuild_new_index: bool,
) -> Result<SearchIndexSettings, GelyanError> {
    let lock = AdvisoryLock::acquire(pool, &[format!("search.settings:{store_id}")], true)
        .await?
        .ok_or_else(|| GelyanError::Internal {
            message: "search settings lock not granted".to_owned(),
        })?;
    let result = async {
        let settings = build_search_index_settings(pool, store_id).await?;
        let existed = engine.index_exists(store_code).await?;
        engine.configure_index(store_code, &settings).await?;
        record_index_settings(pool, store_id, &settings, !existed).await?;
        // An index of an older document schema also needs a rebuild: a settings push alone
        // cannot supply the missing fields.
        if rebuild_new_index
            && (!existed
                || !load_search_index_state(pool, store_id)
                    .await?
                    .documents_current())
        {
            enqueue_store_reindex(pool, store_id).await?;
        }
        Ok(settings)
    }
    .await;
    lock.release().await;
    result
}

/// The engine answered that a store index does not exist: forget what it held (category pages
/// fall back to SQL, no field is filtered) and enqueue its rebuild.
///
/// Checked again under the store's settings lock, waited for up to `wait` (zero from a
/// storefront request, which never blocks on it): a reindex creating and configuring the index
/// meanwhile records its settings under that lock, so a late report never wipes them.
pub(crate) async fn mark_store_index_lost(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    store_id: Uuid,
    store_code: &str,
    wait: std::time::Duration,
) -> Result<IndexCheck, GelyanError> {
    let key = [format!("search.settings:{store_id}")];
    // A storefront request makes one non-blocking attempt. For a job the timeout also
    // covers acquiring a pool connection and the final poll, not just the sleeps.
    let lock = if wait.is_zero() {
        AdvisoryLock::acquire(pool, &key, false).await?
    } else {
        // Polling never queues for the lock. A waiting settings push gets it first and
        // a job that runs out of time retries with backoff.
        match tokio::time::timeout(wait, async {
            loop {
                if let Some(lock) = AdvisoryLock::acquire(pool, &key, false).await? {
                    return Ok::<_, GelyanError>(lock);
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        })
        .await
        {
            Ok(result) => Some(result?),
            Err(_) => None,
        }
    };
    let Some(lock) = lock else {
        return Ok(IndexCheck::Busy);
    };
    let result = async {
        if engine.index_exists(store_code).await? {
            return Ok(IndexCheck::Present);
        }
        reset_lost_index_state(pool, store_id).await?;
        Ok(IndexCheck::Lost)
    }
    .await;
    lock.release().await;
    result
}

async fn reset_lost_index_state(pool: &PgPool, store_id: Uuid) -> Result<(), GelyanError> {
    tracing::warn!(%store_id, "store search index missing; rebuild scheduled");
    sqlx::query!(
        r#"
        INSERT INTO search_index_states
            (store_id, filterable_attributes, populated_attributes, document_schema, rebuild_required)
        VALUES ($1, '{}', '{}', 0, TRUE)
        ON CONFLICT (store_id) DO UPDATE
        SET filterable_attributes = '{}',
            populated_attributes = '{}',
            document_schema = 0,
            rebuild_required = TRUE
        "#,
        store_id,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    enqueue_store_reindex(pool, store_id).await
}

/// [`enqueue_store_reindex_tx`] outside a transaction.
async fn enqueue_store_reindex(pool: &PgPool, store_id: Uuid) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    enqueue_store_reindex_tx(&mut tx, store_id).await?;
    tx.commit().await.map_err(db_err)
}

/// PostgreSQL session advisory locks held on a dedicated pool connection. Released by
/// [`AdvisoryLock::release`]; if the holder panics, is cancelled, or the unlock fails, the
/// connection is detached and closed instead of going back to the pool, so a lock can never
/// outlive its holder on a reused session.
struct AdvisoryLock {
    conn: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
    keys: Vec<String>,
}

impl AdvisoryLock {
    /// Take every key in order (`wait`: block until granted; else `None` when one is busy, with
    /// the keys already taken given back).
    async fn acquire(
        pool: &PgPool,
        keys: &[String],
        wait: bool,
    ) -> Result<Option<Self>, GelyanError> {
        let conn = pool.acquire().await.map_err(db_err)?;
        let mut lock = Self {
            conn: Some(conn),
            keys: Vec::new(),
        };
        let Some(conn) = lock.conn.as_mut() else {
            return Ok(None);
        };
        if wait {
            // One round trip even for a replay batch. The caller supplies ordered keys.
            sqlx::query(
                "SELECT pg_advisory_lock(hashtextextended(k, 0)) FROM unnest($1::text[]) AS t(k)",
            )
            .bind(keys)
            .execute(&mut **conn)
            .await
            .map_err(db_err)?;
            lock.keys = keys.to_vec();
        } else {
            for key in keys {
                let granted = sqlx::query_scalar::<_, bool>(
                    "SELECT pg_try_advisory_lock(hashtextextended($1, 0))",
                )
                .bind(key)
                .fetch_one(&mut **conn)
                .await
                .map_err(db_err)?;
                if !granted {
                    lock.release().await;
                    return Ok(None);
                }
                lock.keys.push(key.clone());
            }
        }
        Ok(Some(lock))
    }

    async fn release(mut self) {
        // The connection stays in `self` until every unlock succeeded: if this future is
        // cancelled midway, `Drop` closes the session instead of pooling a locked one.
        let mut released = true;
        if let Some(conn) = self.conn.as_mut()
            && !self.keys.is_empty()
        {
            let unlocked = sqlx::query_scalar::<_, bool>(
                    "SELECT bool_and(pg_advisory_unlock(hashtextextended(k, 0))) FROM unnest($1::text[]) AS t(k)",
                )
                .bind(&self.keys)
                .fetch_one(&mut **conn)
                .await;
            released = matches!(unlocked, Ok(true));
        }
        if released {
            // Every lock is free: the connection may go back to the pool.
            drop(self.conn.take());
        }
        // Otherwise `Drop` detaches it.
    }
}

impl Drop for AdvisoryLock {
    fn drop(&mut self) {
        // Still holding the connection means a lock may be held or about to be granted (panic,
        // cancelled while waiting for a lock or while unlocking): close the session, which frees
        // every advisory lock it holds, instead of handing it back to the pool.
        if let Some(conn) = self.conn.take() {
            drop(conn.detach());
        }
    }
}

async fn active_stores(pool: &PgPool) -> Result<Vec<(Uuid, String)>, GelyanError> {
    Ok(sqlx::query!(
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
    .collect())
}

/// Schema version of the documents this code writes. `2` = P1.4f with one offer per active
/// priced SKU (the previous `1` format carried only union fields and no `offers`). `3` adds
/// `unit_price_display`. Stored per store in `search_index_states.document_schema` once a full
/// reindex completes; the settings push of a server start queues that reindex for older ones.
pub const SEARCH_DOCUMENT_SCHEMA: i16 = 3;

/// Oldest schema that listings, filters and facets can use. Schema 3 only adds a displayed
/// field, so an upgrade from 2 keeps the filters working while the reindex runs.
const SEARCH_LISTING_SCHEMA: i16 = 2;

/// What a store index really holds, as recorded after the engine applied it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchIndexState {
    /// Engine field names the index settings last applied as filterable.
    pub filterable_attributes: BTreeSet<String>,
    /// Attribute filter fields (`f_<code>`) every document carries (filled by a completed full
    /// reindex and still filterable since).
    pub populated_attributes: BTreeSet<String>,
    /// Schema of the documents written by the last completed full reindex (0 = none yet).
    pub document_schema: i16,
    /// The index is known lost or is being rebuilt: queries must not present it as a
    /// catalogue. It is set by a lost-index report or when settings create a new index, and
    /// cleared only when a full reindex completes.
    pub rebuild_required: bool,
}

impl SearchIndexState {
    /// Whether every document of the index has the current schema. If not, it needs a reindex.
    #[must_use]
    pub fn documents_current(&self) -> bool {
        !self.rebuild_required && self.document_schema >= SEARCH_DOCUMENT_SCHEMA
    }

    /// Whether every document holds what listings, filters and facets read (category pages
    /// need it).
    #[must_use]
    pub fn documents_listable(&self) -> bool {
        !self.rebuild_required && self.document_schema >= SEARCH_LISTING_SCHEMA
    }

    /// Whether the engine can filter (and facet) on `field`. An attribute filter field also
    /// needs a completed full reindex since it became filterable: before that, only part of the
    /// documents carry it and a filter on it would hide or miscount products.
    #[must_use]
    pub fn can_filter(&self, field: &str) -> bool {
        self.filterable_attributes.contains(field)
            && (!field.starts_with(gelyan_ext::FACET_FIELD_PREFIX)
                || (self.documents_listable() && self.populated_attributes.contains(field)))
    }
}

/// Applied state of a store index; the default (nothing applied) when it was never configured.
pub async fn load_search_index_state(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<SearchIndexState, GelyanError> {
    let row = sqlx::query!(
        r#"
        SELECT filterable_attributes, populated_attributes, document_schema, rebuild_required
        FROM search_index_states
        WHERE store_id = $1
        "#,
        store_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(
        row.map_or_else(SearchIndexState::default, |r| SearchIndexState {
            filterable_attributes: r.filterable_attributes.into_iter().collect(),
            populated_attributes: r.populated_attributes.into_iter().collect(),
            document_schema: r.document_schema,
            rebuild_required: r.rebuild_required,
        }),
    )
}

/// Record the filterable fields the engine just applied to a store index (`new_index`: the
/// index was just created empty, so it holds no document of any schema).
async fn record_index_settings(
    pool: &PgPool,
    store_id: Uuid,
    settings: &SearchIndexSettings,
    new_index: bool,
) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        INSERT INTO search_index_states
            (store_id, filterable_attributes, settings_applied_at, rebuild_required)
        VALUES ($1, $2, now(), $4)
        ON CONFLICT (store_id) DO UPDATE
        SET filterable_attributes = EXCLUDED.filterable_attributes,
            settings_applied_at = EXCLUDED.settings_applied_at,
            -- A field dropped from the settings is no longer filled by later writes.
            populated_attributes = CASE WHEN $3 THEN '{}'::text[] ELSE ARRAY(
                SELECT field
                FROM unnest(search_index_states.populated_attributes) AS f(field)
                WHERE field = ANY (EXCLUDED.filterable_attributes)
                ORDER BY field
            ) END,
            document_schema = CASE WHEN $3 THEN 0 ELSE search_index_states.document_schema END,
            -- A settings push that creates the index (first start, loss without a report) or
            -- a known loss keeps the store unavailable until a full reindex has filled it.
            rebuild_required = search_index_states.rebuild_required OR $4
        "#,
        store_id,
        &settings.filterable_attributes,
        new_index,
        new_index,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Record that every document of a store index now has [`SEARCH_DOCUMENT_SCHEMA`] and carries
/// the filter fields of `filled` (the settings the reindex started from), minus any field the
/// settings dropped meanwhile.
async fn record_documents_indexed(
    pool: &PgPool,
    store_id: Uuid,
    filled: &[String],
) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        INSERT INTO search_index_states
            (store_id, document_schema, documents_indexed_at, populated_attributes)
        VALUES ($1, $2, now(), '{}')
        ON CONFLICT (store_id) DO UPDATE
        SET document_schema = EXCLUDED.document_schema,
            documents_indexed_at = EXCLUDED.documents_indexed_at,
            rebuild_required = FALSE,
            populated_attributes = ARRAY(
                SELECT field
                FROM unnest($3::text[]) AS f(field)
                WHERE field = ANY (search_index_states.filterable_attributes)
                ORDER BY field
            )
        "#,
        store_id,
        SEARCH_DOCUMENT_SCHEMA,
        filled,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Documents uploaded per request during a full reindex.
const REINDEX_CHUNK: usize = 200;

/// Full reindex of one store without emptying its index first: push the settings, upsert every
/// indexable product, then delete the documents of products that are no longer indexable.
/// Idempotent: running it twice gives the same index.
/// Waits for any other reindex of the store to finish (per-store lock shared with the job).
pub async fn reindex_store(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    store_id: Uuid,
    store_code: &str,
) -> Result<StoreReindexSummary, GelyanError> {
    let lock = AdvisoryLock::acquire(pool, &[store_reindex_key(store_id)], true)
        .await?
        .ok_or_else(|| GelyanError::Internal {
            message: "store reindex lock not granted".to_owned(),
        })?;
    let result = reindex_store_locked(pool, engine, store_id, store_code).await;
    lock.release().await;
    result
}

fn store_reindex_key(store_id: Uuid) -> String {
    format!("search.reindex_store:{store_id}")
}

/// Lease extension pushed while a store reindex runs, and how often it is renewed.
const REINDEX_LEASE_EXTENSION: std::time::Duration = std::time::Duration::from_secs(600);
const REINDEX_LEASE_RENEW_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// [`reindex_store`] body, for a caller that already holds the store reindex lock.
async fn reindex_store_locked(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    store_id: Uuid,
    store_code: &str,
) -> Result<StoreReindexSummary, GelyanError> {
    let store = index_store(pool, store_id)
        .await?
        .filter(|s| s.store_code == store_code)
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("active store '{store_code}'"),
        })?;
    let settings = apply_store_settings(pool, engine, store_id, store_code, false).await?;
    // Product writes (and their search jobs) from this instant on are replayed at the end: the
    // scan below reads each product once, and a job that ran meanwhile may have written a newer
    // state the scan would otherwise overwrite or delete. The margin covers a transaction that
    // started (`now()`) before this one but committed after the product list was read.
    let replay_from: OffsetDateTime =
        sqlx::query_scalar!(r#"SELECT now() - interval '5 minutes' AS "at!""#)
            .fetch_one(pool)
            .await
            .map_err(db_err)?;

    let product_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM products
        WHERE status = 'active'
          AND visibility IN ('catalog_search', 'search', 'catalog')
        ORDER BY created_at ASC, id ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    // Catalogue-wide data loaded once; documents are uploaded in chunks as they are built, so
    // memory stays bounded and the first chunk lands early.
    let context = DocumentContext::load(pool).await?;
    let can_inspect = engine.supports_document_listing();
    let mut kept: BTreeSet<Uuid> = BTreeSet::new();
    for batch in product_ids.chunks(REINDEX_CHUNK) {
        let documents = build_search_documents(pool, &context, &store, batch).await?;
        if !documents.is_empty() {
            // Meilisearch creates an index with default settings when documents reach a
            // missing one. Never let that turn a lost index into a silent database here.
            if !engine.index_exists(store_code).await? {
                mark_rebuild_required(pool, store_id).await?;
                return Err(missing_reindex_index());
            }
            kept.extend(documents.iter().map(|doc| doc.product_id));
            engine.upsert_documents(store_code, &documents).await?;
            if !engine.index_exists(store_code).await? {
                mark_rebuild_required(pool, store_id).await?;
                return Err(missing_reindex_index());
            }
        }
    }
    if !engine.index_exists(store_code).await? {
        mark_rebuild_required(pool, store_id).await?;
        return Err(missing_reindex_index());
    }
    let listed: BTreeSet<Uuid> = engine
        .list_document_ids(store_code)
        .await?
        .into_iter()
        .collect();
    let missing = if can_inspect {
        still_listable_missing(pool, &store, &kept, &listed).await?
    } else {
        Vec::new()
    };
    if !missing.is_empty() {
        mark_rebuild_required(pool, store_id).await?;
        return Err(GelyanError::ServiceUnavailable {
            message: format!(
                "store search index lost {} documents during reindex",
                missing.len()
            ),
        });
    }
    let stale: Vec<Uuid> = listed.into_iter().filter(|id| !kept.contains(id)).collect();
    for chunk in stale.chunks(500) {
        engine.delete_documents(store_code, chunk).await?;
    }
    replay_product_changes(pool, engine, &context, &store, replay_from).await?;
    // A write to a missing index (reindex batch or replay) can recreate it with Meilisearch's
    // defaults. Re-assert the settings, then check that every scanned document survived: a
    // recreated index has neither the settings nor the earlier batches.
    let _ = apply_store_settings(pool, engine, store_id, store_code, false).await?;
    let final_listed: BTreeSet<Uuid> = engine
        .list_document_ids(store_code)
        .await?
        .into_iter()
        .collect();
    let missing = if can_inspect {
        still_listable_missing(pool, &store, &kept, &final_listed).await?
    } else {
        Vec::new()
    };
    if !missing.is_empty() {
        mark_rebuild_required(pool, store_id).await?;
        return Err(GelyanError::ServiceUnavailable {
            message: format!(
                "store search index lost {} documents during reindex",
                missing.len()
            ),
        });
    }
    record_documents_indexed(pool, store_id, &settings.filterable_attributes).await?;

    Ok(StoreReindexSummary {
        store_code: store_code.to_owned(),
        documents_indexed: kept.len(),
        searchable_attributes: settings.searchable_attributes,
        filterable_attributes: settings.filterable_attributes,
    })
}

fn missing_reindex_index() -> GelyanError {
    GelyanError::ServiceUnavailable {
        message: "store search index disappeared during reindex".to_owned(),
    }
}

async fn mark_rebuild_required(pool: &PgPool, store_id: Uuid) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        INSERT INTO search_index_states (store_id, rebuild_required)
        VALUES ($1, TRUE)
        ON CONFLICT (store_id) DO UPDATE
        SET rebuild_required = TRUE,
            document_schema = 0
        "#,
        store_id,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Documents that the scan wrote and that are still expected to exist. A product archived,
/// hidden or disabled during the reindex is legitimately removed by its incremental job and
/// replayed state; only a missing product that SQL still lists means the index lost documents.
async fn still_listable_missing(
    pool: &PgPool,
    store: &ActiveStoreRow,
    kept: &BTreeSet<Uuid>,
    listed: &BTreeSet<Uuid>,
) -> Result<Vec<Uuid>, GelyanError> {
    let missing: Vec<Uuid> = kept.difference(listed).copied().collect();
    if missing.is_empty() {
        return Ok(missing);
    }
    sqlx::query_scalar!(
        r#"
        SELECT p.id
        FROM products p
        WHERE p.id = ANY($1)
          AND p.status = 'active'
          AND p.visibility IN ('catalog_search', 'search', 'catalog')
          AND EXISTS (
              SELECT 1 FROM product_channels pc
              WHERE pc.product_id = p.id AND pc.channel_id = $2 AND pc.is_enabled = TRUE
          )
          AND EXISTS (
              SELECT 1 FROM product_translations pt
              WHERE pt.product_id = p.id AND pt.store_id = $3
          )
          -- A missing document with a pending search job is expected: the retry will write
          -- it (a replay may have removed it while a reactivation job was in flight). Only a
          -- missing document with no repair job proves that the index lost data.
          AND NOT EXISTS (
              SELECT 1
              FROM async_jobs j
              WHERE j.job_type = ANY ($4::text[])
                AND j.status IN ('pending', 'processing')
                AND j.payload->>'product_id' ~ '^[0-9a-fA-F-]{36}$'
                AND (
                    (j.payload->>'product_id')::uuid = p.id
                    OR (j.payload->>'product_id')::uuid IN (
                        SELECT child.id FROM products child WHERE child.parent_id = p.id
                    )
                )
          )
        "#,
        &missing[..],
        store.channel_id,
        store.store_id,
        &[
            JOB_TYPE_SEARCH_UPSERT_PRODUCT.to_owned(),
            JOB_TYPE_SEARCH_DELETE_PRODUCT.to_owned(),
        ][..],
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)
}

/// Rewrite, from their current state, the products whose search jobs were enqueued since
/// `since` (and their configurable parents): the last write to the index is always the newest
/// state, whatever ran during the scan.
async fn replay_product_changes(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    context: &DocumentContext,
    store: &ActiveStoreRow,
    since: OffsetDateTime,
) -> Result<(), GelyanError> {
    let mut changed: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        WITH touched AS (
            SELECT DISTINCT (payload->>'product_id')::uuid AS id
            FROM async_jobs
            WHERE job_type = ANY ($1)
              -- Created, due or completed while the reindex ran: price and promotion boundary
              -- jobs are created ahead of their `run_at`.
              AND (created_at >= $2
                   OR completed_at >= $2
                   OR (run_at >= $2 AND run_at <= now()))
              AND payload->>'product_id' ~ '^[0-9a-fA-F-]{36}$'
        )
        SELECT id AS "id!" FROM touched
        UNION
        SELECT p.parent_id AS "id!"
        FROM products p
        JOIN touched t ON t.id = p.id
        WHERE p.parent_id IS NOT NULL
        "#,
        &[
            JOB_TYPE_SEARCH_UPSERT_PRODUCT.to_owned(),
            JOB_TYPE_SEARCH_DELETE_PRODUCT.to_owned(),
        ][..],
        since,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    // A worker can arrive after this query, even after replay has read a product but
    // before its write reaches the engine. Protect only the documents in this batch.
    changed.sort_unstable();
    for batch in changed.chunks(REINDEX_CHUNK) {
        let keys: Vec<_> = batch
            .iter()
            .map(|&id| document_key(store.store_id, id))
            .collect();
        let lock = AdvisoryLock::acquire(pool, &keys, true)
            .await?
            .ok_or_else(|| GelyanError::Internal {
                message: "search replay locks not granted".to_owned(),
            })?;
        let result = write_current_documents(pool, engine, context, store, batch).await;
        lock.release().await;
        result?;
        // The same guard as the scan: a replay must not silently write into a missing index.
        if !engine.index_exists(&store.store_code).await? {
            mark_rebuild_required(pool, store.store_id).await?;
            return Err(missing_reindex_index());
        }
    }
    Ok(())
}

/// The caller holds the document locks from before the SQL reads until both tasks finish.
async fn write_current_documents(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    context: &DocumentContext,
    store: &ActiveStoreRow,
    batch: &[Uuid],
) -> Result<(), GelyanError> {
    let upserts = build_search_documents(pool, context, store, batch).await?;
    let kept: BTreeSet<_> = upserts.iter().map(|doc| doc.product_id).collect();
    let deletes: Vec<_> = batch
        .iter()
        .copied()
        .filter(|id| !kept.contains(id))
        .collect();
    if !upserts.is_empty() {
        engine.upsert_documents(&store.store_code, &upserts).await?;
    }
    if !deletes.is_empty() {
        engine.delete_documents(&store.store_code, &deletes).await?;
    }
    Ok(())
}

/// Full reindex of one store (or all active stores when `store_code` is `None`).
///
/// Used by `gelyan-cli search reindex` and `npm run dev`.
pub async fn reindex_search(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    store_code: Option<&str>,
) -> Result<ReindexReport, GelyanError> {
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
        active_stores(pool).await?
    };

    let mut summaries = Vec::with_capacity(stores.len());
    for (store_id, code) in stores {
        summaries.push(reindex_store(pool, engine, store_id, &code).await?);
    }
    Ok(ReindexReport { stores: summaries })
}

/// Enqueue a full reindex of one store inside `tx`; a no-op when one is already pending.
pub async fn enqueue_store_reindex_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    store_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        VALUES ($3, $1, jsonb_build_object('store_id', $2::uuid), 5)
        ON CONFLICT ((payload->>'store_id'))
            WHERE job_type = 'search.reindex_store' AND status = 'pending'
        DO NOTHING
        "#,
        JOB_TYPE_SEARCH_REINDEX_STORE,
        store_id,
        SEARCH_REINDEX_QUEUE,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Enqueue a full reindex of every active store inside `tx` (attribute filter settings are
/// global, so every store index changes).
pub async fn enqueue_all_stores_reindex_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        SELECT $2, $1, jsonb_build_object('store_id', s.id), 5
        FROM stores s
        JOIN channels c ON c.id = s.channel_id
        WHERE s.is_active = TRUE AND c.is_active = TRUE
        ON CONFLICT ((payload->>'store_id'))
            WHERE job_type = 'search.reindex_store' AND status = 'pending'
        DO NOTHING
        "#,
        JOB_TYPE_SEARCH_REINDEX_STORE,
        SEARCH_REINDEX_QUEUE,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Execute a storefront search query against the active [`SearchEngine`] for the resolved store
/// (header suggestions). Same rules as the search page: products visible in search, and in
/// stock only when the store hides sold-out products. The engine is only asked for fields its
/// index settings filter; the hits are then checked against SQL, so a product whose visibility
/// changed is never suggested while its index job waits.
pub async fn search_storefront_products(
    pool: &PgPool,
    engine: &dyn SearchEngine,
    store_code: Option<&str>,
    query: &str,
    limit: usize,
    offset: usize,
) -> Result<SearchResults, GelyanError> {
    let store = resolve_active_store(pool, store_code).await?;
    let settings =
        crate::listing::load_store_listing_settings(pool, store.channel_id, store.store_id).await?;
    let index_state = load_search_index_state(pool, store.store_id).await?;
    if index_state.rebuild_required {
        return Err(GelyanError::ServiceUnavailable {
            message: "store search index is being rebuilt".to_owned(),
        });
    }
    let hide_sold_out = !settings.show_out_of_stock_products;
    let clamped_limit = limit.clamp(1, 50);
    let outcome = engine
        .search(&SearchQuery {
            store_code: store.store_code.clone(),
            query: query.trim().to_owned(),
            limit: clamped_limit,
            offset,
            filters: SearchFilters {
                scope: index_state
                    .can_filter("visible_in_search")
                    .then_some(SearchScope::Search),
                require_in_stock: hide_sold_out && index_state.can_filter("in_stock"),
                ..SearchFilters::default()
            },
            ..SearchQuery::default()
        })
        .await;
    let mut results = match outcome {
        Ok(results) => results,
        Err(GelyanError::NotFound { .. }) => {
            // Reporting is best effort: the shopper still gets the typed « unavailable ».
            if let Err(err) = mark_store_index_lost(
                pool,
                engine,
                store.store_id,
                &store.store_code,
                std::time::Duration::ZERO,
            )
            .await
            {
                tracing::warn!(store = %store.store_code, error = %err, "lost index not reported");
            }
            return Err(GelyanError::ServiceUnavailable {
                message: "store search index missing".to_owned(),
            });
        }
        Err(err) => return Err(err),
    };
    let ids: Vec<Uuid> = results.hits.iter().map(|hit| hit.product_id).collect();
    let searchable: BTreeSet<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT p.id
        FROM products p
        LEFT JOIN inventory_items inv
          ON inv.product_id = p.id AND inv.source_code = 'default'
        LEFT JOIN LATERAL (
            SELECT BOOL_OR(COALESCE(
                       ch_inv.manage_stock = FALSE OR ch_inv.allow_backorder
                       OR ch_inv.quantity - ch_inv.reserved_qty > 0, FALSE
                   )) AS any_in_stock
            FROM products ch
            JOIN product_channels ch_pc
              ON ch_pc.product_id = ch.id
             AND ch_pc.channel_id = $2
             AND ch_pc.is_enabled = TRUE
            JOIN product_prices ch_pp
              ON ch_pp.product_id = ch.id
             AND ch_pp.channel_id = $2
             AND ch_pp.customer_group_id IS NULL
             AND ch_pp.currency_code = $3
             AND ch_pp.min_qty = 1
             AND ch_pp.valid_period @> now()
            LEFT JOIN inventory_items ch_inv
              ON ch_inv.product_id = ch.id AND ch_inv.source_code = 'default'
            WHERE ch.parent_id = p.id AND ch.status = 'active'
        ) cfg ON p.product_type = 'configurable'
        WHERE p.id = ANY ($1)
          AND p.status = 'active'
          AND p.visibility IN ('catalog_search', 'search')
          -- Header suggestions read current stock from SQL, never the possibly delayed index.
          AND (
              NOT $4::boolean
              OR CASE WHEN p.product_type = 'configurable'
                   THEN COALESCE(cfg.any_in_stock, FALSE)
                   ELSE COALESCE(inv.manage_stock = FALSE OR inv.allow_backorder
                       OR inv.quantity - inv.reserved_qty > 0, FALSE)
                 END
          )
        "#,
        &ids[..],
        store.channel_id,
        store.currency_code.trim(),
        hide_sold_out,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?
    .into_iter()
    .collect();
    let before = results.hits.len();
    results
        .hits
        .retain(|hit| searchable.contains(&hit.product_id));
    // « Voir tous les résultats (N) » must not count the hits dropped here.
    let dropped = before - results.hits.len();
    results.estimated_total_hits = results.estimated_total_hits.saturating_sub(dropped);
    results.total_hits = results.total_hits.map(|t| t.saturating_sub(dropped));
    Ok(results)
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
                sync_product_in_search(&self.pool, self.engine.as_ref(), product_id).await?;
                if job
                    .payload
                    .get("refresh_current_parent")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                {
                    let parent = sqlx::query_scalar!(
                        "SELECT parent_id FROM products WHERE id = $1",
                        product_id
                    )
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(db_err)?
                    .flatten();
                    if let Some(parent) = parent {
                        sync_product_in_search(&self.pool, self.engine.as_ref(), parent).await?;
                    }
                }
                Ok(())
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
                sync_search_settings_all_stores(&self.pool, self.engine.as_ref()).await
            }
            JOB_TYPE_SEARCH_REINDEX_STORE => self.handle_store_reindex(job).await,
            other => Err(GelyanError::Internal {
                message: format!("SearchAsyncJobHandler received unsupported job type '{other}'"),
            }),
        }
    }
}

impl SearchAsyncJobHandler {
    /// Full reindex of the job's store. Two reindexes of one store never run at the same time:
    /// while another one is processing, this job re-enqueues itself a little later (the pending
    /// slot is deduplicated) and completes, so the latest settings are always applied last.
    async fn handle_store_reindex(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let store_id = job
            .payload
            .get("store_id")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| GelyanError::Validation {
                code: "invalid_job_payload".to_owned(),
                message: format!("job '{}' missing valid store_id UUID", job.job_type),
                fields: BTreeMap::new(),
            })?;
        // One reindex per store at a time, even when a job outlives its lease and is reclaimed
        // under the same id: a session advisory lock on a dedicated connection for the whole
        // run (freed on release, or when the session closes).
        let Some(lock) =
            AdvisoryLock::acquire(&self.pool, &[store_reindex_key(store_id)], false).await?
        else {
            // Busy: another reindex of this store runs (settings changed meanwhile, or this row
            // was reclaimed while its first run is still going). Never report this as the
            // rebuild itself: a catch-up runs once the current reindex is done (the pending
            // slot is deduplicated), so a run that then fails is always retried.
            sqlx::query!(
                r#"
                INSERT INTO async_jobs (queue, job_type, payload, max_attempts, run_at)
                VALUES ($3, $1, jsonb_build_object('store_id', $2::uuid), 5,
                        now() + interval '60 seconds')
                ON CONFLICT ((payload->>'store_id'))
                    WHERE job_type = 'search.reindex_store' AND status = 'pending'
                DO NOTHING
                "#,
                JOB_TYPE_SEARCH_REINDEX_STORE,
                store_id,
                SEARCH_REINDEX_QUEUE,
            )
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
            return Ok(());
        };
        // Keep the claim while the run lasts, so another worker never reclaims it (and never
        // marks the row completed) after the visibility timeout.
        let heartbeat = async {
            loop {
                match crate::worker::extend_job_lease(&self.pool, job, REINDEX_LEASE_EXTENSION)
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => {
                        // Another worker owns the job now: its outcome will be discarded, but the
                        // run still refreshes the index, so let it finish.
                        tracing::warn!(job_id = %job.id, "store reindex lost its job lease");
                        break;
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "could not extend the reindex job lease");
                    }
                }
                tokio::time::sleep(REINDEX_LEASE_RENEW_EVERY).await;
            }
            std::future::pending::<()>().await;
        };
        // The heartbeat never completes: the reindex decides the outcome.
        let result = tokio::select! {
            result = self.reindex_locked_store(store_id) => result,
            () = heartbeat => Ok(()),
        };
        lock.release().await;
        result
    }

    async fn reindex_locked_store(&self, store_id: Uuid) -> Result<(), GelyanError> {
        let store_code: Option<String> = sqlx::query_scalar!(
            r#"
            SELECT s.code
            FROM stores s
            JOIN channels c ON c.id = s.channel_id
            WHERE s.id = $1 AND s.is_active = TRUE AND c.is_active = TRUE
            "#,
            store_id,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        // A store deactivated since the job was enqueued has nothing to reindex.
        let Some(store_code) = store_code else {
            return Ok(());
        };
        reindex_store_locked(&self.pool, self.engine.as_ref(), store_id, &store_code).await?;
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn batch_documents_match_individual_reads_with_four_queries_for_simple_products(
        pool: PgPool,
    ) {
        let demo = crate::install_test_catalog(&pool).await.expect("demo");
        let store_id = demo.baseline.store_id;
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = reads.clone();
        let app = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .after_connect(|conn, _| {
                Box::pin(async move {
                    sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                    Ok(())
                })
            })
            .before_acquire(move |_, _| {
                counter.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(true) })
            })
            .connect_with((*pool.connect_options()).clone())
            .await
            .expect("app");
        let store = index_store(&app, store_id).await.unwrap().unwrap();
        let context = DocumentContext::load(&app).await.unwrap();
        let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM products ORDER BY id")
            .fetch_all(&app)
            .await
            .unwrap();
        let batch = build_search_documents(&app, &context, &store, &ids)
            .await
            .unwrap();
        let mut singles = Vec::new();
        for id in ids {
            if let Some(doc) = build_search_document_for_store(&app, store_id, id)
                .await
                .unwrap()
            {
                singles.push(doc);
            }
        }
        assert_eq!(batch, singles);
        assert!(batch.iter().any(|d| d.product_type == "configurable"));
        let simple: Vec<_> = batch
            .iter()
            .filter(|d| d.product_type == "simple")
            .map(|d| d.product_id)
            .collect();
        assert!(simple.len() > 1);
        for ids in [&simple[..1], &simple[..]] {
            reads.store(0, Ordering::SeqCst);
            let docs = build_search_documents(&app, &context, &store, ids)
                .await
                .unwrap();
            assert_eq!(docs.len(), ids.len());
            // Products, categories, category paths and photos: whatever the size of the batch.
            assert_eq!(reads.load(Ordering::SeqCst), 4);
        }
    }
}
