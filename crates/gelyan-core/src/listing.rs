//! Storefront product listings: the full search page and category pages with filters, counts,
//! sorts and pagination (`docs/specs/storefront-search-and-facets.md` §2–§5).
//!
//! The search engine filters, sorts and counts; the cards are then rebuilt from PostgreSQL with
//! the same code as every other listing ([`crate::catalog::load_storefront_cards`]), so prices,
//! prior prices and stock shown on a card are always current. When the engine is unavailable a
//! category page falls back to the SQL listing without filters; the search page reports
//! `search_unavailable`.
//!
//! Privacy: search terms are never logged or stored here.

use crate::search::load_search_index_state;
use std::collections::{BTreeMap, BTreeSet};

use gelyan_ext::{
    AttributeFilter, FacetAttributeCode, FacetRequest, PriceRange, SEARCH_MAX_TOTAL_HITS,
    SearchEngine, SearchFilters, SearchHitPayload, SearchPage, SearchQuery, SearchScope,
    SearchSort,
};
use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, ConfigSelectOptionWithMetadata, CurrencyCode, GelyanError,
    Money, ScopeLevel,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::catalog::{
    ActiveStoreRow, CardMatches, CardVisibility, SqlListingSort, StorefrontProductSummary,
    category_listing_ids_sql, load_storefront_cards, localized_i18n_label, parse_currency,
    resolve_active_store,
};

// ============================================================================
// Store settings (`core_catalog_listing`)
// ============================================================================

/// Module identifier of the store listing settings in `config_values`.
pub const LISTING_MODULE_ID: &str = "core_catalog_listing";
pub const CONFIG_SHOW_OUT_OF_STOCK: &str = "show_out_of_stock_products";
pub const CONFIG_DEFAULT_CATEGORY_SORT: &str = "default_category_sort";
pub const CONFIG_PRODUCTS_PER_PAGE: &str = "products_per_page";
pub const CONFIG_PRICE_FACET_POSITION: &str = "price_facet_position";
pub const CONFIG_AVAILABILITY_FACET_POSITION: &str = "availability_facet_position";
pub const CONFIG_CATEGORY_FACET_POSITION: &str = "category_facet_position";

/// Storefront URL parameters an attribute code may never take (spec §6): a filterable
/// attribute is mirrored as `?<code>=...` next to these.
pub const RESERVED_LISTING_PARAMETERS: &[&str] =
    &["q", "prix", "tri", "page", "stock", "categorie"];

/// Built-in facet codes of the listing API (chips, `applied[].facet`): an attribute filter
/// with one of these codes could not be told apart from the built-in facet.
pub const BUILT_IN_FACET_CODES: &[&str] = &["price", "category", "in_stock"];

/// Campaign and click-id parameters (besides every `utm_*`): kept in shared links and never
/// read as filters, so no attribute filter may use them.
pub const CAMPAIGN_PARAMETERS: &[&str] = &["gclid", "fbclid", "msclkid", "mc_cid", "mc_eid"];

/// Whether `code` can never be an attribute filter code (SQL `search_filter_code_is_reserved`).
#[must_use]
pub fn is_reserved_filter_code(code: &str) -> bool {
    RESERVED_LISTING_PARAMETERS.contains(&code)
        || BUILT_IN_FACET_CODES.contains(&code)
        || CAMPAIGN_PARAMETERS.contains(&code)
        || code.starts_with("utm_")
}

/// Allowed products-per-page values (spec §4).
pub const PAGE_SIZES: [u32; 2] = [24, 48];
/// Most attribute filters one request may carry.
pub const MAX_ATTRIBUTE_FILTERS: usize = 16;
/// Most selected options in one filter.
pub const MAX_VALUES_PER_FILTER: usize = 32;
/// Longest search query, in characters.
pub const MAX_QUERY_CHARS: usize = 200;

/// Effective store listing settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreListingSettings {
    pub show_out_of_stock_products: bool,
    pub default_category_sort: SearchSort,
    pub products_per_page: u32,
    pub price_facet_position: i32,
    pub availability_facet_position: i32,
    pub category_facet_position: i32,
}

impl Default for StoreListingSettings {
    fn default() -> Self {
        Self {
            show_out_of_stock_products: true,
            default_category_sort: SearchSort::Newest,
            products_per_page: 24,
            price_facet_position: 10,
            availability_facet_position: 20,
            category_facet_position: 0,
        }
    }
}

fn fr(label: &str, desc: Option<&str>) -> BTreeMap<String, ConfigI18nText> {
    BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
}

fn position_field(
    path: &str,
    label: &str,
    fr_label: &str,
    default: i64,
) -> ConfigFieldSchemaWithMetadata {
    ConfigFieldSchemaWithMetadata {
        path: path.to_owned(),
        label: label.to_owned(),
        description: Some("Ascending order of this filter in the filter panel.".to_owned()),
        field_type: ConfigFieldType::Integer,
        required: false,
        default_value: Some(json!(default)),
        options: Vec::new(),
        min: Some(0),
        max: Some(10_000),
        advanced: false,
        unit: None,
        i18n: fr(
            fr_label,
            Some(
                "Ordre croissant dans le panneau de filtres, avec les positions des attributs (0 à 10 000).",
            ),
        ),
    }
}

/// Declarative configuration schema of `core_catalog_listing` with `fr-FR` metadata.
#[must_use]
pub fn core_catalog_listing_config_section_with_metadata() -> ConfigSectionSchemaWithMetadata {
    let sort_option = |value: &str, label: &str, fr_label: &str| ConfigSelectOptionWithMetadata {
        value: value.to_owned(),
        label: label.to_owned(),
        i18n: fr(fr_label, None),
    };
    ConfigSectionSchemaWithMetadata {
        module_id: LISTING_MODULE_ID.to_owned(),
        section_id: "listing".to_owned(),
        label: "Product listings and filters".to_owned(),
        description: Some(
            "Category pages and the search page: out-of-stock products, default sort, page size and filter positions."
                .to_owned(),
        ),
        scope_level: ScopeLevel::Store,
        category: ConfigSectionCategory::Search,
        order: 20,
        i18n: fr(
            "Listes de produits et filtres",
            Some("Pages catégorie et page de recherche : produits en rupture, tri par défaut, produits par page et positions des filtres."),
        ),
        fields: vec![
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_SHOW_OUT_OF_STOCK.to_owned(),
                label: "Show out-of-stock products".to_owned(),
                description: Some(
                    "When off, listings and search only show in-stock products; when on, shoppers can hide them with the availability filter."
                        .to_owned(),
                ),
                field_type: ConfigFieldType::Boolean,
                required: false,
                default_value: Some(json!(true)),
                options: Vec::new(),
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Afficher les produits en rupture de stock",
                    Some("Si désactivé, les listes et la recherche n'affichent que les produits en stock ; sinon, le client peut les masquer avec le filtre « En stock uniquement »."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_DEFAULT_CATEGORY_SORT.to_owned(),
                label: "Default category sort".to_owned(),
                description: Some("Order of a category page when the shopper has not chosen one.".to_owned()),
                field_type: ConfigFieldType::Select,
                required: true,
                default_value: Some(json!("newest")),
                options: vec![
                    sort_option("newest", "Newest", "Nouveautés"),
                    sort_option("price_asc", "Price, low to high", "Prix croissant"),
                    sort_option("price_desc", "Price, high to low", "Prix décroissant"),
                    sort_option("name_asc", "Name (A–Z)", "Nom (A à Z)"),
                ],
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Tri par défaut des catégories",
                    Some("Ordre d'une page catégorie tant que le client n'en a pas choisi un autre."),
                ),
            },
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_PRODUCTS_PER_PAGE.to_owned(),
                label: "Products per page".to_owned(),
                description: Some("Number of products on each listing page.".to_owned()),
                field_type: ConfigFieldType::Select,
                required: true,
                default_value: Some(json!("24")),
                options: vec![
                    sort_option("24", "24", "24 produits"),
                    sort_option("48", "48", "48 produits"),
                ],
                min: None,
                max: None,
                advanced: false,
                unit: None,
                i18n: fr(
                    "Produits par page",
                    Some("Nombre de produits sur chaque page de liste."),
                ),
            },
            position_field(CONFIG_PRICE_FACET_POSITION, "Price filter position", "Position du filtre Prix", 10),
            position_field(
                CONFIG_AVAILABILITY_FACET_POSITION,
                "Availability filter position",
                "Position du filtre Disponibilité",
                20,
            ),
            position_field(
                CONFIG_CATEGORY_FACET_POSITION,
                "Category filter position (search page)",
                "Position du filtre Catégorie (page de recherche)",
                0,
            ),
        ],
    }
}

