//! Storefront listings (`/api/store/v1/search`, `/api/store/v1/categories/{id}/products`) and
//! the Admin search vocabulary (`/api/admin/v1/stores/{store_id}/search/*`), P1.4f
//! (`docs/specs/storefront-search-and-facets.md`).
//!
//! Listing responses are public and cookieless (`Cache-Control: public, max-age=60` + `ETag`);
//! the degraded SQL fallback of a category is cached 15 s only and `503 search_unavailable`
//! carries `no-store`. Search terms are never logged.

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use gelyan_core::listing::{
    AppliedListingFilter, ListingCategoryLink, ListingError, ListingFacet, ListingFacetKind,
    ListingFacetOption, ListingKind, ListingPage, ListingPriceFacet, ListingRequest,
    ListingSortOption, run_listing,
};
use gelyan_core::search_storefront_products;
use gelyan_core::search_vocabulary::{
    SearchReindexState, SearchReindexStatus, SearchSynonymInput, SearchSynonymView,
    StoreSearchVocabulary, add_search_stop_word, create_search_synonym, delete_search_stop_word,
    delete_search_synonym, get_store_search_vocabulary, request_store_reindex,
    update_search_synonym,
};
use gelyan_ext::{NoopSearchEngine, PriceRange, SearchEngine, SearchSort};
use gelyan_types::{GelyanError, ProblemDetails};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::catalog_dto::{StorefrontSearchHitDto, StorefrontSearchResponseDto};
use crate::dto::{StorefrontProductSummaryDto, format_rfc3339};
use crate::error::{AdminJson, AdminPath};
use crate::security::AuthenticatedAdmin;
use crate::storefront::public_cacheable_json_with;
use crate::{ApiError, AppState};

/// Fresh listing responses: same as the other cookieless SSR endpoints.
const LISTING_CACHE_CONTROL: &str = "public, max-age=60";
/// Degraded category listing (SQL fallback while the engine is down): short public cache only.
const DEGRADED_LISTING_CACHE_CONTROL: &str = "public, max-age=15";
/// Longest accepted raw query string, in bytes.
const MAX_RAW_QUERY_BYTES: usize = 4096;
/// Prefix of attribute filter parameters (`f.<code>=a,b`).
const FILTER_PARAMETER_PREFIX: &str = "f.";
/// Instant search: default and maximum hits.
const INSTANT_DEFAULT_LIMIT: usize = 10;
const INSTANT_MAX_LIMIT: usize = 50;

// ============================================================================
// DTOs
// ============================================================================

/// Kind of listing.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListingKindDto {
    Search,
    Category,
}

/// Sort of a listing. `relevance` exists on the search page only.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListingSortDto {
    Relevance,
    Newest,
    PriceAsc,
    PriceDesc,
    NameAsc,
}

impl From<SearchSort> for ListingSortDto {
    fn from(sort: SearchSort) -> Self {
        match sort {
            SearchSort::Relevance => Self::Relevance,
            SearchSort::Newest => Self::Newest,
            SearchSort::PriceAsc => Self::PriceAsc,
            SearchSort::PriceDesc => Self::PriceDesc,
            SearchSort::NameAsc => Self::NameAsc,
        }
    }
}

/// Kind of a facet in the filter panel.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListingFacetKindDto {
    /// Attribute options (checkboxes); request parameter `f.<code>`.
    Options,
    /// Category (search page only); request parameter `category`.
    Category,
    /// « En stock uniquement » switch; request parameter `in_stock`.
    Availability,
    /// Price range; request parameter `price`.
    Price,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ListingFacetOptionDto {
    /// Value to send back (option code, category UUID, `true`).
    pub code: String,
    pub label: String,
    /// Products matching this value with every other filter applied (OR inside the facet).
    pub count: u64,
    pub selected: bool,
}

/// Bounds of the price facet: computed without the price filter, inclusive, in minor units, with
/// server-side display strings (the browser never formats money).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ListingPriceFacetDto {
    pub min_minor: i64,
    pub max_minor: i64,
    #[schema(example = "49,00\u{202F}€")]
    pub min_display: String,
    #[schema(example = "99,00\u{202F}€")]
    pub max_display: String,
    /// `min_minor` rounded down to a whole currency unit (number field and slider bound).
    pub min_whole: i64,
    /// `max_minor` rounded up to a whole currency unit.
    pub max_whole: i64,
    /// Minor units per whole unit (`100` for EUR): `price` = whole × this.
    pub minor_per_unit: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_min_minor: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_max_minor: Option<i64>,
    /// `selected_min_minor` rounded down to a whole unit (number field and slider).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_min_whole: Option<i64>,
    /// `selected_max_minor` rounded up to a whole unit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_max_whole: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ListingFacetDto {
    /// Attribute code for `options` facets; otherwise `price`, `in_stock` (kind
    /// `availability`) or `category`.
    pub code: String,
    pub label: String,
    pub kind: ListingFacetKindDto,
    /// Panel order (ascending).
    pub position: i32,
    /// Values with at least one product, plus the selected ones.
    pub options: Vec<ListingFacetOptionDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<ListingPriceFacetDto>,
}

