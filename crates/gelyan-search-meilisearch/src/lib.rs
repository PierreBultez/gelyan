#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

//! Native **Meilisearch Community Edition** (MIT) search adapter for Gelyan.
//!
//! Uses 1 index per store (`gelyan_products_<store_code>`), synchronizing `filterableAttributes`,
//! `searchableAttributes`, and `sortableAttributes` from `attribute_definitions`, storing integer
//! `price_minor` for range filtering/sorting and pre-formatted `price_display` (`Money::display()`).
//!
//! Strictly Community Edition (MIT) — never calls Enterprise-only endpoints (sharding, etc.).

pub mod filter;
mod offers;

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use gelyan_ext::{
    FacetAttributeCode, GelyanModule, PriceStats, SearchDocument, SearchEngine, SearchFacetCounts,
    SearchHitPayload, SearchIndexSettings, SearchQuery, SearchResults, SearchSort,
};
use gelyan_types::{
    ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
    ConfigSectionSchemaWithMetadata, GelyanError, ScopeLevel,
};
use serde::Deserialize;
use uuid::Uuid;

/// Configuration for connecting to a native Meilisearch Community Edition daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeilisearchConfig {
    pub base_url: String,
    pub api_key: Option<String>,
}

/// Meilisearch Community Edition search adapter implementing [`SearchEngine`] and [`GelyanModule`].
#[derive(Debug, Clone)]
pub struct MeilisearchEngine {
    config: MeilisearchConfig,
    http: reqwest::Client,
    wait_for_tasks: bool,
}

#[derive(Debug, Deserialize)]
struct EnqueuedTask {
    #[serde(rename = "taskUid")]
    task_uid: u64,
}

#[derive(Debug, Deserialize)]
struct TaskStatus {
    status: String,
    error: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct MultiSearchResponse {
    results: Vec<MultiSearchResult>,
}

#[derive(Debug, Deserialize)]
struct MultiSearchResult {
    #[serde(default)]
    hits: Vec<serde_json::Value>,
    #[serde(rename = "estimatedTotalHits", default)]
    estimated_total_hits: Option<usize>,
    #[serde(rename = "totalHits", default)]
    total_hits: Option<usize>,
    #[serde(rename = "facetDistribution", default)]
    facet_distribution: BTreeMap<String, BTreeMap<String, u64>>,
    #[serde(rename = "facetStats", default)]
    facet_stats: BTreeMap<String, MeiliFacetStats>,
}

#[derive(Debug, Deserialize)]
struct MeiliFacetStats {
    min: serde_json::Number,
    max: serde_json::Number,
}

#[derive(Debug, Deserialize)]
struct MeiliError {
    #[serde(default)]
    code: String,
}

#[derive(Debug, Deserialize)]
struct DocumentIdsPage {
    #[serde(default)]
    results: Vec<DocumentIdOnly>,
    #[serde(default)]
    total: usize,
}

#[derive(Debug, Deserialize)]
struct DocumentIdOnly {
    product_id: Uuid,
}

/// Integer value of a facet statistic (`1990.0` → `1990`). Meilisearch reports statistics as
/// JSON numbers that may carry a `.0`; anything that is not a whole number is refused rather
/// than rounded, and no floating-point type is involved.
fn whole_number(number: &serde_json::Number) -> Option<i64> {
    if let Some(n) = number.as_i64() {
        return Some(n);
    }
    let text = number.to_string();
    if text.contains(['e', 'E']) {
        return None;
    }
    let (int_part, frac_part) = text.split_once('.').unwrap_or((text.as_str(), ""));
    if !frac_part.chars().all(|c| c == '0') {
        return None;
    }
    int_part.parse::<i64>().ok()
}

fn sort_expression(sort: SearchSort) -> Option<Vec<&'static str>> {
    match sort {
        SearchSort::Relevance => None,
        SearchSort::Newest => Some(vec!["created_at_ts:desc", "name_sort:asc"]),
        SearchSort::PriceAsc => Some(vec!["price_minor:asc", "name_sort:asc"]),
        SearchSort::PriceDesc => Some(vec!["price_minor:desc", "name_sort:asc"]),
        SearchSort::NameAsc => Some(vec!["name_sort:asc", "created_at_ts:desc"]),
    }
}