/// Declarative configuration schema of `core_catalog_listing`.
#[must_use]
pub fn core_catalog_listing_config_section() -> gelyan_types::ConfigSectionSchema {
    core_catalog_listing_config_section_with_metadata().into()
}

/// Resolve `core_catalog_listing` for `(channel_id, store_id)` (store over channel over global).
pub async fn load_store_listing_settings(
    pool: &PgPool,
    channel_id: Uuid,
    store_id: Uuid,
) -> Result<StoreListingSettings, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT scope_type, path, value_json
        FROM config_values
        WHERE module_id = 'core_catalog_listing'
          AND (
              (scope_type = 'global' AND scope_id IS NULL)
              OR (scope_type = 'channel' AND scope_id = $1)
              OR (scope_type = 'store' AND scope_id = $2)
          )
        "#,
        channel_id,
        store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok(resolve_listing_settings(rows.into_iter().filter_map(|r| {
        r.value_json.map(|value| (r.scope_type, r.path, value))
    })))
}

fn scope_rank(scope: &str) -> u8 {
    match scope {
        "store" => 3,
        "channel" => 2,
        _ => 1,
    }
}

fn resolve_listing_settings(
    rows: impl Iterator<Item = (String, String, serde_json::Value)>,
) -> StoreListingSettings {
    let mut best: BTreeMap<String, (u8, serde_json::Value)> = BTreeMap::new();
    for (scope, path, value) in rows {
        let rank = scope_rank(&scope);
        if best.get(&path).is_none_or(|(r, _)| rank > *r) {
            best.insert(path, (rank, value));
        }
    }
    let get = |path: &str| best.get(path).map(|(_, v)| v);
    let mut settings = StoreListingSettings::default();
    if let Some(v) = get(CONFIG_SHOW_OUT_OF_STOCK).and_then(serde_json::Value::as_bool) {
        settings.show_out_of_stock_products = v;
    }
    if let Some(sort) = get(CONFIG_DEFAULT_CATEGORY_SORT)
        .and_then(serde_json::Value::as_str)
        .and_then(SearchSort::parse)
        .filter(|s| *s != SearchSort::Relevance)
    {
        settings.default_category_sort = sort;
    }
    if let Some(size) = get(CONFIG_PRODUCTS_PER_PAGE)
        .and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| PAGE_SIZES.contains(n))
    {
        settings.products_per_page = size;
    }
    let position = |path: &str, default: i32| {
        get(path)
            .and_then(serde_json::Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| (0..=10_000).contains(n))
            .unwrap_or(default)
    };
    settings.price_facet_position =
        position(CONFIG_PRICE_FACET_POSITION, settings.price_facet_position);
    settings.availability_facet_position = position(
        CONFIG_AVAILABILITY_FACET_POSITION,
        settings.availability_facet_position,
    );
    settings.category_facet_position = position(
        CONFIG_CATEGORY_FACET_POSITION,
        settings.category_facet_position,
    );
    settings
}

// ============================================================================
// Filter attributes
// ============================================================================

/// Data types an attribute filter supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterDataType {
    Select,
    Multiselect,
    Boolean,
}

/// One option of a filter attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterOption {
    pub code: String,
    pub label_i18n: serde_json::Value,
    pub sort_order: i32,
}

/// An attribute marked as a filter on category pages, on the search page, or both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterAttribute {
    pub id: Uuid,
    pub code: FacetAttributeCode,
    pub data_type: FilterDataType,
    pub label_i18n: serde_json::Value,
    pub is_filterable: bool,
    pub is_filterable_in_search: bool,
    pub facet_position: i32,
    pub options: Vec<FilterOption>,
}

impl FilterAttribute {
    fn applies_to(&self, context: ListingKind) -> bool {
        match context {
            ListingKind::Search => self.is_filterable_in_search,
            ListingKind::Category => self.is_filterable,
        }
    }

    /// Option codes of this filter in display order (`true`, `false` for a boolean).
    fn option_codes(&self) -> Vec<(String, i32)> {
        match self.data_type {
            FilterDataType::Boolean => vec![("true".to_owned(), 0), ("false".to_owned(), 1)],
            _ => self
                .options
                .iter()
                .map(|o| (o.code.clone(), o.sort_order))
                .collect(),
        }
    }

    fn option_label(&self, code: &str, locale: &str) -> String {
        match self.data_type {
            FilterDataType::Boolean => if code == "true" { "Oui" } else { "Non" }.to_owned(),
            _ => self.options.iter().find(|o| o.code == code).map_or_else(
                || code.to_owned(),
                |o| localized_i18n_label(&o.label_i18n, locale, code),
            ),
        }
    }
}

/// Every attribute marked as a filter (category or search), ordered by `facet_position`.
/// Attributes whose code is not a valid facet code are skipped (never turned into a field).
pub async fn load_filter_attributes(pool: &PgPool) -> Result<Vec<FilterAttribute>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT id, code, data_type, label_i18n, is_filterable, is_filterable_in_search, facet_position
        FROM attribute_definitions
        WHERE (is_filterable OR is_filterable_in_search)
          AND data_type IN ('select', 'multiselect', 'boolean')
        ORDER BY facet_position ASC, code ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let options = sqlx::query!(
        r#"
        SELECT attribute_id, code, label_i18n, sort_order
        FROM attribute_options
        WHERE attribute_id = ANY($1::uuid[])
        ORDER BY sort_order ASC, code ASC
        "#,
        &ids,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut by_attribute: BTreeMap<Uuid, Vec<FilterOption>> = BTreeMap::new();
    for o in options {
        by_attribute
            .entry(o.attribute_id)
            .or_default()
            .push(FilterOption {
                code: o.code,
                label_i18n: o.label_i18n,
                sort_order: o.sort_order,
            });
    }
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let code = FacetAttributeCode::parse(&r.code)?;
            let data_type = match r.data_type.as_str() {
                "select" => FilterDataType::Select,
                "multiselect" => FilterDataType::Multiselect,
                "boolean" => FilterDataType::Boolean,
                _ => return None,
            };
            Some(FilterAttribute {
                options: by_attribute.remove(&r.id).unwrap_or_default(),
                id: r.id,
                code,
                data_type,
                label_i18n: r.label_i18n,
                is_filterable: r.is_filterable,
                is_filterable_in_search: r.is_filterable_in_search,
                facet_position: r.facet_position,
            })
        })
        .collect())
}