/// One removable chip.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AppliedListingFilterDto {
    /// Facet code, as in `ListingFacetDto.code`: an attribute code, `price`, `in_stock` or
    /// `category`.
    pub facet: String,
    pub facet_label: String,
    /// Value to remove (option code, category UUID, `true`, or `min-max` for the price).
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ListingSortOptionDto {
    pub code: ListingSortDto,
    pub label: String,
    pub selected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ListingCategoryLinkDto {
    pub id: Uuid,
    pub name: String,
    /// Storefront path without the `/c/` prefix (e.g. `vetements/pulls`).
    pub path: String,
}

/// One page of a storefront listing with its filter panel.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct StorefrontListingDto {
    pub kind: ListingKindDto,
    pub items: Vec<StorefrontProductSummaryDto>,
    /// Matching products, capped at 5000 (`total_capped`).
    pub total: u64,
    /// The count is capped, or a configurable projection hit its own window.
    pub total_capped: bool,
    pub page: u32,
    pub page_size: u32,
    pub page_count: u32,
    pub sort: ListingSortDto,
    pub sorts: Vec<ListingSortOptionDto>,
    /// Facets in panel order. Empty when `facets_unavailable`.
    pub facets: Vec<ListingFacetDto>,
    pub applied: Vec<AppliedListingFilterDto>,
    /// `true` when the category listing was served by the SQL fallback (search engine down):
    /// no facets, newest / price sorts only.
    pub facets_unavailable: bool,
    /// Child categories of a category page.
    pub subcategories: Vec<ListingCategoryLinkDto>,
    /// Main categories, for the empty states of the search page.
    pub main_categories: Vec<ListingCategoryLinkDto>,
}

impl From<ListingPage> for StorefrontListingDto {
    fn from(page: ListingPage) -> Self {
        Self {
            kind: match page.kind {
                ListingKind::Search => ListingKindDto::Search,
                ListingKind::Category => ListingKindDto::Category,
            },
            items: page.items.into_iter().map(Into::into).collect(),
            total: page.total,
            total_capped: page.total_capped,
            page: page.page,
            page_size: page.page_size,
            page_count: page.page_count,
            sort: page.sort.into(),
            sorts: page.sorts.into_iter().map(sort_option_dto).collect(),
            facets: page.facets.into_iter().map(facet_dto).collect(),
            applied: page.applied.into_iter().map(applied_dto).collect(),
            facets_unavailable: page.facets_unavailable,
            subcategories: page.subcategories.into_iter().map(link_dto).collect(),
            main_categories: page.main_categories.into_iter().map(link_dto).collect(),
        }
    }
}

impl StorefrontListingDto {
    /// Listing fields of an instant (header) search answer, which carries `hits` instead.
    fn instant(total: u64, page_size: u32) -> Self {
        Self {
            kind: ListingKindDto::Search,
            items: Vec::new(),
            total,
            total_capped: false,
            page: 1,
            page_size,
            page_count: 0,
            sort: ListingSortDto::Relevance,
            sorts: Vec::new(),
            facets: Vec::new(),
            applied: Vec::new(),
            facets_unavailable: false,
            subcategories: Vec::new(),
            main_categories: Vec::new(),
        }
    }
}

fn sort_option_dto(option: ListingSortOption) -> ListingSortOptionDto {
    ListingSortOptionDto {
        code: option.code.into(),
        label: option.label,
        selected: option.selected,
    }
}

fn facet_dto(facet: ListingFacet) -> ListingFacetDto {
    ListingFacetDto {
        code: facet.code,
        label: facet.label,
        kind: match facet.kind {
            ListingFacetKind::Options => ListingFacetKindDto::Options,
            ListingFacetKind::Category => ListingFacetKindDto::Category,
            ListingFacetKind::Availability => ListingFacetKindDto::Availability,
            ListingFacetKind::Price => ListingFacetKindDto::Price,
        },
        position: facet.position,
        options: facet.options.into_iter().map(option_dto).collect(),
        price: facet.price.map(price_dto),
    }
}

fn option_dto(option: ListingFacetOption) -> ListingFacetOptionDto {
    ListingFacetOptionDto {
        code: option.code,
        label: option.label,
        count: option.count,
        selected: option.selected,
    }
}