/// What one query of a multi-search is for.
enum QueryRole {
    Main,
    Counts(filter::FilterGroup),
}

fn group_facet_field(group: &filter::FilterGroup, offer_facets: bool) -> String {
    match group {
        filter::FilterGroup::Attribute(code) => code.field_name(),
        filter::FilterGroup::Category => "category_path_ids".to_owned(),
        filter::FilterGroup::Availability => "in_stock".to_owned(),
        filter::FilterGroup::Price if offer_facets => "offers.price_minor".to_owned(),
        filter::FilterGroup::Price => "price_minor".to_owned(),
    }
}

/// Build the multi-search body of a listing: the main query with every filter, then one query
/// per selected filter group with every filter except its own, used only for that group's
/// counts (spec §4). Returns the body and the role of each query, in order.
fn build_multi_search(index: &str, query: &SearchQuery) -> (serde_json::Value, Vec<QueryRole>) {
    let mut full = filter::build_filter(&query.filters);
    if query.offer_facets {
        full.use_offer_prices();
    }
    let mut facet_fields: Vec<String> = query
        .facets
        .attributes
        .iter()
        .map(FacetAttributeCode::field_name)
        .collect();
    if query.facets.categories {
        facet_fields.push("category_path_ids".to_owned());
    }
    if query.facets.availability {
        facet_fields.push("in_stock".to_owned());
    }
    if query.facets.price_stats {
        facet_fields.push(
            if query.offer_facets {
                "offers.price_minor"
            } else {
                "price_minor"
            }
            .to_owned(),
        );
    }

    let mut main = serde_json::json!({
        "indexUid": index,
        "q": query.query,
    });
    if let Some(filter) = full.to_json() {
        main["filter"] = filter;
    }
    if !facet_fields.is_empty() {
        main["facets"] = serde_json::json!(facet_fields);
    }
    if let Some(sort) = sort_expression(query.sort) {
        main["sort"] = serde_json::json!(sort);
    }
    match query.page {
        Some(page) => {
            main["page"] = serde_json::json!(page.page.max(1));
            main["hitsPerPage"] = serde_json::json!(page.hits_per_page);
        }
        None => {
            main["limit"] = serde_json::json!(query.limit);
            main["offset"] = serde_json::json!(query.offset);
        }
    }
    if query.hit_payload == SearchHitPayload::Ids {
        main["attributesToRetrieve"] = serde_json::json!(["product_id"]);
    }

    let mut queries = vec![main];
    let mut roles = vec![QueryRole::Main];
    for group in full.groups() {
        let wanted = match &group {
            filter::FilterGroup::Attribute(code) => query.facets.attributes.contains(code),
            filter::FilterGroup::Category => query.facets.categories,
            filter::FilterGroup::Availability => query.facets.availability,
            filter::FilterGroup::Price => query.facets.price_stats,
        };
        if !wanted {
            continue;
        }
        let mut counts = serde_json::json!({
            "indexUid": index,
            "q": query.query,
            "facets": [group_facet_field(&group, query.offer_facets)],
            "limit": 0,
        });
        if let Some(filter) = full.without(&group).to_json() {
            counts["filter"] = filter;
        }
        queries.push(counts);
        roles.push(QueryRole::Counts(group));
    }
    if offers::needed(query) {
        queries = offers::requests(queries, &roles, &full, query);
    }
    (serde_json::json!({ "queries": queries }), roles)
}

