//! Merchant search vocabulary per store (Admin **Catalogue › Recherche**): synonym groups,
//! one-way synonyms and stop words, plus the state of the store's full reindex
//! (`docs/specs/storefront-search-and-facets.md` §2, §7).
//!
//! Every change enqueues one deduplicated `search.reindex_store` job for the store, which
//! pushes the vocabulary to the index settings (`configure_index`) and reindexes.

use std::collections::BTreeMap;

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::search::{JOB_TYPE_SEARCH_REINDEX_STORE, enqueue_store_reindex_tx};

/// Most terms in one synonym entry.
pub const MAX_SYNONYM_TERMS: usize = 20;
/// Longest term or stop word, in characters.
pub const MAX_TERM_CHARS: usize = 64;
/// Most synonym entries per store.
pub const MAX_SYNONYM_ENTRIES: i64 = 500;
/// Most stop words per store.
pub const MAX_STOP_WORDS: i64 = 500;

/// One synonym entry of a store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchSynonymView {
    pub id: Uuid,
    pub store_id: Uuid,
    /// Group terms (sorted), or the targets of a one-way synonym.
    pub terms: Vec<String>,
    /// Source of a one-way synonym (`None` for a group).
    pub one_way_source: Option<String>,
    pub updated_at: OffsetDateTime,
}

/// Input of a synonym entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchSynonymInput {
    pub terms: Vec<String>,
    pub one_way_source: Option<String>,
}

/// State of a store's full reindex, from its latest `search.reindex_store` job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchReindexState {
    /// No reindex recorded (or its record was purged after completion).
    Idle,
    Pending,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchReindexStatus {
    pub state: SearchReindexState,
    pub updated_at: Option<OffsetDateTime>,
}

/// Vocabulary and reindex state of one store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreSearchVocabulary {
    pub store_id: Uuid,
    pub synonyms: Vec<SearchSynonymView>,
    pub stop_words: Vec<String>,
    pub reindex: SearchReindexStatus,
}

/// Normalize one term: trimmed, lower-cased, inner whitespace collapsed.
#[must_use]
pub fn normalize_term(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn term_problem(term: &str) -> Option<String> {
    if term.is_empty() {
        return Some("a term cannot be empty".to_owned());
    }
    if term.chars().count() > MAX_TERM_CHARS {
        return Some(format!("a term is at most {MAX_TERM_CHARS} characters"));
    }
    if term.chars().any(char::is_control) {
        return Some("a term cannot contain control characters".to_owned());
    }
    // A stop word is removed through its URL path segment, where `.` and `..` are resolved
    // away by every HTTP client: such a word could never be deleted.
    if term == "." || term == ".." {
        return Some("a term cannot be '.' or '..'".to_owned());
    }
    None
}

/// Serialize vocabulary writes of one store, so the per-store limits hold under concurrent
/// requests (a count followed by an insert is not atomic on its own).
async fn lock_store_vocabulary(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    store_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("search.vocabulary:{store_id}"))
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    Ok(())
}

fn validation(field: &str, message: impl Into<String>) -> GelyanError {
    let message = message.into();
    GelyanError::Validation {
        code: "invalid_search_vocabulary".to_owned(),
        message: message.clone(),
        fields: BTreeMap::from([(field.to_owned(), vec![message])]),
    }
}

/// Validate and normalize a synonym entry: terms sorted and deduplicated, a group has at least
/// two terms, a one-way synonym has a source and at least one other term.
pub fn normalize_synonym_input(
    input: &SearchSynonymInput,
) -> Result<(Vec<String>, Option<String>), GelyanError> {
    let mut terms: Vec<String> = input.terms.iter().map(|t| normalize_term(t)).collect();
    if let Some(problem) = terms.iter().find_map(|t| term_problem(t)) {
        return Err(validation("terms", problem));
    }
    terms.sort();
    terms.dedup();
    let source = input
        .one_way_source
        .as_deref()
        .map(normalize_term)
        .filter(|s| !s.is_empty());
    if let Some(source) = &source {
        if let Some(problem) = term_problem(source) {
            return Err(validation("one_way_source", problem));
        }
        terms.retain(|t| t != source);
        if terms.is_empty() {
            return Err(validation(
                "terms",
                "a one-way synonym needs at least one term besides its source",
            ));
        }
    } else if terms.len() < 2 {
        return Err(validation(
            "terms",
            "a synonym group needs at least two terms",
        ));
    }
    if terms.len() > MAX_SYNONYM_TERMS {
        return Err(validation(
            "terms",
            format!("at most {MAX_SYNONYM_TERMS} terms per entry"),
        ));
    }
    Ok((terms, source))
}