fn price_dto(price: ListingPriceFacet) -> ListingPriceFacetDto {
    ListingPriceFacetDto {
        min_minor: price.min_minor,
        max_minor: price.max_minor,
        min_display: price.min_display,
        max_display: price.max_display,
        min_whole: price.min_whole,
        max_whole: price.max_whole,
        minor_per_unit: price.minor_per_unit,
        selected_min_minor: price.selected_min_minor,
        selected_max_minor: price.selected_max_minor,
        selected_min_whole: price.selected_min_whole,
        selected_max_whole: price.selected_max_whole,
    }
}

fn applied_dto(applied: AppliedListingFilter) -> AppliedListingFilterDto {
    AppliedListingFilterDto {
        facet: applied.facet,
        facet_label: applied.facet_label,
        value: applied.value,
        label: applied.label,
    }
}

pub(crate) fn link_dto(link: ListingCategoryLink) -> ListingCategoryLinkDto {
    ListingCategoryLinkDto {
        id: link.id,
        name: link.name,
        path: link.path,
    }
}

// ============================================================================
// Query parameters
// ============================================================================

/// Parameters of `GET /api/store/v1/search` (documentation of the raw query string).
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchListingParams {
    /// Search terms (at most 200 characters).
    pub q: Option<String>,
    /// Optional store code override.
    pub store: Option<String>,
    /// Attribute filter, repeated or comma-separated option codes: `f.color=noir,gris-granit`.
    /// OR inside one attribute, AND between attributes. Unknown option codes are ignored; an
    /// attribute that is not filterable on this page is `400 invalid_listing_query`.
    /// The name is a pattern, not a literal: send one `f.<attribute code>` parameter per
    /// attribute (`f.color`, `f.size`), never `f.{code}` itself.
    #[serde(rename = "f.{code}")]
    #[param(rename = "f.{code}")]
    pub filter: Option<String>,
    /// Inclusive price range in minor units, either side open: `2000-6000`, `2000-`, `-6000`.
    pub price: Option<String>,
    /// `true`: in-stock products only.
    pub in_stock: Option<bool>,
    /// Category UUID (search page only; includes its subcategories).
    pub category: Option<Uuid>,
    /// `relevance` (default on search), `newest`, `price_asc`, `price_desc`, `name_asc`.
    pub sort: Option<String>,
    /// 1-based page.
    pub page: Option<u32>,
    /// `24` or `48` (store default otherwise).
    pub page_size: Option<u32>,
    /// Instant (header) search: maximum hits (1..=50). With `limit` or `offset` the response
    /// fills `hits`; filters, sort, category and pagination are refused (`400`).
    pub limit: Option<usize>,
    /// Instant (header) search: offset.
    pub offset: Option<usize>,
}

/// Parameters of `GET /api/store/v1/categories/{id}/products`.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CategoryListingParams {
    /// Optional store code override.
    pub store: Option<String>,
    /// Attribute filter, repeated or comma-separated option codes: `f.size=m,l`.
    /// The name is a pattern, not a literal: send one `f.<attribute code>` parameter per
    /// attribute (`f.color`, `f.size`), never `f.{code}` itself.
    #[serde(rename = "f.{code}")]
    #[param(rename = "f.{code}")]
    pub filter: Option<String>,
    /// Inclusive price range in minor units, either side open: `2000-6000`.
    pub price: Option<String>,
    /// `true`: in-stock products only.
    pub in_stock: Option<bool>,
    /// `newest`, `price_asc`, `price_desc`, `name_asc` (store default otherwise).
    pub sort: Option<String>,
    /// 1-based page.
    pub page: Option<u32>,
    /// `24` or `48` (store default otherwise).
    pub page_size: Option<u32>,
}

/// A parsed listing query string.
#[derive(Debug, Default)]
struct ParsedListingQuery {
    request: ListingRequest,
    limit: Option<usize>,
    offset: Option<usize>,
}

fn invalid_query(message: impl Into<String>) -> ApiError {
    ApiError::from_problem(
        ProblemDetails::new("invalid_listing_query", "Invalid Listing Query", 400)
            .with_detail(message.into()),
    )
}

fn set_once<T>(slot: &mut Option<T>, name: &str, value: T) -> Result<(), ApiError> {
    if slot.is_some() {
        return Err(invalid_query(format!("parameter '{name}' is repeated")));
    }
    *slot = Some(value);
    Ok(())
}

fn parse_number<T: std::str::FromStr>(name: &str, raw: &str) -> Result<T, ApiError> {
    raw.trim()
        .parse::<T>()
        .map_err(|_| invalid_query(format!("parameter '{name}' must be a whole number")))
}

fn parse_bool(name: &str, raw: &str) -> Result<bool, ApiError> {
    match raw.trim() {
        "true" | "1" => Ok(true),
        "false" | "0" | "" => Ok(false),
        _ => Err(invalid_query(format!(
            "parameter '{name}' must be true or false"
        ))),
    }
}