/// Read the facets of one result into `counts` (only the fields `keep` accepts).
fn read_facets(
    result: &MultiSearchResult,
    query: &SearchQuery,
    keep: &dyn Fn(&filter::FilterGroup) -> bool,
    counts: &mut SearchFacetCounts,
) {
    for code in &query.facets.attributes {
        if !keep(&filter::FilterGroup::Attribute(code.clone())) {
            continue;
        }
        let values = result
            .facet_distribution
            .get(&code.field_name())
            .cloned()
            .unwrap_or_default();
        counts.attributes.insert(code.clone(), values);
    }
    if query.facets.categories && keep(&filter::FilterGroup::Category) {
        counts.categories = result
            .facet_distribution
            .get("category_path_ids")
            .map(|values| {
                values
                    .iter()
                    .filter_map(|(id, n)| Uuid::parse_str(id).ok().map(|id| (id, *n)))
                    .collect()
            })
            .unwrap_or_default();
    }
    if query.facets.availability && keep(&filter::FilterGroup::Availability) {
        counts.in_stock = Some(
            result
                .facet_distribution
                .get("in_stock")
                .and_then(|values| values.get("true"))
                .copied()
                .unwrap_or(0),
        );
    }
    if query.facets.price_stats && keep(&filter::FilterGroup::Price) {
        counts.price = result
            .facet_stats
            .get(if query.offer_facets {
                "offers.price_minor"
            } else {
                "price_minor"
            })
            .and_then(|stats| {
                Some(PriceStats {
                    min_minor: whole_number(&stats.min)?,
                    max_minor: whole_number(&stats.max)?,
                })
            });
    }
}

