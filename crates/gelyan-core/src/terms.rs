//! Sale terms (CGV) source resolution.
//!
//! Deployment-managed terms (P1.3d) are configured by `GELYAN_TERMS_VERSION` and frozen at
//! start-up. From P1.4g the merchant may instead publish terms from the Admin: the current
//! version of each selling store is the document referenced by `store_terms_current`, read
//! through a short in-process cache keyed by store and invalidated on publication. Every
//! instance converges within [`TERMS_CACHE_TTL`].

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

/// Reserved label of the synthetic demo terms. Admin publication must never create a real terms
/// version under this label because the live B2C start-up guard rejects it.
pub const DEMO_TERMS_VERSION: &str = "demo-v2.0-fr";

/// Whether a terms version label is the reserved synthetic demo label outside demo mode.
pub fn is_reserved_demo_terms_label(version: &str, demo_mode: bool) -> bool {
    !demo_mode && version.trim() == DEMO_TERMS_VERSION
}

/// How long one process caches the current terms version read from the database. Publication
/// invalidates the local cache immediately; other instances pick the new version within this
/// bound.
pub const TERMS_CACHE_TTL: Duration = Duration::from_secs(30);

/// Current terms version of one store, read from the per-store active reference. The reference
/// is distinct from contract document creation: republishing an older version updates it without
/// changing which document is the latest by creation date.
pub async fn current_terms_version_for_store(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<Option<String>, GelyanError> {
    let version: Option<String> = sqlx::query_scalar(
        "SELECT cd.version
         FROM store_terms_current c
         JOIN contract_documents cd ON cd.id = c.contract_document_id
         WHERE c.store_id = $1 AND cd.kind = 'terms'",
    )
    .bind(store_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(version)
}

/// Active terms version of the default active store (the storefront's implicit scope).
pub async fn current_terms_version_for_active_store(
    pool: &PgPool,
) -> Result<Option<String>, GelyanError> {
    let store = crate::catalog::resolve_active_store(pool, None).await?;
    current_terms_version_for_store(pool, store.store_id).await
}

/// Active selling stores of active channels, in the storefront's default-first order. Terms
/// validation and legacy adoption must cover every store that can actually sell, not only the
/// implicit default store.
pub async fn active_selling_stores(pool: &PgPool) -> Result<Vec<(Uuid, String)>, GelyanError> {
    let rows = sqlx::query(
        "SELECT s.id, s.code
         FROM stores s
         JOIN channels c ON c.id = s.channel_id
         WHERE s.is_active = TRUE AND c.is_active = TRUE
         ORDER BY s.is_default DESC, s.created_at ASC, s.id ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    rows.into_iter()
        .map(|row| {
            Ok((
                row.try_get("id").map_err(db_err)?,
                row.try_get("code").map_err(db_err)?,
            ))
        })
        .collect()
}

/// One active terms document with its merchant source and the mediator recorded when it was
/// frozen. `source_text` is the exact text the Admin edits; `frozen_text` is what orders freeze.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermsPublication {
    pub contract_document_id: Uuid,
    pub version: String,
    pub source_text: Option<String>,
    pub mediator: Option<MediatorBlock>,
    pub frozen_text: String,
    pub published_at: OffsetDateTime,
}

/// Active terms document of one store. Missing source metadata is possible for a legacy
/// contract document; callers must not guess the merchant text in that case.
pub async fn current_terms_document_for_store(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<Option<TermsPublication>, GelyanError> {
    let row = sqlx::query(
        "SELECT cd.id, cd.version, cd.content_text, cd.created_at,
                tp.source_text, tp.mediator_name, tp.mediator_contact, tp.mediator_website
         FROM store_terms_current c
         JOIN contract_documents cd ON cd.id = c.contract_document_id
         LEFT JOIN terms_publications tp ON tp.contract_document_id = cd.id
         WHERE c.store_id = $1 AND cd.kind = 'terms'",
    )
    .bind(store_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(publication_from_row(&row)?))
}

/// Terms document registered under a version, with its source metadata when known.
pub async fn terms_document_for_version(
    pool: &PgPool,
    version: &str,
) -> Result<Option<TermsPublication>, GelyanError> {
    let row = sqlx::query(
        "SELECT cd.id, cd.version, cd.content_text, cd.created_at,
                tp.source_text, tp.mediator_name, tp.mediator_contact, tp.mediator_website
         FROM contract_documents cd
         LEFT JOIN terms_publications tp ON tp.contract_document_id = cd.id
         WHERE cd.kind = 'terms' AND cd.version = $1",
    )
    .bind(version.trim())
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    row.map(|row| publication_from_row(&row)).transpose()
}

fn publication_from_row(row: &sqlx::postgres::PgRow) -> Result<TermsPublication, GelyanError> {
    let source_text: Option<String> = row.try_get("source_text").map_err(db_err)?;
    let mediator = match (
        row.try_get::<Option<String>, _>("mediator_name")
            .map_err(db_err)?,
        row.try_get::<Option<String>, _>("mediator_contact")
            .map_err(db_err)?,
        row.try_get::<Option<String>, _>("mediator_website")
            .map_err(db_err)?,
    ) {
        (Some(name), Some(contact), Some(website)) => Some(MediatorBlock {
            name,
            contact,
            website,
        }),
        _ => None,
    };
    Ok(TermsPublication {
        contract_document_id: row.try_get("id").map_err(db_err)?,
        version: row.try_get("version").map_err(db_err)?,
        source_text,
        mediator,
        frozen_text: row.try_get("content_text").map_err(db_err)?,
        published_at: row.try_get("created_at").map_err(db_err)?,
    })
}

/// Record the merchant source and mediator that produced a frozen terms document. Repeating the
/// same values is idempotent; a different source for the same document is a conflict.
pub async fn ensure_terms_publication_tx(
    tx: &mut Transaction<'_, Postgres>,
    contract_document_id: Uuid,
    source_text: &str,
    mediator: &MediatorBlock,
    actor: Option<Uuid>,
) -> Result<(), GelyanError> {
    sqlx::query(
        "INSERT INTO terms_publications (
             contract_document_id, source_text, mediator_name, mediator_contact,
             mediator_website, created_by_admin_id
         ) VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (contract_document_id) DO NOTHING",
    )
    .bind(contract_document_id)
    .bind(source_text)
    .bind(&mediator.name)
    .bind(&mediator.contact)
    .bind(&mediator.website)
    .bind(actor)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    let row = sqlx::query(
        "SELECT source_text, mediator_name, mediator_contact, mediator_website
         FROM terms_publications WHERE contract_document_id = $1",
    )
    .bind(contract_document_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    let stored_source: String = row.try_get("source_text").map_err(db_err)?;
    let stored_name: String = row.try_get("mediator_name").map_err(db_err)?;
    let stored_contact: String = row.try_get("mediator_contact").map_err(db_err)?;
    let stored_website: String = row.try_get("mediator_website").map_err(db_err)?;
    if stored_source != source_text
        || stored_name != mediator.name
        || stored_contact != mediator.contact
        || stored_website != mediator.website
    {
        return Err(GelyanError::Conflict {
            code: "terms_publication_source_conflict".to_owned(),
            message: "this terms document was frozen from another source or mediator".to_owned(),
        });
    }
    Ok(())
}

/// Point one store at its active terms document.
pub async fn set_store_terms_current_tx(
    tx: &mut Transaction<'_, Postgres>,
    store_id: Uuid,
    contract_document_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query(
        "INSERT INTO store_terms_current (store_id, contract_document_id)
         VALUES ($1, $2)
         ON CONFLICT (store_id) DO UPDATE
         SET contract_document_id = EXCLUDED.contract_document_id,
             updated_at = CASE
                 WHEN store_terms_current.contract_document_id = EXCLUDED.contract_document_id
                 THEN store_terms_current.updated_at
                 ELSE now()
             END",
    )
    .bind(store_id)
    .bind(contract_document_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Derive the merchant source from a frozen legacy text when and only when the current mediator
/// block explains the complete suffix. Returns `None` rather than guessing an ambiguous source.
#[must_use]
pub fn derive_legacy_source(frozen: &str, mediator: &MediatorBlock) -> Option<String> {
    if frozen.ends_with(&append_mediator_block(
        "",
        &mediator.name,
        &mediator.contact,
        &mediator.website,
    )) {
        Some(strip_mediator_block(
            frozen,
            &mediator.name,
            &mediator.contact,
            &mediator.website,
        ))
    } else {
        None
    }
}

/// Adopt the last deployment-registered terms for every active selling store that has no
/// per-store reference yet. Admin publications are deliberately excluded: an inactive store's
/// publication must never become another store's active terms.
pub async fn adopt_legacy_terms_for_selling_stores(
    pool: &PgPool,
    mediator: &MediatorBlock,
) -> Result<u64, GelyanError> {
    let stores = active_selling_stores(pool).await?;
    if stores.is_empty() {
        return Ok(0);
    }
    let row: Option<(Uuid, String, String)> = sqlx::query_as(
        "SELECT cd.id, cd.version, cd.content_text
         FROM contract_documents cd
         WHERE cd.kind = 'terms'
           AND cd.version <> $1
           AND (
             NOT EXISTS (SELECT 1 FROM terms_publications tp
                         WHERE tp.contract_document_id = cd.id)
             OR EXISTS (SELECT 1 FROM terms_publications tp
                        WHERE tp.contract_document_id = cd.id
                          AND tp.created_by_admin_id IS NULL)
           )
         ORDER BY cd.created_at DESC, cd.id DESC
         LIMIT 1",
    )
    .bind(DEMO_TERMS_VERSION)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some((id, _version, frozen)) = row else {
        return Ok(0);
    };
    let source = derive_legacy_source(&frozen, mediator);
    let mut tx = pool.begin().await.map_err(db_err)?;
    if let Some(source) = &source {
        ensure_terms_publication_tx(&mut tx, id, source, mediator, None).await?;
    }
    let mut adopted = 0_u64;
    for (store_id, _) in stores {
        let inserted = sqlx::query(
            "INSERT INTO store_terms_current (store_id, contract_document_id)
             VALUES ($1, $2)
             ON CONFLICT (store_id) DO NOTHING",
        )
        .bind(store_id)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        if inserted.rows_affected() == 1 {
            adopted += 1;
        }
    }
    tx.commit().await.map_err(db_err)?;
    Ok(adopted)
}

/// True when the active terms frozen for this store still correspond to the mediator configured
/// on the server. A mediator change requires publishing a new version.
pub async fn active_terms_use_mediator(
    pool: &PgPool,
    store_id: Uuid,
    mediator: &MediatorBlock,
) -> Result<bool, GelyanError> {
    let Some(document) = current_terms_document_for_store(pool, store_id).await? else {
        return Ok(true);
    };
    let (source, recorded) = match (document.source_text.as_deref(), document.mediator.as_ref()) {
        (Some(source), Some(recorded)) => (source.to_owned(), recorded.clone()),
        _ => {
            let Some(source) = derive_legacy_source(&document.frozen_text, mediator) else {
                return Ok(false);
            };
            (source, mediator.clone())
        }
    };
    if recorded != *mediator {
        return Ok(false);
    }
    Ok(append_mediator_block(
        &source,
        &mediator.name,
        &mediator.contact,
        &mediator.website,
    ) == document.frozen_text)
}

/// Same check for the default active store.
pub async fn active_terms_use_mediator_for_active_store(
    pool: &PgPool,
    mediator: &MediatorBlock,
) -> Result<bool, GelyanError> {
    let store = crate::catalog::resolve_active_store(pool, None).await?;
    active_terms_use_mediator(pool, store.store_id, mediator).await
}

/// Live Admin-managed mode requires a real merchant terms document, never the synthetic demo
/// version, before opening B2C checkout.
pub fn validate_admin_terms_start(current: Option<&str>) -> Result<(), GelyanError> {
    match current {
        Some(DEMO_TERMS_VERSION) => Err(GelyanError::Validation {
            code: "demo_terms_not_valid_live".to_owned(),
            message: "The only registered sale terms are the synthetic demo version: publish the merchant's CGV from Admin → Conditions générales de vente (start with GELYAN_PREPRODUCTION=true if checkout must stay closed until then) or set GELYAN_TERMS_VERSION and GELYAN_TERMS_FILE".to_owned(),
            fields: BTreeMap::new(),
        }),
        Some(_) => Ok(()),
        None => Err(GelyanError::Validation {
            code: "missing_terms_version".to_owned(),
            message: "No sale terms are published: set GELYAN_TERMS_VERSION and GELYAN_TERMS_FILE, or start with GELYAN_PREPRODUCTION=true and publish them from Admin → Conditions générales de vente before opening checkout".to_owned(),
            fields: BTreeMap::new(),
        }),
    }
}

fn annotate_store_code(error: GelyanError, store_code: &str) -> GelyanError {
    match error {
        GelyanError::Validation {
            code,
            message,
            fields,
        } => GelyanError::Validation {
            code,
            message: format!("Store '{store_code}': {message}"),
            fields,
        },
        other => other,
    }
}

/// Check that every active selling store has an active, non-demo terms document frozen with the
/// configured mediator. One store missing a reference or carrying a stale mediator refuses the
/// live start instead of only checking the implicit default store.
pub async fn validate_admin_terms_for_selling_stores(
    pool: &PgPool,
    mediator: &MediatorBlock,
) -> Result<(), GelyanError> {
    let stores = active_selling_stores(pool).await?;
    if stores.is_empty() {
        return Err(GelyanError::NotFound {
            resource: "store".to_owned(),
        });
    }
    for (store_id, store_code) in stores {
        let current = current_terms_version_for_store(pool, store_id).await?;
        validate_admin_terms_start(current.as_deref())
            .map_err(|error| annotate_store_code(error, &store_code))?;
        if !active_terms_use_mediator(pool, store_id, mediator).await? {
            return Err(GelyanError::Validation {
                code: "terms_mediator_mismatch".to_owned(),
                message: format!(
                    "Store '{store_code}': the active sale terms were frozen with another mediator: publish a new terms version with the current mediator before opening checkout"
                ),
                fields: BTreeMap::new(),
            });
        }
    }
    Ok(())
}

/// Register the configured deployment terms and, outside demo mode only, synchronise the store
/// bindings and CMS sources. A demo start may show the synthetic terms but must never replace a
/// merchant's per-store references.
pub async fn apply_startup_terms(
    pool: &PgPool,
    version: &str,
    source: &str,
    frozen: &str,
    mediator: &MediatorBlock,
    demo_mode: bool,
) -> Result<crate::mail::ContractDocumentRef, GelyanError> {
    if is_reserved_demo_terms_label(version, demo_mode) {
        return Err(GelyanError::Validation {
            code: "reserved_terms_version".to_owned(),
            message: "the demo-v2.0-fr label is reserved for the synthetic demonstration terms"
                .to_owned(),
            fields: BTreeMap::new(),
        });
    }
    let reference = crate::mail::register_contract_document(
        pool,
        crate::mail::ContractDocumentKind::Terms,
        version,
        frozen,
    )
    .await?;
    if !demo_mode {
        crate::cms::sync_deployment_terms(pool, reference.id, source, mediator, None).await?;
    }
    Ok(reference)
}

/// Latest registered `terms` document version by creation time, for diagnostics and legacy
/// adoption. Checkout reads the per-store active reference instead.
pub async fn latest_terms_version(pool: &PgPool) -> Result<Option<String>, GelyanError> {
    let version: Option<String> = sqlx::query_scalar(
        "SELECT version FROM contract_documents WHERE kind = 'terms'
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(version)
}

/// Text of one immutable terms version.
pub async fn load_terms_text(pool: &PgPool, version: &str) -> Result<Option<String>, GelyanError> {
    let text: Option<String> = sqlx::query_scalar(
        "SELECT content_text FROM contract_documents WHERE kind = 'terms' AND version = $1",
    )
    .bind(version.trim())
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(text)
}

/// Public mediation details shown by the generated legal blocks and appended to the frozen
/// terms (P1.3d rule).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediatorBlock {
    pub name: String,
    pub contact: String,
    pub website: String,
}

/// Append the P1.3d mediation block to the merchant's terms text.
#[must_use]
pub fn append_mediator_block(
    text: &str,
    mediator_name: &str,
    mediator_contact: &str,
    mediator_website: &str,
) -> String {
    format!(
        "{text}\n\nMédiation de la consommation\nSi votre réclamation écrite auprès du vendeur reste sans solution, vous pouvez saisir gratuitement le médiateur de la consommation.\n{}\n{}\n{}{}\n",
        mediator_name,
        mediator_contact,
        if mediator_website == "https://www.economie.gouv.fr/mediation-conso" {
            "Information sur la médiation : "
        } else {
            ""
        },
        mediator_website
    )
}

/// Remove the mediation block appended by [`append_mediator_block`] so the Admin edits the
/// merchant's own text, not the generated suffix. Returns the text unchanged when the block is
/// absent (a text registered before the mediator was configured).
#[must_use]
pub fn strip_mediator_block(
    text: &str,
    mediator_name: &str,
    mediator_contact: &str,
    mediator_website: &str,
) -> String {
    let suffix = append_mediator_block("", mediator_name, mediator_contact, mediator_website);
    text.strip_suffix(&suffix).unwrap_or(text).to_owned()
}

/// Short in-process cache of the current terms version.
#[derive(Debug)]
pub struct TermsCache {
    ttl: Duration,
    state: Mutex<HashMap<Uuid, CachedTerms>>,
    generation: AtomicU64,
}

#[derive(Debug, Clone)]
struct CachedTerms {
    version: Option<String>,
    loaded_at: Instant,
}

impl Default for TermsCache {
    fn default() -> Self {
        Self::new(TERMS_CACHE_TTL)
    }
}

impl TermsCache {
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            state: Mutex::new(HashMap::new()),
            generation: AtomicU64::new(0),
        }
    }

    /// Current version of one store, reading the database when the cache is empty or stale.
    ///
    /// A read that started before an invalidation must not repopulate the cache with the old
    /// version. The generation is captured before the SQL read and checked again under the
    /// cache lock; a concurrent invalidation makes the read retry. The TTL starts at the
    /// beginning of the read, not at the end. A poisoned mutex is replaced rather than
    /// propagated: the cache holds no security state.
    pub async fn current_version(
        &self,
        pool: &PgPool,
        store_id: Uuid,
    ) -> Result<Option<String>, GelyanError> {
        loop {
            {
                let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(cached) = guard.get(&store_id)
                    && cached.loaded_at.elapsed() < self.ttl
                {
                    return Ok(cached.version.clone());
                }
            }
            let generation = self.generation.load(Ordering::SeqCst);
            let started = Instant::now();
            let version = current_terms_version_for_store(pool, store_id).await?;
            if !self.store_if_current_generation(store_id, &version, started, generation) {
                continue;
            }
            return Ok(version);
        }
    }

    fn store_if_current_generation(
        &self,
        store_id: Uuid,
        version: &Option<String>,
        loaded_at: Instant,
        generation: u64,
    ) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.generation.load(Ordering::SeqCst) != generation {
            return false;
        }
        guard.insert(
            store_id,
            CachedTerms {
                version: version.clone(),
                loaded_at,
            },
        );
        true
    }

    /// Active version of the default active store, through the same cache and generation guard.
    pub async fn current_version_for_active_store(
        &self,
        pool: &PgPool,
    ) -> Result<Option<String>, GelyanError> {
        let store = crate::catalog::resolve_active_store(pool, None).await?;
        self.current_version(pool, store.store_id).await
    }

    /// Drop the cached version after a publication in this process.
    pub fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    /// Drop the cached version of one store after a publication in this process.
    pub fn invalidate_store(&self, store_id: Uuid) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&store_id);
    }
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "terms database error");
    GelyanError::Internal {
        message: "terms database error".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mediator_block_round_trips_and_is_removed_before_editing() {
        let raw = "Article 1 — Prix\nArticle 2 — Livraison";
        let full = append_mediator_block(
            raw,
            "Médiateur Exemple",
            "1 rue Exemple",
            "https://mediateur.example",
        );
        assert!(full.contains("Médiation de la consommation"));
        assert_eq!(
            strip_mediator_block(
                &full,
                "Médiateur Exemple",
                "1 rue Exemple",
                "https://mediateur.example"
            ),
            raw
        );
        assert_eq!(
            strip_mediator_block(
                raw,
                "Médiateur Exemple",
                "1 rue Exemple",
                "https://mediateur.example"
            ),
            raw
        );
    }

    #[test]
    fn public_mediation_website_keeps_the_information_prefix() {
        let full = append_mediator_block(
            "Texte",
            "Médiateur",
            "contact",
            "https://www.economie.gouv.fr/mediation-conso",
        );
        assert!(full.contains(
            "Information sur la médiation : https://www.economie.gouv.fr/mediation-conso"
        ));
    }

    #[test]
    fn an_in_flight_read_cannot_repopulate_the_cache_after_invalidation() {
        let cache = TermsCache::new(Duration::from_secs(30));
        let store = Uuid::now_v7();
        let generation = cache.generation.load(Ordering::SeqCst);
        cache.invalidate_store(store);
        assert!(
            !cache.store_if_current_generation(
                store,
                &Some("v1".to_owned()),
                Instant::now(),
                generation,
            ),
            "a read started before the publication must not win the cache"
        );
        assert!(cache.state.lock().expect("lock").get(&store).is_none());
    }
}