/// Attribute codes usable as filters on category pages and on the search page (published by
/// `/bootstrap` so the storefront forwards only these URL parameters).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ListingFilterCodes {
    pub category: Vec<String>,
    pub search: Vec<String>,
}

/// Same definitions, predicate and order as `load_filter_attributes`, without their options:
/// the bootstrap only needs the codes.
pub async fn load_listing_filter_codes(pool: &PgPool) -> Result<ListingFilterCodes, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT code, is_filterable, is_filterable_in_search
        FROM attribute_definitions
        WHERE (is_filterable OR is_filterable_in_search)
          AND data_type IN ('select', 'multiselect', 'boolean')
        ORDER BY facet_position ASC, code ASC
        "#
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut codes = ListingFilterCodes::default();
    for r in rows {
        let Some(code) = FacetAttributeCode::parse(&r.code) else {
            continue;
        };
        if r.is_filterable {
            codes.category.push(code.as_str().to_owned());
        }
        if r.is_filterable_in_search {
            codes.search.push(code.as_str().to_owned());
        }
    }
    Ok(codes)
}

/// Top-level categories of a store, read from SQL only: the storefront's way out when the search
/// engine is down (published by `/bootstrap`).
pub async fn load_main_categories(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<Vec<ListingCategoryLink>, GelyanError> {
    load_child_categories(pool, store_id, None).await
}

// ============================================================================
// Request, response and errors
// ============================================================================

/// Which page a listing serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListingKind {
    Search,
    Category,
}

/// A listing request as received (raw codes and values, validated by [`run_listing`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListingRequest {
    pub store_code: Option<String>,
    /// Search terms (search page only).
    pub query: Option<String>,
    /// Category page id (category page only).
    pub category_page: Option<Uuid>,
    /// `(attribute code, option codes)` in request order.
    pub attribute_filters: Vec<(String, Vec<String>)>,
    pub price: Option<PriceRange>,
    pub in_stock_only: bool,
    /// Selected category (search page only).
    pub category: Option<Uuid>,
    pub sort: Option<String>,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
}

/// Why a listing request failed.
#[derive(Debug)]
pub enum ListingError {
    /// `400 invalid_listing_query`: unknown attribute or sort, malformed or too long value.
    Invalid { message: String },
    /// `404`: unknown category, or a page past the last one.
    NotFound(GelyanError),
    /// `503 search_unavailable`: the search engine did not answer (search page only).
    SearchUnavailable,
    /// Anything else (database, …).
    Other(GelyanError),
}

impl From<GelyanError> for ListingError {
    fn from(err: GelyanError) -> Self {
        match err {
            GelyanError::NotFound { .. } => Self::NotFound(err),
            other => Self::Other(other),
        }
    }
}

/// Trimmed search terms, refused when longer than [`MAX_QUERY_CHARS`] or with control
/// characters. Shared by the search page and the header (instant) search.
pub fn validate_search_terms(raw: Option<&str>) -> Result<String, ListingError> {
    let raw = raw.unwrap_or("");
    // Checked on the raw value: trimming would silently drop a leading or trailing tab or
    // line break that is refused anywhere else in the query.
    if raw.chars().any(char::is_control) {
        return Err(invalid("the search query contains control characters"));
    }
    let q = raw.trim().to_owned();
    if q.chars().count() > MAX_QUERY_CHARS {
        return Err(invalid(format!(
            "the search query is longer than {MAX_QUERY_CHARS} characters"
        )));
    }
    Ok(q)
}

fn invalid(message: impl Into<String>) -> ListingError {
    ListingError::Invalid {
        message: message.into(),
    }
}

/// Kind of a facet in the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListingFacetKind {
    /// Attribute options (checkboxes).
    Options,
    /// Top-level categories (search page, checkboxes, one selectable).
    Category,
    /// « En stock uniquement » switch.
    Availability,
    /// Price range.
    Price,
}

/// One option of a facet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingFacetOption {
    pub code: String,
    pub label: String,
    pub count: u64,
    pub selected: bool,
}

/// Price facet bounds. Bounds are the cheapest and dearest displayed prices without the price
/// filter; the storefront shows the display strings and never formats money.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingPriceFacet {
    pub min_minor: i64,
    pub max_minor: i64,
    pub min_display: String,
    pub max_display: String,
    /// Whole currency units around the bounds (`floor(min)`, `ceil(max)`), for the number fields.
    pub min_whole: i64,
    pub max_whole: i64,
    /// Minor units in one whole currency unit (`100` for EUR): the storefront turns a typed
    /// whole amount into minor units with it and never formats or rounds money.
    pub minor_per_unit: i64,
    pub selected_min_minor: Option<i64>,
    pub selected_max_minor: Option<i64>,
    /// Selected bounds in whole units for the fields (`floor(min)`, `ceil(max)`), so the
    /// storefront never divides money.
    pub selected_min_whole: Option<i64>,
    pub selected_max_whole: Option<i64>,
}

/// One facet of the panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingFacet {
    /// Attribute code, or `price`, `in_stock`, `category`.
    pub code: String,
    /// French label.
    pub label: String,
    pub kind: ListingFacetKind,
    pub position: i32,
    pub options: Vec<ListingFacetOption>,
    pub price: Option<ListingPriceFacet>,
}

/// An active filter, as a removable chip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedListingFilter {
    /// Facet code (attribute code, `price`, `in_stock`, `category`).
    pub facet: String,
    pub facet_label: String,
    /// Option code, `"<min>-<max>"` in minor units, `"1"` or a category id.
    pub value: String,
    pub label: String,
}

/// A sort the shopper can pick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingSortOption {
    pub code: SearchSort,
    pub label: String,
    pub selected: bool,
}

/// A sub-category link of a category page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingCategoryLink {
    pub id: Uuid,
    pub name: String,
    /// Canonical category path (without the `/c/` page prefix).
    pub path: String,
}

/// One page of a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListingPage {
    pub kind: ListingKind,
    pub query: Option<String>,
    pub items: Vec<StorefrontProductSummary>,
    /// Matching products, capped at [`SEARCH_MAX_TOTAL_HITS`].
    pub total: u64,
    /// `true` when more products match than can be paged through (refine the search).
    pub total_capped: bool,
    pub page: u32,
    pub page_size: u32,
    pub page_count: u32,
    pub sort: SearchSort,
    pub sorts: Vec<ListingSortOption>,
    pub facets: Vec<ListingFacet>,
    pub applied: Vec<AppliedListingFilter>,
    /// `true` when the search engine did not answer and the SQL listing is shown without filters.
    pub facets_unavailable: bool,
    /// Sub-categories of a category page (links, not a filter).
    pub subcategories: Vec<ListingCategoryLink>,
    /// Top-level categories of the store (search page empty and unavailable states).
    pub main_categories: Vec<ListingCategoryLink>,
}