/// `"<min>-<max>"` in minor units; each side may be empty (open), never both.
fn parse_price(raw: &str) -> Result<PriceRange, ApiError> {
    let bad = || invalid_query("parameter 'price' must look like '2000-6000' (minor units)");
    let (min, max) = raw.trim().split_once('-').ok_or_else(bad)?;
    let side = |s: &str| -> Result<Option<i64>, ApiError> {
        if s.is_empty() {
            return Ok(None);
        }
        if s.len() > 15 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        s.parse::<i64>().map(Some).map_err(|_| bad())
    };
    let range = PriceRange {
        min_minor: side(min)?,
        max_minor: side(max)?,
    };
    if range.min_minor.is_none() && range.max_minor.is_none() {
        return Err(bad());
    }
    Ok(range)
}

/// Parse the raw query string of a listing. `instant_allowed`: `limit`/`offset` accepted.
fn parse_listing_query(
    raw: Option<&str>,
    instant_allowed: bool,
) -> Result<ParsedListingQuery, ApiError> {
    let raw = raw.unwrap_or_default();
    if raw.len() > MAX_RAW_QUERY_BYTES {
        return Err(invalid_query("query string too long"));
    }
    let mut parsed = ParsedListingQuery::default();
    let mut in_stock: Option<bool> = None;
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        if let Some(code) = name.strip_prefix(FILTER_PARAMETER_PREFIX) {
            let values = value
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned);
            match parsed
                .request
                .attribute_filters
                .iter_mut()
                .find(|(existing, _)| existing == code)
            {
                Some((_, existing)) => existing.extend(values),
                None => parsed
                    .request
                    .attribute_filters
                    .push((code.to_owned(), values.collect())),
            }
            continue;
        }
        match name.as_ref() {
            "q" => set_once(&mut parsed.request.query, "q", value.into_owned())?,
            "store" => set_once(&mut parsed.request.store_code, "store", value.into_owned())?,
            "price" => set_once(&mut parsed.request.price, "price", parse_price(&value)?)?,
            "in_stock" => set_once(&mut in_stock, "in_stock", parse_bool("in_stock", &value)?)?,
            "category" => {
                let id = Uuid::parse_str(value.trim())
                    .map_err(|_| invalid_query("parameter 'category' must be a UUID"))?;
                set_once(&mut parsed.request.category, "category", id)?;
            }
            "sort" => set_once(&mut parsed.request.sort, "sort", value.into_owned())?,
            "page" => set_once(
                &mut parsed.request.page,
                "page",
                parse_number("page", &value)?,
            )?,
            "page_size" => set_once(
                &mut parsed.request.page_size,
                "page_size",
                parse_number("page_size", &value)?,
            )?,
            "limit" if instant_allowed => {
                set_once(&mut parsed.limit, "limit", parse_number("limit", &value)?)?;
            }
            "offset" if instant_allowed => {
                set_once(
                    &mut parsed.offset,
                    "offset",
                    parse_number("offset", &value)?,
                )?;
            }
            // Other parameters (tracking, cache busters) are ignored.
            _ => {}
        }
    }
    parsed.request.in_stock_only = in_stock.unwrap_or(false);
    Ok(parsed)
}

// ============================================================================
// Responses
// ============================================================================

fn listing_error(err: ListingError, instance: &str) -> ApiError {
    match err {
        ListingError::Invalid { message } => invalid_query(message).with_instance(instance),
        ListingError::NotFound(err) | ListingError::Other(err) => {
            ApiError::from(err).with_instance(instance)
        }
        ListingError::SearchUnavailable => search_unavailable(instance),
    }
}

fn search_unavailable(instance: &str) -> ApiError {
    ApiError::from(GelyanError::ServiceUnavailableCode {
        code: "search_unavailable".to_owned(),
        message: "the search engine is temporarily unavailable".to_owned(),
    })
    .with_instance(instance)
}

/// `503 search_unavailable` is never cached; `Retry-After` tells clients when to come back.
fn uncached_error(error: ApiError) -> Response {
    let unavailable = error.problem().status == 503;
    let mut response = error.into_response();
    if unavailable {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    }
    response
}

fn listing_cache_control(listing: &StorefrontListingDto) -> &'static str {
    if listing.facets_unavailable {
        DEGRADED_LISTING_CACHE_CONTROL
    } else {
        LISTING_CACHE_CONTROL
    }
}

fn engine(state: &AppState) -> Option<std::sync::Arc<dyn SearchEngine>> {
    state.registry.search_engine()
}