async fn ensure_store(pool: &PgPool, store_id: Uuid) -> Result<(), GelyanError> {
    let exists: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM stores WHERE id = $1) AS "exists!""#,
        store_id
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    if exists {
        Ok(())
    } else {
        Err(GelyanError::NotFound {
            resource: format!("store {store_id}"),
        })
    }
}

fn map_unique(err: sqlx::Error, code: &str, message: &str) -> GelyanError {
    if let sqlx::Error::Database(db) = &err {
        match db.code().as_deref() {
            Some("23505") => {
                return GelyanError::Conflict {
                    code: code.to_owned(),
                    message: message.to_owned(),
                };
            }
            // A term the database normalizes differently (rare Unicode case mappings).
            Some("23514") => return validation("terms", "a term is not in its normalized form"),
            _ => {}
        }
    }
    db_err(err)
}

/// Vocabulary and reindex state of one store.
pub async fn get_store_search_vocabulary(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<StoreSearchVocabulary, GelyanError> {
    ensure_store(pool, store_id).await?;
    let synonyms = sqlx::query_as!(
        SearchSynonymView,
        r#"
        SELECT id, store_id, terms, one_way_source, updated_at
        FROM search_synonyms
        WHERE store_id = $1
        ORDER BY created_at ASC, id ASC
        "#,
        store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let stop_words = sqlx::query_scalar!(
        "SELECT word FROM search_stop_words WHERE store_id = $1 ORDER BY word ASC",
        store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok(StoreSearchVocabulary {
        store_id,
        synonyms,
        stop_words,
        reindex: get_store_reindex_status(pool, store_id).await?,
    })
}

/// State of the latest full reindex of a store.
pub async fn get_store_reindex_status(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<SearchReindexStatus, GelyanError> {
    let row = sqlx::query!(
        r#"
        SELECT status, COALESCE(completed_at, locked_at, created_at) AS "at!"
        FROM async_jobs
        WHERE job_type = $1 AND payload->>'store_id' = $2::uuid::text
        ORDER BY
            CASE status WHEN 'processing' THEN 0 WHEN 'pending' THEN 1 ELSE 2 END,
            created_at DESC, id DESC
        LIMIT 1
        "#,
        JOB_TYPE_SEARCH_REINDEX_STORE,
        store_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(match row {
        None => SearchReindexStatus {
            state: SearchReindexState::Idle,
            updated_at: None,
        },
        Some(row) => SearchReindexStatus {
            state: match row.status.as_str() {
                "pending" => SearchReindexState::Pending,
                "processing" => SearchReindexState::Running,
                "completed" => SearchReindexState::Completed,
                _ => SearchReindexState::Failed,
            },
            updated_at: Some(row.at),
        },
    })
}

/// Add a synonym entry and enqueue the store's reindex.
pub async fn create_search_synonym(
    pool: &PgPool,
    store_id: Uuid,
    input: &SearchSynonymInput,
) -> Result<SearchSynonymView, GelyanError> {
    ensure_store(pool, store_id).await?;
    let (terms, source) = normalize_synonym_input(input)?;
    let mut tx = pool.begin().await.map_err(db_err)?;
    lock_store_vocabulary(&mut tx, store_id).await?;
    let count: i64 = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "n!" FROM search_synonyms WHERE store_id = $1"#,
        store_id
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if count >= MAX_SYNONYM_ENTRIES {
        return Err(validation(
            "terms",
            format!("a store has at most {MAX_SYNONYM_ENTRIES} synonym entries"),
        ));
    }
    let row = sqlx::query_as!(
        SearchSynonymView,
        r#"
        INSERT INTO search_synonyms (store_id, terms, one_way_source)
        VALUES ($1, $2, $3)
        RETURNING id, store_id, terms, one_way_source, updated_at
        "#,
        store_id,
        &terms,
        source,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| {
        map_unique(
            err,
            "search_synonym_exists",
            "this synonym entry already exists for the store",
        )
    })?;
    enqueue_store_reindex_tx(&mut tx, store_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(row)
}

/// Replace a synonym entry and enqueue the store's reindex.
pub async fn update_search_synonym(
    pool: &PgPool,
    store_id: Uuid,
    id: Uuid,
    input: &SearchSynonymInput,
) -> Result<SearchSynonymView, GelyanError> {
    let (terms, source) = normalize_synonym_input(input)?;
    let mut tx = pool.begin().await.map_err(db_err)?;
    let row = sqlx::query_as!(
        SearchSynonymView,
        r#"
        UPDATE search_synonyms
        SET terms = $3, one_way_source = $4, updated_at = now()
        WHERE id = $1 AND store_id = $2
        RETURNING id, store_id, terms, one_way_source, updated_at
        "#,
        id,
        store_id,
        &terms,
        source,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(|err| {
        map_unique(
            err,
            "search_synonym_exists",
            "this synonym entry already exists for the store",
        )
    })?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("search synonym {id}"),
    })?;
    enqueue_store_reindex_tx(&mut tx, store_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(row)
}

/// Delete a synonym entry and enqueue the store's reindex.
pub async fn delete_search_synonym(
    pool: &PgPool,
    store_id: Uuid,
    id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let deleted = sqlx::query!(
        "DELETE FROM search_synonyms WHERE id = $1 AND store_id = $2",
        id,
        store_id
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    if deleted.rows_affected() == 0 {
        return Err(GelyanError::NotFound {
            resource: format!("search synonym {id}"),
        });
    }
    enqueue_store_reindex_tx(&mut tx, store_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(())
}

/// Add a stop word and enqueue the store's reindex. Returns the normalized word.
pub async fn add_search_stop_word(
    pool: &PgPool,
    store_id: Uuid,
    raw: &str,
) -> Result<String, GelyanError> {
    ensure_store(pool, store_id).await?;
    let word = normalize_term(raw);
    if let Some(problem) = term_problem(&word) {
        return Err(validation("word", problem));
    }
    let mut tx = pool.begin().await.map_err(db_err)?;
    lock_store_vocabulary(&mut tx, store_id).await?;
    let count: i64 = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "n!" FROM search_stop_words WHERE store_id = $1"#,
        store_id
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if count >= MAX_STOP_WORDS {
        return Err(validation(
            "word",
            format!("a store has at most {MAX_STOP_WORDS} stop words"),
        ));
    }
    sqlx::query!(
        "INSERT INTO search_stop_words (store_id, word) VALUES ($1, $2)",
        store_id,
        word
    )
    .execute(&mut *tx)
    .await
    .map_err(|err| {
        map_unique(
            err,
            "search_stop_word_exists",
            "this stop word already exists for the store",
        )
    })?;
    enqueue_store_reindex_tx(&mut tx, store_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(word)
}

/// Remove a stop word and enqueue the store's reindex.
pub async fn delete_search_stop_word(
    pool: &PgPool,
    store_id: Uuid,
    raw: &str,
) -> Result<(), GelyanError> {
    let word = normalize_term(raw);
    let mut tx = pool.begin().await.map_err(db_err)?;
    let deleted = sqlx::query!(
        "DELETE FROM search_stop_words WHERE store_id = $1 AND word = $2",
        store_id,
        word
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    if deleted.rows_affected() == 0 {
        return Err(GelyanError::NotFound {
            resource: "search stop word".to_owned(),
        });
    }
    enqueue_store_reindex_tx(&mut tx, store_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(())
}

/// Manual full reindex of one store (deduplicated with any pending one).
pub async fn request_store_reindex(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<SearchReindexStatus, GelyanError> {
    ensure_store(pool, store_id).await?;
    let mut tx = pool.begin().await.map_err(db_err)?;
    enqueue_store_reindex_tx(&mut tx, store_id).await?;
    tx.commit().await.map_err(db_err)?;
    get_store_reindex_status(pool, store_id).await
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "search vocabulary database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(terms: &[&str], source: Option<&str>) -> SearchSynonymInput {
        SearchSynonymInput {
            terms: terms.iter().map(|t| (*t).to_owned()).collect(),
            one_way_source: source.map(str::to_owned),
        }
    }

    #[test]
    fn groups_are_normalized_sorted_and_deduplicated() {
        let (terms, source) =
            normalize_synonym_input(&input(&["  Sweat ", "pull", "PULL", "Chandail"], None))
                .unwrap();
        assert_eq!(terms, vec!["chandail", "pull", "sweat"]);
        assert_eq!(source, None);
        assert!(normalize_synonym_input(&input(&["pull", "Pull"], None)).is_err());
        assert!(normalize_synonym_input(&input(&["pull", ""], None)).is_err());
        assert!(normalize_synonym_input(&input(&["pull", &"x".repeat(65)], None)).is_err());
        assert!(normalize_synonym_input(&input(&["pull", "a\u{0}b"], None)).is_err());
    }

    #[test]
    fn one_way_synonyms_need_a_distinct_target() {
        let (terms, source) =
            normalize_synonym_input(&input(&["Sweat", "pull"], Some(" Pull "))).unwrap();
        assert_eq!(terms, vec!["sweat"]);
        assert_eq!(source.as_deref(), Some("pull"));
        assert!(normalize_synonym_input(&input(&["pull"], Some("pull"))).is_err());
        let many: Vec<String> = (0..21).map(|i| format!("t{i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(normalize_synonym_input(&input(&many, None)).is_err());
    }
}