// ============================================================================
// Validation
// ============================================================================

fn is_option_code(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

fn sort_label(sort: SearchSort) -> &'static str {
    match sort {
        SearchSort::Relevance => "Pertinence",
        SearchSort::Newest => "Nouveautés",
        SearchSort::PriceAsc => "Prix croissant",
        SearchSort::PriceDesc => "Prix décroissant",
        SearchSort::NameAsc => "Nom (A à Z)",
    }
}

fn sorts_for(kind: ListingKind, degraded: bool) -> Vec<SearchSort> {
    if degraded {
        return vec![
            SearchSort::Newest,
            SearchSort::PriceAsc,
            SearchSort::PriceDesc,
        ];
    }
    match kind {
        ListingKind::Search => vec![
            SearchSort::Relevance,
            SearchSort::Newest,
            SearchSort::PriceAsc,
            SearchSort::PriceDesc,
            SearchSort::NameAsc,
        ],
        ListingKind::Category => vec![
            SearchSort::Newest,
            SearchSort::PriceAsc,
            SearchSort::PriceDesc,
            SearchSort::NameAsc,
        ],
    }
}

/// Last page reachable for `page_size` under the [`SEARCH_MAX_TOTAL_HITS`] cap.
#[must_use]
pub fn max_page(page_size: u32) -> u32 {
    let cap = u32::try_from(SEARCH_MAX_TOTAL_HITS).unwrap_or(u32::MAX);
    cap.div_ceil(page_size.max(1))
}

struct ValidatedRequest {
    kind: ListingKind,
    query: String,
    /// Selected attribute filters, known options only, in facet order.
    attributes: Vec<(FilterAttribute, Vec<String>)>,
    price: Option<PriceRange>,
    in_stock_only: bool,
    category: Option<Uuid>,
    sort: SearchSort,
    page: u32,
    page_size: u32,
}

fn validate_request(
    request: &ListingRequest,
    kind: ListingKind,
    filter_attributes: &[FilterAttribute],
    settings: &StoreListingSettings,
) -> Result<ValidatedRequest, ListingError> {
    let query = match kind {
        ListingKind::Search => validate_search_terms(request.query.as_deref())?,
        ListingKind::Category => String::new(),
    };
    if kind == ListingKind::Category && request.category.is_some() {
        return Err(invalid(
            "the category filter is only available on the search page",
        ));
    }
    if request.attribute_filters.len() > MAX_ATTRIBUTE_FILTERS {
        return Err(invalid(format!(
            "at most {MAX_ATTRIBUTE_FILTERS} attribute filters"
        )));
    }

    let mut selected: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (code, values) in &request.attribute_filters {
        let Some(attribute) = filter_attributes
            .iter()
            .find(|a| a.code.as_str() == code && a.applies_to(kind))
        else {
            return Err(invalid(format!("unknown filter '{}'", truncate(code))));
        };
        if values.len() > MAX_VALUES_PER_FILTER {
            return Err(invalid(format!(
                "at most {MAX_VALUES_PER_FILTER} values per filter"
            )));
        }
        let entry = selected
            .entry(attribute.code.as_str().to_owned())
            .or_default();
        for value in values {
            let well_formed = match attribute.data_type {
                FilterDataType::Boolean => value == "true" || value == "false",
                _ => is_option_code(value),
            };
            if !well_formed {
                return Err(invalid(format!(
                    "malformed value for filter '{}'",
                    attribute.code
                )));
            }
            // Unknown option codes are ignored: an old bookmark still works.
            if attribute.option_codes().iter().any(|(c, _)| c == value) {
                entry.insert(value.clone());
            }
        }
    }
    let attributes = filter_attributes
        .iter()
        .filter_map(|a| {
            let values = selected.remove(a.code.as_str())?;
            (!values.is_empty()).then(|| (a.clone(), values.into_iter().collect()))
        })
        .collect();

    let price = match request.price {
        Some(range) => {
            if range.min_minor.is_some_and(|n| n < 0) || range.max_minor.is_some_and(|n| n < 0) {
                return Err(invalid("price bounds must not be negative"));
            }
            if let (Some(min), Some(max)) = (range.min_minor, range.max_minor)
                && min > max
            {
                return Err(invalid("the minimum price is above the maximum price"));
            }
            (!range.is_open()).then_some(range)
        }
        None => None,
    };

    let sort = match request.sort.as_deref() {
        None => match kind {
            ListingKind::Search => SearchSort::Relevance,
            ListingKind::Category => settings.default_category_sort,
        },
        Some(raw) => {
            let sort = SearchSort::parse(raw).ok_or_else(|| invalid("unknown sort"))?;
            if kind == ListingKind::Category && sort == SearchSort::Relevance {
                return Err(invalid(
                    "the relevance sort is only available on the search page",
                ));
            }
            sort
        }
    };

    let page_size = match request.page_size {
        None => settings.products_per_page,
        Some(size) if PAGE_SIZES.contains(&size) => size,
        Some(_) => return Err(invalid("page_size must be 24 or 48")),
    };
    let page = request.page.unwrap_or(1);
    if page == 0 || page > max_page(page_size) {
        return Err(invalid(format!(
            "page must be between 1 and {} ({SEARCH_MAX_TOTAL_HITS} results at most)",
            max_page(page_size)
        )));
    }

    Ok(ValidatedRequest {
        kind,
        query,
        attributes,
        price,
        in_stock_only: request.in_stock_only && settings.show_out_of_stock_products,
        category: if kind == ListingKind::Search {
            request.category
        } else {
            None
        },
        sort,
        page,
        page_size,
    })
}

fn truncate(raw: &str) -> String {
    raw.chars().take(64).filter(|c| !c.is_control()).collect()
}

// ============================================================================
// Running a listing
// ============================================================================

struct CategoryRow {
    id: Uuid,
    ltree_path: String,
}