/// Search the storefront catalogue: a full listing with facets (search page), or instant
/// header results when `limit` or `offset` is set.
#[utoipa::path(
    get,
    path = "/api/store/v1/search",
    operation_id = "searchStorefrontProducts",
    tag = "storefront",
    params(SearchListingParams),
    responses(
        (status = 200, description = "Search results with facets (public, cookieless, `Cache-Control: public, max-age=60`)", body = StorefrontSearchResponseDto),
        (status = 304, description = "Not modified (`If-None-Match`)"),
        (status = 400, description = "`invalid_listing_query`: unknown filter or sort, malformed value", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown store, or page past the last one", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 503, description = "`search_unavailable`: the search engine did not answer (`Cache-Control: no-store`)", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn search_products(
    State(state): State<AppState>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Response {
    const INSTANCE: &str = "/api/store/v1/search";
    match search_products_inner(&state, raw.as_deref(), &headers).await {
        Ok(response) => response,
        Err(error) => uncached_error(error.with_instance(INSTANCE)),
    }
}

async fn search_products_inner(
    state: &AppState,
    raw: Option<&str>,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    const INSTANCE: &str = "/api/store/v1/search";
    let parsed = parse_listing_query(raw, true)?;
    let engine = engine(state);

    if parsed.limit.is_some() || parsed.offset.is_some() {
        // Instant suggestions have their own small, unfiltered response shape. Silently
        // dropping a filter here would break the "one variant satisfies every filter"
        // guarantee promised by the full listing, so the API refuses the combination.
        if !parsed.request.attribute_filters.is_empty()
            || parsed.request.price.is_some()
            || parsed.request.in_stock_only
            || parsed.request.category.is_some()
            || parsed.request.sort.is_some()
            || parsed.request.page.is_some()
            || parsed.request.page_size.is_some()
        {
            return Err(invalid_query(
                "filters, sort, category and pagination are only available on the full listing",
            ));
        }
        let limit = parsed.limit.unwrap_or(INSTANT_DEFAULT_LIMIT);
        if !(1..=INSTANT_MAX_LIMIT).contains(&limit) {
            return Err(invalid_query(format!(
                "parameter 'limit' must be between 1 and {INSTANT_MAX_LIMIT}"
            )));
        }
        let query = gelyan_core::validate_search_terms(parsed.request.query.as_deref())
            .map_err(|err| listing_error(err, INSTANCE))?;
        let noop = NoopSearchEngine;
        let engine_ref: &dyn SearchEngine = engine.as_deref().unwrap_or(&noop);
        let results = search_storefront_products(
            &state.db,
            engine_ref,
            parsed.request.store_code.as_deref(),
            &query,
            limit,
            parsed.offset.unwrap_or(0),
        )
        .await
        .map_err(|err| match err {
            GelyanError::ServiceUnavailable { .. } | GelyanError::ServiceUnavailableCode { .. } => {
                search_unavailable(INSTANCE)
            }
            other => ApiError::from(other),
        })?;
        let total = u64::try_from(results.estimated_total_hits).unwrap_or(u64::MAX);
        let page_size = u32::try_from(limit).unwrap_or(u32::MAX);
        let dto = StorefrontSearchResponseDto {
            query,
            hits: results
                .hits
                .into_iter()
                .map(StorefrontSearchHitDto::from)
                .collect(),
            estimated_total_hits: results.estimated_total_hits,
            listing: StorefrontListingDto::instant(total, page_size),
        };
        return public_cacheable_json_with(headers, &dto, LISTING_CACHE_CONTROL);
    }

    let mut request = parsed.request;
    request.category_page = None;
    let page = run_listing(&state.db, engine.as_deref(), &request)
        .await
        .map_err(|err| listing_error(err, INSTANCE))?;
    let query = page.query.clone().unwrap_or_default();
    let listing = StorefrontListingDto::from(page);
    let cache_control = listing_cache_control(&listing);
    let dto = StorefrontSearchResponseDto {
        query,
        hits: Vec::new(),
        estimated_total_hits: usize::try_from(listing.total).unwrap_or(usize::MAX),
        listing,
    };
    public_cacheable_json_with(headers, &dto, cache_control)
}

/// Products of a category page with its filter panel. Served by the search index; while the
/// engine is down, a SQL fallback answers without facets (`facets_unavailable: true`).
#[utoipa::path(
    get,
    path = "/api/store/v1/categories/{id}/products",
    operation_id = "listStorefrontCategoryProducts",
    tag = "storefront",
    params(
        ("id" = Uuid, Path, description = "Category UUID"),
        CategoryListingParams,
    ),
    responses(
        (status = 200, description = "Category listing (public, cookieless; `max-age=60`, or `max-age=15` for the SQL fallback)", body = StorefrontListingDto),
        (status = 304, description = "Not modified (`If-None-Match`)"),
        (status = 400, description = "`invalid_listing_query`: unknown filter or sort, malformed value", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown category, or page past the last one", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn list_category_products(
    State(state): State<AppState>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Response {
    let instance = format!("/api/store/v1/categories/{id}/products");
    let result = async {
        let category_id = Uuid::parse_str(&id).map_err(|_| {
            ApiError::from(GelyanError::NotFound {
                resource: "category".to_owned(),
            })
        })?;
        let mut request = parse_listing_query(raw.as_deref(), false)?.request;
        if request.query.is_some() {
            return Err(invalid_query(
                "parameter 'q' is only accepted by the search",
            ));
        }
        if request.category.is_some() {
            return Err(invalid_query(
                "parameter 'category' is only accepted by the search",
            ));
        }
        request.category_page = Some(category_id);
        let page = run_listing(&state.db, engine(&state).as_deref(), &request)
            .await
            .map_err(|err| listing_error(err, &instance))?;
        let listing = StorefrontListingDto::from(page);
        public_cacheable_json_with(&headers, &listing, listing_cache_control(&listing))
    }
    .await;
    match result {
        Ok(response) => response,
        Err(error) => uncached_error(error.with_instance(instance.clone())),
    }
}

// ============================================================================
// Admin: search vocabulary per store
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSearchSynonymDto {
    pub id: Uuid,
    pub store_id: Uuid,
    /// Group terms, or the targets of a one-way synonym (lower-case, sorted).
    pub terms: Vec<String>,
    /// Source of a one-way synonym; absent for a group of equivalent terms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub one_way_source: Option<String>,
    pub updated_at: String,
}

impl From<SearchSynonymView> for AdminSearchSynonymDto {
    fn from(v: SearchSynonymView) -> Self {
        Self {
            id: v.id,
            store_id: v.store_id,
            terms: v.terms,
            one_way_source: v.one_way_source,
            updated_at: format_rfc3339(v.updated_at),
        }
    }
}

/// State of the store's full reindex.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdminSearchReindexStateDto {
    Idle,
    Pending,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSearchReindexStatusDto {
    pub state: AdminSearchReindexStateDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

impl From<SearchReindexStatus> for AdminSearchReindexStatusDto {
    fn from(v: SearchReindexStatus) -> Self {
        Self {
            state: match v.state {
                SearchReindexState::Idle => AdminSearchReindexStateDto::Idle,
                SearchReindexState::Pending => AdminSearchReindexStateDto::Pending,
                SearchReindexState::Running => AdminSearchReindexStateDto::Running,
                SearchReindexState::Completed => AdminSearchReindexStateDto::Completed,
                SearchReindexState::Failed => AdminSearchReindexStateDto::Failed,
            },
            updated_at: v.updated_at.map(format_rfc3339),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminStoreSearchVocabularyDto {
    pub store_id: Uuid,
    pub synonyms: Vec<AdminSearchSynonymDto>,
    pub stop_words: Vec<String>,
    pub reindex: AdminSearchReindexStatusDto,
}

impl From<StoreSearchVocabulary> for AdminStoreSearchVocabularyDto {
    fn from(v: StoreSearchVocabulary) -> Self {
        Self {
            store_id: v.store_id,
            synonyms: v.synonyms.into_iter().map(Into::into).collect(),
            stop_words: v.stop_words,
            reindex: v.reindex.into(),
        }
    }
}

/// A synonym group (`one_way_source` absent, at least two terms) or a one-way synonym.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSearchSynonymRequestDto {
    pub terms: Vec<String>,
    #[serde(default)]
    pub one_way_source: Option<String>,
}

impl From<AdminSearchSynonymRequestDto> for SearchSynonymInput {
    fn from(v: AdminSearchSynonymRequestDto) -> Self {
        Self {
            terms: v.terms,
            one_way_source: v.one_way_source,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSearchStopWordRequestDto {
    pub word: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AdminSearchStopWordDto {
    pub word: String,
}

fn vocabulary_instance(store_id: Uuid) -> String {
    format!("/api/admin/v1/stores/{store_id}/search")
}

/// Synonyms, stop words and reindex state of a store.
#[utoipa::path(
    get,
    path = "/api/admin/v1/stores/{store_id}/search",
    operation_id = "getAdminStoreSearchVocabulary",
    tag = "admin",
    params(("store_id" = Uuid, Path, description = "Store UUID")),
    responses(
        (status = 200, description = "Search vocabulary of the store", body = AdminStoreSearchVocabularyDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown store", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn get_store_search(
    State(state): State<AppState>,
    _auth: AuthenticatedAdmin,
    AdminPath(store_id): AdminPath<Uuid>,
) -> Result<Json<AdminStoreSearchVocabularyDto>, ApiError> {
    let vocabulary = get_store_search_vocabulary(&state.db, store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(vocabulary_instance(store_id)))?;
    Ok(Json(vocabulary.into()))
}

/// Add a synonym entry (catalogue permission). Enqueues a reindex of the store.
#[utoipa::path(
    post,
    path = "/api/admin/v1/stores/{store_id}/search/synonyms",
    operation_id = "createAdminSearchSynonym",
    tag = "admin",
    params(("store_id" = Uuid, Path, description = "Store UUID")),
    request_body = AdminSearchSynonymRequestDto,
    responses(
        (status = 201, description = "Synonym entry created", body = AdminSearchSynonymDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown store", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "`search_synonym_exists`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "`invalid_search_vocabulary`", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_search_synonym(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(store_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<AdminSearchSynonymRequestDto>,
) -> Result<(StatusCode, Json<AdminSearchSynonymDto>), ApiError> {
    let inst = format!("{}/synonyms", vocabulary_instance(store_id));
    crate::admin_catalog::ensure_can_write_catalog_schema(&auth, &inst, "create_search_synonym")?;
    let created = create_search_synonym(&state.db, store_id, &body.into())
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %store_id,
        synonym_id = %created.id,
        "admin created search synonym"
    );
    Ok((StatusCode::CREATED, Json(created.into())))
}

/// Replace a synonym entry (catalogue permission). Enqueues a reindex of the store.
#[utoipa::path(
    put,
    path = "/api/admin/v1/stores/{store_id}/search/synonyms/{id}",
    operation_id = "updateAdminSearchSynonym",
    tag = "admin",
    params(
        ("store_id" = Uuid, Path, description = "Store UUID"),
        ("id" = Uuid, Path, description = "Synonym entry UUID"),
    ),
    request_body = AdminSearchSynonymRequestDto,
    responses(
        (status = 200, description = "Synonym entry updated", body = AdminSearchSynonymDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown store or entry", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "`search_synonym_exists`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "`invalid_search_vocabulary`", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn put_search_synonym(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((store_id, id)): AdminPath<(Uuid, Uuid)>,
    AdminJson(body): AdminJson<AdminSearchSynonymRequestDto>,
) -> Result<Json<AdminSearchSynonymDto>, ApiError> {
    let inst = format!("{}/synonyms/{id}", vocabulary_instance(store_id));
    crate::admin_catalog::ensure_can_write_catalog_schema(&auth, &inst, "update_search_synonym")?;
    let updated = update_search_synonym(&state.db, store_id, id, &body.into())
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %store_id,
        synonym_id = %id,
        "admin updated search synonym"
    );
    Ok(Json(updated.into()))
}

/// Delete a synonym entry (catalogue permission). Enqueues a reindex of the store.
#[utoipa::path(
    delete,
    path = "/api/admin/v1/stores/{store_id}/search/synonyms/{id}",
    operation_id = "deleteAdminSearchSynonym",
    tag = "admin",
    params(
        ("store_id" = Uuid, Path, description = "Store UUID"),
        ("id" = Uuid, Path, description = "Synonym entry UUID"),
    ),
    responses(
        (status = 204, description = "Synonym entry deleted"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown store or entry", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_search_synonym_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((store_id, id)): AdminPath<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("{}/synonyms/{id}", vocabulary_instance(store_id));
    crate::admin_catalog::ensure_can_write_catalog_schema(&auth, &inst, "delete_search_synonym")?;
    delete_search_synonym(&state.db, store_id, id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %store_id,
        synonym_id = %id,
        "admin deleted search synonym"
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Add a stop word (catalogue permission). Enqueues a reindex of the store.
#[utoipa::path(
    post,
    path = "/api/admin/v1/stores/{store_id}/search/stop-words",
    operation_id = "createAdminSearchStopWord",
    tag = "admin",
    params(("store_id" = Uuid, Path, description = "Store UUID")),
    request_body = AdminSearchStopWordRequestDto,
    responses(
        (status = 201, description = "Stop word added", body = AdminSearchStopWordDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown store", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 409, description = "`search_stop_word_exists`", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 422, description = "`invalid_search_vocabulary`", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_search_stop_word(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(store_id): AdminPath<Uuid>,
    AdminJson(body): AdminJson<AdminSearchStopWordRequestDto>,
) -> Result<(StatusCode, Json<AdminSearchStopWordDto>), ApiError> {
    let inst = format!("{}/stop-words", vocabulary_instance(store_id));
    crate::admin_catalog::ensure_can_write_catalog_schema(&auth, &inst, "create_search_stop_word")?;
    let word = add_search_stop_word(&state.db, store_id, &body.word)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %store_id,
        "admin added search stop word"
    );
    Ok((StatusCode::CREATED, Json(AdminSearchStopWordDto { word })))
}

/// Remove a stop word (catalogue permission). Enqueues a reindex of the store.
#[utoipa::path(
    delete,
    path = "/api/admin/v1/stores/{store_id}/search/stop-words/{word}",
    operation_id = "deleteAdminSearchStopWord",
    tag = "admin",
    params(
        ("store_id" = Uuid, Path, description = "Store UUID"),
        ("word" = String, Path, description = "Stop word (URL-encoded)"),
    ),
    responses(
        (status = 204, description = "Stop word removed"),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown store or stop word", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn delete_search_stop_word_handler(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath((store_id, word)): AdminPath<(Uuid, String)>,
) -> Result<StatusCode, ApiError> {
    let inst = format!("{}/stop-words", vocabulary_instance(store_id));
    crate::admin_catalog::ensure_can_write_catalog_schema(&auth, &inst, "delete_search_stop_word")?;
    delete_search_stop_word(&state.db, store_id, &word)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %store_id,
        "admin removed search stop word"
    );
    Ok(StatusCode::NO_CONTENT)
}

/// Request a full reindex of the store (catalogue permission). Deduplicated with a pending one.
#[utoipa::path(
    post,
    path = "/api/admin/v1/stores/{store_id}/search/reindex",
    operation_id = "requestAdminStoreSearchReindex",
    tag = "admin",
    params(("store_id" = Uuid, Path, description = "Store UUID")),
    responses(
        (status = 202, description = "Reindex queued", body = AdminSearchReindexStatusDto),
        (status = 401, description = "Authentication required", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 403, description = "Insufficient role or missing CSRF header", body = ProblemDetails, content_type = "application/problem+json"),
        (status = 404, description = "Unknown store", body = ProblemDetails, content_type = "application/problem+json"),
    )
)]
pub async fn post_store_search_reindex(
    State(state): State<AppState>,
    auth: AuthenticatedAdmin,
    AdminPath(store_id): AdminPath<Uuid>,
) -> Result<(StatusCode, Json<AdminSearchReindexStatusDto>), ApiError> {
    let inst = format!("{}/reindex", vocabulary_instance(store_id));
    crate::admin_catalog::ensure_can_write_catalog_schema(&auth, &inst, "request_search_reindex")?;
    let status = request_store_reindex(&state.db, store_id)
        .await
        .map_err(|err| ApiError::from(err).with_instance(&inst))?;
    tracing::info!(
        target: "gelyan::audit",
        admin_id = %auth.session.admin.id,
        store_id = %store_id,
        "admin requested a search reindex"
    );
    Ok((StatusCode::ACCEPTED, Json(status.into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_filters_repeated_and_comma_separated() {
        let parsed = parse_listing_query(
            Some("q=pull&f.color=noir,gris-granit&f.color=sable&f.size=m&price=2000-6000&in_stock=true&sort=price_asc&page=2&page_size=48&utm_source=x"),
            true,
        )
        .unwrap();
        let r = parsed.request;
        assert_eq!(r.query.as_deref(), Some("pull"));
        assert_eq!(
            r.attribute_filters,
            vec![
                (
                    "color".to_owned(),
                    vec![
                        "noir".to_owned(),
                        "gris-granit".to_owned(),
                        "sable".to_owned()
                    ]
                ),
                ("size".to_owned(), vec!["m".to_owned()]),
            ]
        );
        assert_eq!(
            r.price,
            Some(PriceRange {
                min_minor: Some(2000),
                max_minor: Some(6000)
            })
        );
        assert!(r.in_stock_only);
        assert_eq!(r.sort.as_deref(), Some("price_asc"));
        assert_eq!((r.page, r.page_size), (Some(2), Some(48)));
    }

    #[test]
    fn rejects_malformed_values() {
        for raw in [
            "price=abc",
            "price=-",
            "price=10.5-20",
            "price=1e3-",
            "page=x",
            "page=-1",
            "in_stock=yes",
            "category=not-a-uuid",
            "sort=a&sort=b",
        ] {
            let err = parse_listing_query(Some(raw), true).unwrap_err();
            assert_eq!(err.problem().status, 400, "{raw}");
            assert_eq!(
                err.problem().problem_type,
                "urn:gelyan:error:invalid_listing_query"
            );
        }
        let long = format!("q={}", "a".repeat(MAX_RAW_QUERY_BYTES));
        assert_eq!(
            parse_listing_query(Some(&long), true)
                .unwrap_err()
                .problem()
                .status,
            400
        );
    }

    #[test]
    fn open_price_ranges() {
        assert_eq!(
            parse_price("2000-").unwrap(),
            PriceRange {
                min_minor: Some(2000),
                max_minor: None
            }
        );
        assert_eq!(
            parse_price("-6000").unwrap(),
            PriceRange {
                min_minor: None,
                max_minor: Some(6000)
            }
        );
    }

    #[test]
    fn instant_parameters_only_on_search() {
        let parsed = parse_listing_query(Some("limit=5&offset=10"), false).unwrap();
        assert_eq!((parsed.limit, parsed.offset), (None, None));
        let parsed = parse_listing_query(Some("limit=5&offset=10"), true).unwrap();
        assert_eq!((parsed.limit, parsed.offset), (Some(5), Some(10)));
    }
}