impl MeilisearchEngine {
    /// Create a new Meilisearch CE adapter instance.
    #[must_use]
    pub fn new(config: MeilisearchConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config,
            http,
            wait_for_tasks: false,
        }
    }

    /// Enable awaiting Meilisearch async task completion on mutations (used by `gelyan-cli search reindex`
    /// and deterministic integration tests).
    #[must_use]
    pub fn with_wait_for_tasks(mut self, wait: bool) -> Self {
        self.wait_for_tasks = wait;
        self
    }

    /// Return the configured Meilisearch base URL.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.config.base_url
    }

    /// Canonical per-store index name (`gelyan_products_<store_code>`).
    #[must_use]
    pub fn index_name(store_code: &str) -> String {
        let sanitized: String = store_code
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        format!("gelyan_products_{sanitized}")
    }

    /// Check whether the configured Meilisearch CE daemon responds healthy (`GET /health`).
    pub async fn is_healthy(&self) -> bool {
        let url = format!("{}/health", self.config.base_url.trim_end_matches('/'));
        match self
            .http
            .get(url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
        {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(key) = &self.config.api_key {
            req.bearer_auth(key)
        } else {
            req
        }
    }

    async fn ensure_index_exists(&self, index: &str) -> Result<(), GelyanError> {
        let url = format!("{}/indexes", self.config.base_url.trim_end_matches('/'));
        let body = serde_json::json!({
            "uid": index,
            "primaryKey": "product_id",
        });
        let resp = self
            .apply_auth(self.http.post(url).json(&body))
            .send()
            .await
            .map_err(|err| GelyanError::ServiceUnavailable {
                message: format!("Meilisearch create index request failed: {err}"),
            })?;

        if !resp.status().is_success() {
            return Err(GelyanError::ServiceUnavailable {
                message: format!("Meilisearch create index returned HTTP {}", resp.status()),
            });
        }
        if self.wait_for_tasks
            && let Ok(task) = resp.json::<EnqueuedTask>().await
        {
            // Ignore `index_already_exists` task failure gracefully.
            self.wait_for_task_uid(task.task_uid, true).await?;
        }
        Ok(())
    }

    async fn wait_for_task_uid(
        &self,
        task_uid: u64,
        allow_already_exists: bool,
    ) -> Result<(), GelyanError> {
        let url = format!(
            "{}/tasks/{task_uid}",
            self.config.base_url.trim_end_matches('/')
        );
        let deadline = tokio::time::Instant::now() + TASK_WAIT_LIMIT;
        let mut attempt: u32 = 0;
        loop {
            let resp = self
                .apply_auth(self.http.get(&url))
                .send()
                .await
                .map_err(|err| GelyanError::ServiceUnavailable {
                    message: format!("Meilisearch task poll failed: {err}"),
                })?;
            if !resp.status().is_success() {
                return Err(GelyanError::ServiceUnavailable {
                    message: format!("Meilisearch task poll returned HTTP {}", resp.status()),
                });
            }
            let status: TaskStatus = resp.json().await.map_err(|err| GelyanError::Internal {
                message: format!("failed to decode Meilisearch task status: {err}"),
            })?;
            match status.status.as_str() {
                "succeeded" => return Ok(()),
                "failed" => {
                    let is_already_exists = status
                        .error
                        .as_ref()
                        .and_then(|e| e.get("code"))
                        .and_then(|c| c.as_str())
                        == Some("index_already_exists");
                    if allow_already_exists && is_already_exists {
                        return Ok(());
                    }
                    return Err(GelyanError::ServiceUnavailable {
                        message: format!("Meilisearch task {task_uid} failed: {:?}", status.error),
                    });
                }
                // Terminal: an operator cancelled the task, it can never succeed.
                "canceled" => {
                    return Err(GelyanError::ServiceUnavailable {
                        message: format!("Meilisearch task {task_uid} was canceled"),
                    });
                }
                "enqueued" | "processing" => {
                    let delay = task_poll_delay(attempt);
                    if tokio::time::Instant::now() + delay > deadline {
                        return Err(GelyanError::ServiceUnavailable {
                            message: format!("timed out waiting for Meilisearch task {task_uid}"),
                        });
                    }
                    tokio::time::sleep(delay).await;
                    attempt = attempt.saturating_add(1);
                }
                other => {
                    return Err(GelyanError::ServiceUnavailable {
                        message: format!(
                            "Meilisearch task {task_uid} has unknown status '{other}'"
                        ),
                    });
                }
            }
        }
    }
}

/// How long a worker waits for one Meilisearch task (settings changes on a large index, or a
/// task queued behind document batches, can take minutes). Storefront listings never wait.
const TASK_WAIT_LIMIT: Duration = Duration::from_secs(600);

/// Delay before the next task poll: 50 ms, doubled each time, at most 1 s.
fn task_poll_delay(attempt: u32) -> Duration {
    Duration::from_millis(50u64.saturating_mul(1u64 << attempt.min(5)).min(1_000))
}

impl GelyanModule for MeilisearchEngine {
    fn id(&self) -> &'static str {
        "search_meilisearch"
    }

    fn name(&self) -> &'static str {
        "Meilisearch Community Edition"
    }

    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn config_sections(&self) -> Vec<gelyan_types::ConfigSectionSchema> {
        self.config_sections_with_metadata()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    fn config_sections_with_metadata(&self) -> Vec<ConfigSectionSchemaWithMetadata> {
        let fr = |label: &str, desc: Option<&str>| {
            BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
        };
        vec![ConfigSectionSchemaWithMetadata {
            module_id: self.id().to_owned(),
            section_id: "connection".to_owned(),
            label: "Meilisearch Connection".to_owned(),
            description: Some(
                "Connection settings for native Meilisearch Community Edition (MIT).".to_owned(),
            ),
            scope_level: ScopeLevel::Global,
            category: ConfigSectionCategory::Search,
            order: 10,
            i18n: fr(
                "Moteur de recherche Meilisearch",
                Some("Paramètres de connexion à votre instance Meilisearch Community Edition."),
            ),
            fields: vec![
                ConfigFieldSchemaWithMetadata {
                    path: "base_url".to_owned(),
                    label: "Base URL".to_owned(),
                    description: Some("Local or internal Meilisearch HTTP endpoint.".to_owned()),
                    field_type: ConfigFieldType::Text,
                    required: true,
                    default_value: Some(serde_json::json!("http://127.0.0.1:7700")),
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Adresse du serveur",
                        Some("Adresse HTTP locale ou interne du service Meilisearch."),
                    ),
                },
                ConfigFieldSchemaWithMetadata {
                    path: "api_key".to_owned(),
                    label: "API Key".to_owned(),
                    description: Some("Optional Meilisearch master/admin key.".to_owned()),
                    field_type: ConfigFieldType::Secret,
                    required: false,
                    default_value: None,
                    options: Vec::new(),
                    min: None,
                    max: None,
                    advanced: false,
                    unit: None,
                    i18n: fr(
                        "Clé d'API",
                        Some("Clé secrète Meilisearch (chiffrée au repos, facultative en local)."),
                    ),
                },
            ],
        }]
    }
}

