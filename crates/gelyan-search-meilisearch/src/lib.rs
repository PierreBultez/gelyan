#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

//! Native **Meilisearch Community Edition** (MIT) search adapter for Gelyan.
//!
//! Uses 1 index per store (`gelyan_products_<store_code>`), synchronizing `filterableAttributes`,
//! `searchableAttributes`, and `sortableAttributes` from `attribute_definitions`, storing integer
//! `price_minor` for range filtering/sorting and pre-formatted `price_display` (`Money::display()`).
//!
//! Strictly Community Edition (MIT) — never calls Enterprise-only endpoints (sharding, etc.).

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use gelyan_ext::{
    GelyanModule, SearchDocument, SearchEngine, SearchIndexSettings, SearchQuery, SearchResults,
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
struct MeiliSearchResponse {
    #[serde(default)]
    hits: Vec<SearchDocument>,
    #[serde(rename = "estimatedTotalHits", default)]
    estimated_total_hits: usize,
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
        for _ in 0..100 {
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
                _ => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
        Err(GelyanError::ServiceUnavailable {
            message: format!("timed out waiting for Meilisearch task {task_uid}"),
        })
    }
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
        let body = serde_json::json!({
            "searchableAttributes": settings.searchable_attributes,
            "filterableAttributes": settings.filterable_attributes,
            "sortableAttributes": settings.sortable_attributes,
        });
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
        if self.wait_for_tasks
            && let Ok(task) = resp.json::<EnqueuedTask>().await
        {
            self.wait_for_task_uid(task.task_uid, false).await?;
        }
        Ok(())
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
        let url = format!(
            "{}/indexes/{index}/search",
            self.config.base_url.trim_end_matches('/')
        );
        let body = serde_json::json!({
            "q": query.query,
            "limit": query.limit,
            "offset": query.offset,
        });
        let resp = self
            .apply_auth(self.http.post(url).json(&body))
            .send()
            .await
            .map_err(|err| GelyanError::ServiceUnavailable {
                message: format!("Meilisearch search failed: {err}"),
            })?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(SearchResults::default());
        }
        if !resp.status().is_success() {
            return Err(GelyanError::ServiceUnavailable {
                message: format!("Meilisearch search returned HTTP {}", resp.status()),
            });
        }
        let decoded =
            resp.json::<MeiliSearchResponse>()
                .await
                .map_err(|err| GelyanError::Internal {
                    message: format!("failed to decode Meilisearch response: {err}"),
                })?;
        Ok(SearchResults {
            hits: decoded.hits,
            estimated_total_hits: decoded.estimated_total_hits,
        })
    }

    async fn is_healthy(&self) -> bool {
        MeilisearchEngine::is_healthy(self).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