async fn load_filter_category_name(
    pool: &PgPool,
    store: &ActiveStoreRow,
    category_id: Uuid,
) -> Result<Option<String>, ListingError> {
    let name = sqlx::query_scalar!(
        r#"
        SELECT ct.name
        FROM categories c
        JOIN category_translations ct ON ct.category_id = c.id AND ct.store_id = $2
        JOIN stores s ON s.id = $2
        JOIN categories root ON root.id = s.root_category_id
        WHERE c.id = $1 AND c.is_active = TRUE AND c.path <@ root.path AND c.id <> root.id
        "#,
        category_id,
        store.store_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(name)
}

async fn load_page_category(
    pool: &PgPool,
    store: &ActiveStoreRow,
    category_id: Uuid,
) -> Result<CategoryRow, ListingError> {
    let row = sqlx::query!(
        r#"
        SELECT c.id, c.path::text AS "ltree_path!"
        FROM categories c
        JOIN category_translations ct ON ct.category_id = c.id AND ct.store_id = $2
        JOIN stores s ON s.id = $2
        JOIN categories root ON root.id = s.root_category_id
        WHERE c.id = $1 AND c.is_active = TRUE AND c.path <@ root.path
        "#,
        category_id,
        store.store_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    row.map(|r| CategoryRow {
        id: r.id,
        ltree_path: r.ltree_path,
    })
    .ok_or_else(|| {
        ListingError::NotFound(GelyanError::NotFound {
            resource: format!("category {category_id}"),
        })
    })
}

/// Active, routed child categories of `parent_id` (or of the store root when `None`).
async fn load_child_categories(
    pool: &PgPool,
    store_id: Uuid,
    parent_id: Option<Uuid>,
) -> Result<Vec<ListingCategoryLink>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        SELECT c.id, ct.name, ra.path
        FROM categories c
        JOIN stores s ON s.id = $1
        JOIN category_translations ct ON ct.category_id = c.id AND ct.store_id = s.id
        JOIN route_aliases ra
          ON ra.store_id = s.id AND ra.target_type = 'category' AND ra.target_id = c.id
         AND ra.http_status = 200
        WHERE c.is_active = TRUE
          AND c.parent_id = COALESCE($2::uuid, s.root_category_id)
        ORDER BY c.position ASC, ct.name ASC, c.id ASC
        "#,
        store_id,
        parent_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok(rows
        .into_iter()
        .map(|r| ListingCategoryLink {
            id: r.id,
            name: r.name,
            path: r.path,
        })
        .collect())
}

fn ten_pow(minor_units: u32) -> i64 {
    10_i64.checked_pow(minor_units).unwrap_or(1)
}

fn display_minor(minor: i64, minor_units: u32, currency: CurrencyCode, locale: &str) -> String {
    Money::new(Decimal::new(minor, minor_units), currency)
        .display_for_locale_with_minor_units(locale, minor_units)
}

/// Run a listing: validate, query the engine (or fall back to SQL for a category page), rebuild
/// the cards and assemble facets, chips and sorts.
pub async fn run_listing(
    pool: &PgPool,
    engine: Option<&dyn SearchEngine>,
    request: &ListingRequest,
) -> Result<ListingPage, ListingError> {
    let kind = if request.category_page.is_some() {
        ListingKind::Category
    } else {
        ListingKind::Search
    };
    let store = resolve_active_store(pool, request.store_code.as_deref()).await?;
    let settings = load_store_listing_settings(pool, store.channel_id, store.store_id).await?;
    let filter_attributes = load_filter_attributes(pool).await?;
    let mut valid = validate_request(request, kind, &filter_attributes, &settings)?;
    // What the store index really holds: an attribute the merchant just made a filter is only
    // asked for once its settings reached the engine (an unknown facet fails the whole
    // multi-search), and category pages wait for documents of the current schema.
    let index_state = load_search_index_state(pool, store.store_id).await?;
    valid
        .attributes
        .retain(|(a, _)| index_state.can_filter(&a.code.field_name()));
    // The P1.4f sorts need `created_at_ts` and `name_sort`, sortable only once the P1.4f
    // settings reached the engine (recorded with `category_path_ids`): until then, a search
    // keeps its relevance order instead of failing (category pages use the SQL fallback).
    let sorts_pending = kind == ListingKind::Search && !index_state.can_filter("category_path_ids");
    if sorts_pending {
        valid.sort = SearchSort::Relevance;
    }
    let currency = parse_currency(&store.currency_code)?;
    let minor_units = u32::try_from(store.currency_minor_units).unwrap_or(2);

    let category = match request.category_page {
        Some(id) => Some(load_page_category(pool, &store, id).await?),
        None => None,
    };
    let subcategories = match &category {
        Some(cat) => load_child_categories(pool, store.store_id, Some(cat.id)).await?,
        None => Vec::new(),
    };
    let main_categories = load_child_categories(pool, store.store_id, None).await?;
    // The search page's category filter must be an active category of this store's tree (a
    // sub-category is allowed and keeps its own name on the chip).
    let filter_category_name = match valid.category {
        Some(id) => Some(
            load_filter_category_name(pool, &store, id)
                .await?
                .ok_or_else(|| invalid("unknown category for this store"))?,
        ),
        None => None,
    };

    // A lost index recreated empty by a settings push or a document write must never be read
    // as an empty catalogue. Only a completed full reindex clears this state (the category
    // page below keeps its SQL fallback through `documents_listable`).
    if kind == ListingKind::Search && index_state.rebuild_required {
        return Err(ListingError::SearchUnavailable);
    }

    if let Some(cat) = &category
        && !index_state.documents_listable()
    {
        tracing::info!(
            store = %store.store_code,
            "store index not rebuilt for a listing document schema yet; category listed from SQL"
        );
        return sql_fallback(
            pool,
            &store,
            currency,
            minor_units,
            cat,
            &valid,
            &settings,
            subcategories,
            main_categories,
        )
        .await;
    }

    let context_attributes: Vec<&FilterAttribute> = filter_attributes
        .iter()
        .filter(|a| a.applies_to(kind) && index_state.can_filter(&a.code.field_name()))
        .collect();

    // Built-in fields are only asked for once the index settings filter them (an index from
    // before P1.4f may still be waiting for its settings); visibility is then checked again
    // in SQL when the cards are built. A shopper's own category filter cannot be dropped
    // silently: without the field, the search is reported unavailable.
    if valid.category.is_some() && !index_state.can_filter("category_path_ids") {
        return Err(ListingError::SearchUnavailable);
    }
    let scope = match kind {
        ListingKind::Search => SearchScope::Search,
        ListingKind::Category => SearchScope::Catalog,
    };
    let scope_field = match scope {
        SearchScope::Search => "visible_in_search",
        SearchScope::Catalog => "visible_in_catalog",
    };
    let stock_filterable = index_state.can_filter("in_stock");
    let search_query = SearchQuery {
        store_code: store.store_code.clone(),
        query: valid.query.clone(),
        filters: SearchFilters {
            scope: index_state.can_filter(scope_field).then_some(scope),
            category_page: category.as_ref().map(|c| c.id),
            require_in_stock: !settings.show_out_of_stock_products && stock_filterable,
            attributes: valid
                .attributes
                .iter()
                .map(|(a, values)| AttributeFilter {
                    attribute: a.code.clone(),
                    values: values.clone(),
                })
                .collect(),
            category: valid.category,
            price: valid.price,
            in_stock_only: valid.in_stock_only && stock_filterable,
        },
        facets: FacetRequest {
            attributes: context_attributes.iter().map(|a| a.code.clone()).collect(),
            categories: kind == ListingKind::Search && index_state.can_filter("category_path_ids"),
            availability: settings.show_out_of_stock_products && stock_filterable,
            price_stats: true,
        },
        sort: valid.sort,
        page: Some(SearchPage {
            page: valid.page,
            hits_per_page: valid.page_size,
        }),
        hit_payload: SearchHitPayload::Ids,
        offer_facets: index_state.documents_listable()
            && index_state.can_filter("offers.price_minor"),
        ..SearchQuery::default()
    };

    let outcome = match engine {
        Some(engine) => engine.search(&search_query).await,
        None => Err(GelyanError::ServiceUnavailable {
            message: "no search engine registered".to_owned(),
        }),
    };
    if let (Err(GelyanError::NotFound { .. }), Some(engine)) = (&outcome, engine) {
        // The store index disappeared: never read that as an empty catalogue.
        // Reporting is best effort: a failure here must not cost the page its SQL fallback.
        if let Err(err) = crate::search::mark_store_index_lost(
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
    }
    let results = match outcome {
        Ok(results) => results,
        Err(err) => {
            // Never log the search terms: only the store and the error.
            tracing::warn!(
                store = %store.store_code,
                listing = ?kind,
                error = %err,
                "search engine unavailable for a storefront listing"
            );
            return match category {
                Some(cat) => {
                    sql_fallback(
                        pool,
                        &store,
                        currency,
                        minor_units,
                        &cat,
                        &valid,
                        &settings,
                        subcategories,
                        main_categories,
                    )
                    .await
                }
                None => Err(ListingError::SearchUnavailable),
            };
        }
    };

    let total_raw = u64::try_from(results.total_hits.unwrap_or(results.estimated_total_hits))
        .unwrap_or(u64::MAX);
    let cap = u64::try_from(SEARCH_MAX_TOTAL_HITS).unwrap_or(u64::MAX);
    let total = total_raw.min(cap);
    let total_capped = total_raw >= cap || results.projection_truncated;
    let page_count = u32::try_from(total.div_ceil(u64::from(valid.page_size))).unwrap_or(u32::MAX);
    if valid.page > 1 && valid.page > page_count {
        return Err(ListingError::NotFound(GelyanError::NotFound {
            resource: format!("listing page {}", valid.page),
        }));
    }

    let items = load_storefront_cards(
        pool,
        &store,
        currency,
        minor_units,
        &results.hit_ids,
        CardVisibility::from(scope),
        Some(CardMatches {
            variants: &results.matching_variants,
            chosen_by_shopper: !valid.attributes.is_empty()
                || valid.price.is_some()
                || valid.in_stock_only,
        }),
        !settings.show_out_of_stock_products || valid.in_stock_only,
    )
    .await?;
    // A hit no longer listable here (archived, visibility changed since its last indexing) is
    // dropped by the SQL check above; the total drops with it so the count matches the cards of
    // a one-page list. The page count stays the engine's: later pages keep their own hits and
    // must stay reachable. Facet counts keep the hit until the product's search job runs.
    let total = total_after_dropped_hits(
        total,
        results.hit_ids.len(),
        items.len(),
        valid.page,
        valid.page_size,
    );

    let mut facets = Vec::new();
    let mut applied = Vec::new();
    let locale = store.locale.as_str();

    // Category facet (search page): the store's top-level categories with counts.
    if kind == ListingKind::Search {
        let options: Vec<ListingFacetOption> = main_categories
            .iter()
            .filter_map(|cat| {
                let count = results.facets.categories.get(&cat.id).copied().unwrap_or(0);
                let selected = valid.category == Some(cat.id);
                (count > 0 || selected).then(|| ListingFacetOption {
                    code: cat.id.to_string(),
                    label: cat.name.clone(),
                    count,
                    selected,
                })
            })
            .collect();
        if let (Some(selected), Some(label)) = (valid.category, filter_category_name.clone()) {
            applied.push(AppliedListingFilter {
                facet: "category".to_owned(),
                facet_label: "Catégorie".to_owned(),
                value: selected.to_string(),
                label,
            });
        }
        if !options.is_empty() {
            facets.push(ListingFacet {
                code: "category".to_owned(),
                label: "Catégorie".to_owned(),
                kind: ListingFacetKind::Category,
                position: settings.category_facet_position,
                options,
                price: None,
            });
        }
    }

    // Attribute facets.
    for attribute in &context_attributes {
        let counts = results.facets.attributes.get(&attribute.code);
        let selected: &[String] = valid
            .attributes
            .iter()
            .find(|(a, _)| a.code == attribute.code)
            .map_or(&[], |(_, values)| values.as_slice());
        let facet_label =
            localized_i18n_label(&attribute.label_i18n, locale, attribute.code.as_str());
        let mut codes = attribute.option_codes();
        codes.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let options: Vec<ListingFacetOption> = codes
            .into_iter()
            .filter_map(|(code, _)| {
                let count = counts.and_then(|c| c.get(&code)).copied().unwrap_or(0);
                let is_selected = selected.contains(&code);
                (count > 0 || is_selected).then(|| ListingFacetOption {
                    label: attribute.option_label(&code, locale),
                    code,
                    count,
                    selected: is_selected,
                })
            })
            .collect();
        for value in selected {
            applied.push(AppliedListingFilter {
                facet: attribute.code.as_str().to_owned(),
                facet_label: facet_label.clone(),
                value: value.clone(),
                label: attribute.option_label(value, locale),
            });
        }
        if !options.is_empty() {
            facets.push(ListingFacet {
                code: attribute.code.as_str().to_owned(),
                label: facet_label,
                kind: ListingFacetKind::Options,
                position: attribute.facet_position,
                options,
                price: None,
            });
        }
    }

    // Price facet.
    let unit = ten_pow(minor_units);
    if let Some(stats) = results.facets.price {
        facets.push(ListingFacet {
            code: "price".to_owned(),
            label: "Prix".to_owned(),
            kind: ListingFacetKind::Price,
            position: settings.price_facet_position,
            options: Vec::new(),
            price: Some(ListingPriceFacet {
                min_minor: stats.min_minor,
                max_minor: stats.max_minor,
                min_display: display_minor(stats.min_minor, minor_units, currency, locale),
                max_display: display_minor(stats.max_minor, minor_units, currency, locale),
                min_whole: stats.min_minor.div_euclid(unit),
                max_whole: stats.max_minor.div_euclid(unit)
                    + i64::from(stats.max_minor.rem_euclid(unit) != 0),
                minor_per_unit: unit,
                selected_min_minor: valid.price.and_then(|p| p.min_minor),
                selected_max_minor: valid.price.and_then(|p| p.max_minor),
                selected_min_whole: valid
                    .price
                    .and_then(|p| p.min_minor)
                    .map(|m| m.div_euclid(unit)),
                selected_max_whole: valid
                    .price
                    .and_then(|p| p.max_minor)
                    .map(|m| m.div_euclid(unit) + i64::from(m.rem_euclid(unit) != 0)),
            }),
        });
    }
    if let Some(range) = valid.price {
        let label = match (range.min_minor, range.max_minor) {
            (Some(min), Some(max)) => format!(
                "{} à {}",
                display_minor(min, minor_units, currency, locale),
                display_minor(max, minor_units, currency, locale)
            ),
            (Some(min), None) => format!(
                "À partir de {}",
                display_minor(min, minor_units, currency, locale)
            ),
            (None, Some(max)) => format!(
                "Jusqu'à {}",
                display_minor(max, minor_units, currency, locale)
            ),
            (None, None) => String::new(),
        };
        applied.push(AppliedListingFilter {
            facet: "price".to_owned(),
            facet_label: "Prix".to_owned(),
            value: price_param(range),
            label,
        });
    }

    // Availability facet.
    if settings.show_out_of_stock_products {
        let count = results.facets.in_stock.unwrap_or(0);
        if count > 0 || valid.in_stock_only {
            facets.push(ListingFacet {
                code: "in_stock".to_owned(),
                label: "Disponibilité".to_owned(),
                kind: ListingFacetKind::Availability,
                position: settings.availability_facet_position,
                options: vec![ListingFacetOption {
                    code: "true".to_owned(),
                    label: "En stock uniquement".to_owned(),
                    count,
                    selected: valid.in_stock_only,
                }],
                price: None,
            });
        }
        if valid.in_stock_only {
            applied.push(AppliedListingFilter {
                facet: "in_stock".to_owned(),
                facet_label: "Disponibilité".to_owned(),
                value: "true".to_owned(),
                label: "En stock uniquement".to_owned(),
            });
        }
    }

    facets.sort_by(|a, b| {
        a.position
            .cmp(&b.position)
            .then_with(|| a.code.cmp(&b.code))
    });

    Ok(ListingPage {
        kind,
        query: (kind == ListingKind::Search).then(|| valid.query.clone()),
        items,
        total,
        total_capped,
        page: valid.page,
        page_size: valid.page_size,
        page_count,
        sort: valid.sort,
        // Until the sort fields are applied, only relevance is offered (no sort that would be
        // silently ignored).
        sorts: if sorts_pending {
            sort_options(kind, valid.sort, false)
                .into_iter()
                .filter(|o| o.code == SearchSort::Relevance)
                .collect()
        } else {
            sort_options(kind, valid.sort, false)
        },
        facets,
        applied,
        facets_unavailable: false,
        subcategories,
        main_categories,
    })
}

/// `"<min>-<max>"` in minor units, either side empty when open.
#[must_use]
pub fn price_param(range: PriceRange) -> String {
    format!(
        "{}-{}",
        range.min_minor.map(|n| n.to_string()).unwrap_or_default(),
        range.max_minor.map(|n| n.to_string()).unwrap_or_default()
    )
}

/// The listing total once the SQL check dropped `hits - kept` hits of page `page`: never below
/// what pages `1..=page` hold. The page count is not derived from it (it stays the engine's).
fn total_after_dropped_hits(
    engine_total: u64,
    hits: usize,
    kept: usize,
    page: u32,
    page_size: u32,
) -> u64 {
    let dropped = u64::try_from(hits.saturating_sub(kept)).unwrap_or(u64::MAX);
    let shown_through = u64::from(page.saturating_sub(1)) * u64::from(page_size)
        + u64::try_from(kept).unwrap_or(u64::MAX);
    engine_total.saturating_sub(dropped).max(shown_through)
}

fn sort_options(kind: ListingKind, current: SearchSort, degraded: bool) -> Vec<ListingSortOption> {
    sorts_for(kind, degraded)
        .into_iter()
        .map(|code| ListingSortOption {
            code,
            label: sort_label(code).to_owned(),
            selected: code == current,
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
async fn sql_fallback(
    pool: &PgPool,
    store: &ActiveStoreRow,
    currency: CurrencyCode,
    minor_units: u32,
    category: &CategoryRow,
    valid: &ValidatedRequest,
    settings: &StoreListingSettings,
    subcategories: Vec<ListingCategoryLink>,
    main_categories: Vec<ListingCategoryLink>,
) -> Result<ListingPage, ListingError> {
    // Only the newest and price sorts exist without the engine; anything else uses newest.
    let (sort, sql_sort) = match valid.sort {
        SearchSort::PriceAsc => (SearchSort::PriceAsc, SqlListingSort::PriceAsc),
        SearchSort::PriceDesc => (SearchSort::PriceDesc, SqlListingSort::PriceDesc),
        _ => (SearchSort::Newest, SqlListingSort::Newest),
    };
    let (ids, total) = category_listing_ids_sql(
        pool,
        store,
        Some(&category.ltree_path),
        sql_sort,
        !settings.show_out_of_stock_products,
        i64::from(valid.page_size),
        i64::from(valid.page - 1) * i64::from(valid.page_size),
    )
    .await?;
    // Same page cap as the engine (`max_page`): a degraded listing never links to a page the
    // API refuses, and the last page stops at the 5 000th product.
    let total_raw = u64::try_from(total).unwrap_or(0);
    let cap = u64::try_from(SEARCH_MAX_TOTAL_HITS).unwrap_or(u64::MAX);
    let total = total_raw.min(cap);
    let page_count = u32::try_from(total.div_ceil(u64::from(valid.page_size))).unwrap_or(u32::MAX);
    if valid.page > 1 && valid.page > page_count {
        return Err(ListingError::NotFound(GelyanError::NotFound {
            resource: format!("listing page {}", valid.page),
        }));
    }
    let shown_before = u64::from(valid.page - 1) * u64::from(valid.page_size);
    let keep = usize::try_from(total.saturating_sub(shown_before)).unwrap_or(usize::MAX);
    let ids: Vec<Uuid> = ids.into_iter().take(keep).collect();
    let items = load_storefront_cards(
        pool,
        store,
        currency,
        minor_units,
        &ids,
        CardVisibility::Catalog,
        None,
        false,
    )
    .await?;
    Ok(ListingPage {
        kind: valid.kind,
        query: None,
        items,
        total,
        total_capped: total_raw >= cap,
        page: valid.page,
        page_size: valid.page_size,
        page_count,
        sort,
        sorts: sort_options(valid.kind, sort, true),
        facets: Vec::new(),
        applied: Vec::new(),
        facets_unavailable: true,
        subcategories,
        main_categories,
    })
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "listing database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_terms_refuse_control_characters_even_at_the_edges() {
        for raw in ["pull\n", "\tpull", "pu\u{7}ll", "pull\r\n"] {
            assert!(
                matches!(
                    validate_search_terms(Some(raw)),
                    Err(ListingError::Invalid { .. })
                ),
                "{raw:?}"
            );
        }
        assert_eq!(validate_search_terms(Some("  pull  ")).unwrap(), "pull");
        assert_eq!(validate_search_terms(None).unwrap(), "");
    }

    /// G1: hits dropped on page 1 of a 30-hit list lower the total, never the reachable pages
    /// (the page count stays the engine's), and a later page never counts fewer than it shows.
    #[test]
    fn dropped_hits_lower_the_total_only() {
        // One page: the count matches the cards.
        assert_eq!(total_after_dropped_hits(10, 10, 9, 1, 24), 9);
        // 30 hits, 7 of the 24 on page 1 dropped: 23, while page 2 still holds 6 hits.
        assert_eq!(total_after_dropped_hits(30, 24, 17, 1, 24), 23);
        // Page 2 of the same list, nothing dropped there.
        assert_eq!(total_after_dropped_hits(30, 6, 6, 2, 24), 30);
        // Page 2 with every hit dropped: never below the 24 of page 1 plus nothing.
        assert_eq!(total_after_dropped_hits(30, 6, 0, 2, 24), 24);
        assert_eq!(total_after_dropped_hits(0, 0, 0, 1, 24), 0);
    }

    #[test]
    fn reserved_filter_codes_cover_built_in_facets_and_campaign_parameters() {
        for code in [
            "q",
            "prix",
            "tri",
            "page",
            "stock",
            "categorie",
            "price",
            "category",
            "in_stock",
            "gclid",
            "fbclid",
            "msclkid",
            "mc_cid",
            "mc_eid",
            "utm_source",
            "utm_whatever",
        ] {
            assert!(is_reserved_filter_code(code), "{code}");
        }
        for code in ["color", "size", "utmost", "pricey"] {
            assert!(!is_reserved_filter_code(code), "{code}");
        }
    }

    fn attr(code: &str, filterable: bool, in_search: bool, options: &[&str]) -> FilterAttribute {
        FilterAttribute {
            id: Uuid::nil(),
            code: FacetAttributeCode::parse(code).unwrap(),
            data_type: FilterDataType::Select,
            label_i18n: json!({ "fr": code }),
            is_filterable: filterable,
            is_filterable_in_search: in_search,
            facet_position: 0,
            options: options
                .iter()
                .enumerate()
                .map(|(i, c)| FilterOption {
                    code: (*c).to_owned(),
                    label_i18n: json!({ "fr": c }),
                    sort_order: i32::try_from(i).unwrap(),
                })
                .collect(),
        }
    }

    fn request(filters: &[(&str, &[&str])]) -> ListingRequest {
        ListingRequest {
            attribute_filters: filters
                .iter()
                .map(|(c, v)| ((*c).to_owned(), v.iter().map(|s| (*s).to_owned()).collect()))
                .collect(),
            ..ListingRequest::default()
        }
    }

    #[test]
    fn unknown_options_are_ignored_but_unknown_or_malformed_filters_are_refused() {
        let attrs = vec![
            attr("color", true, true, &["noir", "gris-granit"]),
            attr("size", true, false, &["m"]),
        ];
        let settings = StoreListingSettings::default();
        let valid = validate_request(
            &request(&[("color", &["noir", "retired-option"])]),
            ListingKind::Category,
            &attrs,
            &settings,
        )
        .unwrap();
        assert_eq!(valid.attributes.len(), 1);
        assert_eq!(valid.attributes[0].1, vec!["noir".to_owned()]);

        // Only unknown options: the filter disappears.
        let valid = validate_request(
            &request(&[("color", &["gone"])]),
            ListingKind::Category,
            &attrs,
            &settings,
        )
        .unwrap();
        assert!(valid.attributes.is_empty());

        for (code, values) in [
            ("material", &["laine"][..]),
            ("color", &["noir\" OR f_color = \"x"][..]),
            ("color", &["NOIR"][..]),
            ("color", &[""][..]),
        ] {
            assert!(
                matches!(
                    validate_request(
                        &request(&[(code, values)]),
                        ListingKind::Category,
                        &attrs,
                        &settings
                    ),
                    Err(ListingError::Invalid { .. })
                ),
                "{code} {values:?}"
            );
        }
        // `size` is a category filter but not a search filter.
        assert!(matches!(
            validate_request(
                &request(&[("size", &["m"])]),
                ListingKind::Search,
                &attrs,
                &settings
            ),
            Err(ListingError::Invalid { .. })
        ));
        let too_long = "a".repeat(65);
        assert!(matches!(
            validate_request(
                &request(&[("color", &[too_long.as_str()])]),
                ListingKind::Category,
                &attrs,
                &settings
            ),
            Err(ListingError::Invalid { .. })
        ));
    }

    #[test]
    fn sorts_pages_and_prices_are_bounded() {
        let settings = StoreListingSettings::default();
        let base = ListingRequest::default();
        let check =
            |r: ListingRequest, kind: ListingKind| validate_request(&r, kind, &[], &settings);
        assert_eq!(
            check(base.clone(), ListingKind::Category).unwrap().sort,
            SearchSort::Newest
        );
        assert_eq!(
            check(base.clone(), ListingKind::Search).unwrap().sort,
            SearchSort::Relevance
        );
        assert!(
            check(
                ListingRequest {
                    sort: Some("relevance".into()),
                    ..base.clone()
                },
                ListingKind::Category
            )
            .is_err()
        );
        assert!(
            check(
                ListingRequest {
                    sort: Some("cheapest".into()),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_err()
        );
        assert!(
            check(
                ListingRequest {
                    page_size: Some(30),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_err()
        );
        assert!(
            check(
                ListingRequest {
                    page: Some(0),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_err()
        );
        assert!(
            check(
                ListingRequest {
                    page: Some(209),
                    page_size: Some(24),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_ok()
        );
        assert!(
            check(
                ListingRequest {
                    page: Some(210),
                    page_size: Some(24),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_err()
        );
        assert!(
            check(
                ListingRequest {
                    page: Some(105),
                    page_size: Some(48),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_ok()
        );
        assert!(
            check(
                ListingRequest {
                    page: Some(106),
                    page_size: Some(48),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_err()
        );
        assert!(
            check(
                ListingRequest {
                    price: Some(PriceRange {
                        min_minor: Some(10),
                        max_minor: Some(5)
                    }),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_err()
        );
        assert!(
            check(
                ListingRequest {
                    price: Some(PriceRange {
                        min_minor: Some(-1),
                        max_minor: None
                    }),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_err()
        );
        assert!(
            check(
                ListingRequest {
                    query: Some("x".repeat(201)),
                    ..base.clone()
                },
                ListingKind::Search
            )
            .is_err()
        );
        assert!(
            check(
                ListingRequest {
                    category: Some(Uuid::nil()),
                    ..base
                },
                ListingKind::Category
            )
            .is_err()
        );
        assert_eq!(max_page(24), 209);
        assert_eq!(max_page(48), 105);
    }

    #[test]
    fn hidden_out_of_stock_drops_the_shopper_switch() {
        let settings = StoreListingSettings {
            show_out_of_stock_products: false,
            ..StoreListingSettings::default()
        };
        let valid = validate_request(
            &ListingRequest {
                in_stock_only: true,
                ..ListingRequest::default()
            },
            ListingKind::Search,
            &[],
            &settings,
        )
        .unwrap();
        assert!(
            !valid.in_stock_only,
            "the store condition replaces the switch"
        );
    }

    #[test]
    fn settings_resolve_store_over_channel_over_global_and_ignore_invalid_values() {
        let rows = vec![
            (
                "global".to_owned(),
                CONFIG_PRODUCTS_PER_PAGE.to_owned(),
                json!("48"),
            ),
            (
                "store".to_owned(),
                CONFIG_PRODUCTS_PER_PAGE.to_owned(),
                json!("24"),
            ),
            (
                "channel".to_owned(),
                CONFIG_SHOW_OUT_OF_STOCK.to_owned(),
                json!(false),
            ),
            (
                "store".to_owned(),
                CONFIG_DEFAULT_CATEGORY_SORT.to_owned(),
                json!("relevance"),
            ),
            (
                "store".to_owned(),
                CONFIG_PRICE_FACET_POSITION.to_owned(),
                json!(99_999),
            ),
        ];
        let settings = resolve_listing_settings(rows.into_iter());
        assert_eq!(settings.products_per_page, 24);
        assert!(!settings.show_out_of_stock_products);
        assert_eq!(settings.default_category_sort, SearchSort::Newest);
        assert_eq!(settings.price_facet_position, 10);
    }

    #[test]
    fn price_param_keeps_open_sides_empty() {
        assert_eq!(
            price_param(PriceRange {
                min_minor: Some(2000),
                max_minor: Some(6000)
            }),
            "2000-6000"
        );
        assert_eq!(
            price_param(PriceRange {
                min_minor: None,
                max_minor: Some(6000)
            }),
            "-6000"
        );
        assert_eq!(
            price_param(PriceRange {
                min_minor: Some(1),
                max_minor: None
            }),
            "1-"
        );
    }
}