#[async_trait]
impl SearchEngine for MeilisearchEngine {
    async fn configure_index(
        &self,
        store_code: &str,
        settings: &SearchIndexSettings,
    ) -> Result<(), GelyanError> {
        let index = Self::index_name(store_code);
        self.ensure_index_exists(&index).await?;

        let url = format!(
            "{}/indexes/{index}/settings",
            self.config.base_url.trim_end_matches('/')
        );
        let body = index_settings_body(settings);
        let resp = self
            .apply_auth(self.http.patch(url).json(&body))
            .send()
            .await
            .map_err(|err| GelyanError::ServiceUnavailable {
                message: format!("Meilisearch settings update failed: {err}"),
            })?;
        if !resp.status().is_success() {
            return Err(GelyanError::ServiceUnavailable {
                message: format!(
                    "Meilisearch settings update returned HTTP {}",
                    resp.status()
                ),
            });
        }
        // Settings are always awaited: a listing must never query fields the index does not
        // filter or sort yet, and a refused setting must surface as an error.
        let task =
            resp.json::<EnqueuedTask>()
                .await
                .map_err(|err| GelyanError::ServiceUnavailable {
                    message: format!("Meilisearch settings task could not be read: {err}"),
                })?;
        self.wait_for_task_uid(task.task_uid, false).await
    }

    async fn upsert_documents(
        &self,
        store_code: &str,
        documents: &[SearchDocument],
    ) -> Result<(), GelyanError> {
        if documents.is_empty() {
            return Ok(());
        }
        let index = Self::index_name(store_code);
        let url = format!(
            "{}/indexes/{index}/documents?primaryKey=product_id",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_auth(self.http.post(url).json(documents))
            .send()
            .await
            .map_err(|err| GelyanError::ServiceUnavailable {
                message: format!("Meilisearch request failed: {err}"),
            })?;
        if !resp.status().is_success() {
            return Err(GelyanError::ServiceUnavailable {
                message: format!("Meilisearch upsert returned HTTP {}", resp.status()),
            });
        }
        if self.wait_for_tasks
            && let Ok(task) = resp.json::<EnqueuedTask>().await
        {
            self.wait_for_task_uid(task.task_uid, false).await?;
        }
        Ok(())
    }

    async fn delete_documents(
        &self,
        store_code: &str,
        product_ids: &[Uuid],
    ) -> Result<(), GelyanError> {
        if product_ids.is_empty() {
            return Ok(());
        }
        let index = Self::index_name(store_code);
        let url = format!(
            "{}/indexes/{index}/documents/delete-batch",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_auth(self.http.post(url).json(product_ids))
            .send()
            .await
            .map_err(|err| GelyanError::ServiceUnavailable {
                message: format!("Meilisearch delete request failed: {err}"),
            })?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        if !resp.status().is_success() {
            return Err(GelyanError::ServiceUnavailable {
                message: format!("Meilisearch delete returned HTTP {}", resp.status()),
            });
        }
        if self.wait_for_tasks
            && let Ok(task) = resp.json::<EnqueuedTask>().await
        {
            self.wait_for_task_uid(task.task_uid, false).await?;
        }
        Ok(())
    }

    async fn clear_index(&self, store_code: &str) -> Result<(), GelyanError> {
        let index = Self::index_name(store_code);
        let url = format!(
            "{}/indexes/{index}/documents",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_auth(self.http.delete(url))
            .send()
            .await
            .map_err(|err| GelyanError::ServiceUnavailable {
                message: format!("Meilisearch clear index failed: {err}"),
            })?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        if !resp.status().is_success() {
            return Err(GelyanError::ServiceUnavailable {
                message: format!("Meilisearch clear index returned HTTP {}", resp.status()),
            });
        }
        if self.wait_for_tasks
            && let Ok(task) = resp.json::<EnqueuedTask>().await
        {
            self.wait_for_task_uid(task.task_uid, false).await?;
        }
        Ok(())
    }

    async fn search(&self, query: &SearchQuery) -> Result<SearchResults, GelyanError> {
        let index = Self::index_name(&query.store_code);
        let (body, roles) = build_multi_search(&index, query);
        let url = format!(
            "{}/multi-search",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_auth(self.http.post(url).json(&body))
            .send()
            .await
            .map_err(|err| GelyanError::ServiceUnavailable {
                message: format!("Meilisearch search failed: {err}"),
            })?;
        let status = resp.status();
        if !status.is_success() {
            let code = resp
                .json::<MeiliError>()
                .await
                .map(|e| e.code)
                .unwrap_or_default();
            // A missing store index is never an empty catalogue: the core falls back to SQL (or
            // answers `search_unavailable`) and schedules a rebuild.
            if code == "index_not_found" {
                return Err(GelyanError::NotFound {
                    resource: format!("search index '{index}'"),
                });
            }
            return Err(GelyanError::ServiceUnavailable {
                message: format!("Meilisearch search returned HTTP {status} ({code})"),
            });
        }
        let decoded = resp.json::<MultiSearchResponse>().await.map_err(|err| {
            GelyanError::ServiceUnavailable {
                message: format!("failed to decode Meilisearch response: {err}"),
            }
        })?;
        if decoded.results.len() != body["queries"].as_array().map_or(0, Vec::len) {
            return Err(GelyanError::ServiceUnavailable {
                message: "Meilisearch multi-search returned an unexpected number of results"
                    .to_owned(),
            });
        }

        if offers::needed(query) {
            return offers::refine(query, decoded.results, &roles);
        }
        let mut results = SearchResults::default();
        let mut counted_groups: Vec<filter::FilterGroup> = Vec::new();
        for role in &roles {
            if let QueryRole::Counts(group) = role {
                counted_groups.push(group.clone());
            }
        }
        for (result, role) in decoded.results.iter().zip(&roles) {
            match role {
                QueryRole::Main => {
                    results.estimated_total_hits = result
                        .total_hits
                        .or(result.estimated_total_hits)
                        .unwrap_or_default();
                    if query.page.is_some() {
                        results.total_hits = Some(result.total_hits.unwrap_or_default());
                    }
                    match query.hit_payload {
                        SearchHitPayload::Ids => {
                            results.hit_ids = result
                                .hits
                                .iter()
                                .filter_map(|hit| hit.get("product_id")?.as_str())
                                .filter_map(|id| Uuid::parse_str(id).ok())
                                .collect();
                        }
                        SearchHitPayload::Documents => {
                            results.hits = result
                                .hits
                                .iter()
                                .cloned()
                                .map(serde_json::from_value::<SearchDocument>)
                                .collect::<Result<_, _>>()
                                .map_err(|err| GelyanError::ServiceUnavailable {
                                    message: format!(
                                        "failed to decode Meilisearch document: {err}"
                                    ),
                                })?;
                        }
                    }
                    let keep = |group: &filter::FilterGroup| !counted_groups.contains(group);
                    read_facets(result, query, &keep, &mut results.facets);
                }
                QueryRole::Counts(group) => {
                    let keep = |candidate: &filter::FilterGroup| candidate == group;
                    read_facets(result, query, &keep, &mut results.facets);
                }
            }
        }
        Ok(results)
    }

    async fn list_document_ids(&self, store_code: &str) -> Result<Vec<Uuid>, GelyanError> {
        let index = Self::index_name(store_code);
        let mut ids = Vec::new();
        let page_size = 1_000usize;
        let mut offset = 0usize;
        loop {
            let url = format!(
                "{}/indexes/{index}/documents?fields=product_id&limit={page_size}&offset={offset}",
                self.config.base_url.trim_end_matches('/')
            );
            let resp = self
                .apply_auth(self.http.get(url))
                .send()
                .await
                .map_err(|err| GelyanError::ServiceUnavailable {
                    message: format!("Meilisearch document listing failed: {err}"),
                })?;
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                return Ok(ids);
            }
            if !resp.status().is_success() {
                return Err(GelyanError::ServiceUnavailable {
                    message: format!(
                        "Meilisearch document listing returned HTTP {}",
                        resp.status()
                    ),
                });
            }
            let page = resp.json::<DocumentIdsPage>().await.map_err(|err| {
                GelyanError::ServiceUnavailable {
                    message: format!("failed to decode Meilisearch document listing: {err}"),
                }
            })?;
            let fetched = page.results.len();
            ids.extend(page.results.into_iter().map(|doc| doc.product_id));
            offset += fetched;
            if fetched == 0 || offset >= page.total {
                return Ok(ids);
            }
        }
    }

    fn supports_document_listing(&self) -> bool {
        true
    }

    async fn index_exists(&self, store_code: &str) -> Result<bool, GelyanError> {
        let index = Self::index_name(store_code);
        let url = format!(
            "{}/indexes/{index}",
            self.config.base_url.trim_end_matches('/')
        );
        let resp = self
            .apply_auth(self.http.get(url))
            .send()
            .await
            .map_err(|err| GelyanError::ServiceUnavailable {
                message: format!("Meilisearch index lookup failed: {err}"),
            })?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        if !resp.status().is_success() {
            return Err(GelyanError::ServiceUnavailable {
                message: format!("Meilisearch index lookup returned HTTP {}", resp.status()),
            });
        }
        Ok(true)
    }

    async fn is_healthy(&self) -> bool {
        MeilisearchEngine::is_healthy(self).await
    }
}

/// Ranking rules of every store index: Meilisearch CE's default rules with `sort` first.
const RANKING_RULES: [&str; 7] = [
    "sort",
    "words",
    "typo",
    "proximity",
    "attributeRank",
    "wordPosition",
    "exactness",
];

/// Settings body of `PATCH /indexes/{uid}/settings`.
fn index_settings_body(settings: &SearchIndexSettings) -> serde_json::Value {
    serde_json::json!({
        "searchableAttributes": settings.searchable_attributes,
        "filterableAttributes": settings.filterable_attributes,
        "sortableAttributes": settings.sortable_attributes,
        "synonyms": settings.synonyms,
        "stopWords": settings.stop_words,
        // An explicit sort always wins over text relevance; without one the `sort` rule is
        // skipped and the default relevance order applies (CE 1.59 default rules otherwise).
        "rankingRules": RANKING_RULES,
        "pagination": { "maxTotalHits": settings.max_total_hits.max(1) },
        "faceting": {
            "maxValuesPerFacet": settings.max_values_per_facet.max(1),
            "sortFacetValuesBy": { "*": "count" },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gelyan_ext::{
        AttributeFilter, FacetRequest, PriceRange, SearchFilters, SearchPage, SearchScope,
    };

    fn code(raw: &str) -> FacetAttributeCode {
        FacetAttributeCode::parse(raw).unwrap()
    }

    #[test]
    fn task_polling_backs_off_to_one_second_and_lasts_well_beyond_five_seconds() {
        assert_eq!(task_poll_delay(0), Duration::from_millis(50));
        assert_eq!(task_poll_delay(1), Duration::from_millis(100));
        assert_eq!(task_poll_delay(4), Duration::from_millis(800));
        assert_eq!(task_poll_delay(5), Duration::from_secs(1));
        assert_eq!(task_poll_delay(u32::MAX), Duration::from_secs(1));
        // The old loop gave up after 100 polls of 50 ms (~5 s); a settings task on a large
        // index must be allowed minutes.
        assert!(TASK_WAIT_LIMIT >= Duration::from_secs(300));
    }

    #[test]
    fn facet_stats_are_read_as_whole_minor_units() {
        let n = |raw: &str| serde_json::from_str::<serde_json::Number>(raw).unwrap();
        assert_eq!(whole_number(&n("1990")), Some(1990));
        assert_eq!(whole_number(&n("1990.0")), Some(1990));
        assert_eq!(whole_number(&n("-5.000")), Some(-5));
        assert_eq!(whole_number(&n("19.9")), None);
        assert_eq!(whole_number(&n("1e3")), Some(1000));
        assert_eq!(whole_number(&n("1e30")), None);
    }

    #[test]
    fn multi_search_sends_one_count_query_per_selected_group_without_its_own_filter() {
        let query = SearchQuery {
            store_code: "default".to_owned(),
            query: String::new(),
            filters: SearchFilters {
                scope: Some(SearchScope::Catalog),
                attributes: vec![
                    AttributeFilter {
                        attribute: code("color"),
                        values: vec!["noir".to_owned(), "gris-granit".to_owned()],
                    },
                    AttributeFilter {
                        attribute: code("size"),
                        values: vec!["m".to_owned()],
                    },
                ],
                price: Some(PriceRange {
                    min_minor: Some(2000),
                    max_minor: None,
                }),
                ..SearchFilters::default()
            },
            facets: FacetRequest {
                attributes: vec![code("color"), code("size"), code("season")],
                categories: false,
                availability: true,
                price_stats: true,
            },
            sort: SearchSort::PriceAsc,
            page: Some(SearchPage {
                page: 2,
                hits_per_page: 24,
            }),
            hit_payload: SearchHitPayload::Ids,
            ..SearchQuery::default()
        };
        let (body, roles) = build_multi_search("idx", &query);
        let queries = body["queries"].as_array().unwrap();
        assert_eq!(queries.len(), 4, "main + color + size + price");
        assert_eq!(roles.len(), 4);
        let main = &queries[0];
        assert_eq!(main["page"], 2);
        assert_eq!(main["hitsPerPage"], 24);
        assert_eq!(
            main["sort"],
            serde_json::json!(["price_minor:asc", "name_sort:asc"])
        );
        assert_eq!(
            main["attributesToRetrieve"],
            serde_json::json!(["product_id"])
        );
        let main_filter = main["filter"].to_string();
        assert!(
            main_filter.contains("f_color")
                && main_filter.contains("f_size")
                && main_filter.contains("price_minor >= 2000")
        );

        let color = &queries[1];
        assert_eq!(color["facets"], serde_json::json!(["f_color"]));
        assert_eq!(color["limit"], 0);
        let color_filter = color["filter"].to_string();
        assert!(!color_filter.contains("f_color"));
        assert!(color_filter.contains("f_size") && color_filter.contains("price_minor"));

        let price = &queries[3];
        assert_eq!(price["facets"], serde_json::json!(["price_minor"]));
        assert!(!price["filter"].to_string().contains("price_minor"));
    }

    #[test]
    fn offer_projection_requests_only_the_fields_the_query_uses() {
        let query = SearchQuery {
            offer_facets: true,
            filters: SearchFilters {
                attributes: vec![AttributeFilter {
                    attribute: code("color"),
                    values: vec!["noir".to_owned()],
                }],
                ..SearchFilters::default()
            },
            facets: FacetRequest {
                attributes: vec![code("color"), code("size")],
                ..FacetRequest::default()
            },
            page: Some(SearchPage {
                page: 1,
                hits_per_page: 24,
            }),
            ..SearchQuery::default()
        };
        let (body, _) = build_multi_search("idx", &query);
        let attributes: Vec<&str> = body["queries"]
            .as_array()
            .expect("queries")
            .iter()
            .filter_map(|query| query["attributesToRetrieve"].as_array())
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .collect();
        assert!(attributes.contains(&"offers.id"));
        assert!(attributes.contains(&"offers.price_minor"));
        assert!(attributes.contains(&"offers.in_stock"));
        assert!(attributes.contains(&"offers.fields.f_color"));
        assert!(attributes.contains(&"offers.fields.f_size"));
        assert!(!attributes.contains(&"offers.fields.f_season"));
        assert!(!attributes.contains(&"offers.fields.f_material"));
    }

    #[test]
    fn settings_body_pushes_vocabulary_and_pagination_cap() {
        let mut synonyms = BTreeMap::new();
        synonyms.insert("pull".to_owned(), vec!["sweat".to_owned()]);
        let body = index_settings_body(&SearchIndexSettings {
            filterable_attributes: vec!["f_color".to_owned()],
            synonyms,
            stop_words: vec!["le".to_owned()],
            max_total_hits: 5_000,
            max_values_per_facet: 500,
            ..SearchIndexSettings::default()
        });
        assert_eq!(body["pagination"]["maxTotalHits"], 5_000);
        assert_eq!(body["faceting"]["maxValuesPerFacet"], 500);
        assert_eq!(body["synonyms"]["pull"], serde_json::json!(["sweat"]));
        assert_eq!(body["stopWords"], serde_json::json!(["le"]));
        assert_eq!(
            body["faceting"]["sortFacetValuesBy"],
            serde_json::json!({"*": "count"})
        );
        // An explicit sort outranks text relevance (P14F-004).
        assert_eq!(body["rankingRules"][0], "sort");
        assert_eq!(body["rankingRules"].as_array().map(Vec::len), Some(7));
    }

    #[test]
    fn builds_canonical_per_store_index_name() {
        assert_eq!(
            MeilisearchEngine::index_name("default_fr"),
            "gelyan_products_default_fr"
        );
        assert_eq!(
            MeilisearchEngine::index_name("FR.Main"),
            "gelyan_products_fr_main"
        );
    }
}
