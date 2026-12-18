//! Sale terms (CGV) source resolution.
//!
//! Deployment-managed terms (P1.3d) are configured by `GELYAN_TERMS_VERSION` and frozen at
//! start-up. From P1.4g the merchant may instead publish terms from the Admin: the current
//! version is then the latest `contract_documents` row of kind `terms`, read through a short
//! in-process cache invalidated on publication. Every instance converges within
//! [`TERMS_CACHE_TTL`].

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// How long one process caches the current terms version read from the database. Publication
/// invalidates the local cache immediately; other instances pick the new version within this
/// bound.
pub const TERMS_CACHE_TTL: Duration = Duration::from_secs(30);

/// Version of the terms document whose content is read at checkout.
///
/// Returns the latest registered `terms` document version by creation time. `None` means no
/// terms were ever published in the database.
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
    state: Mutex<Option<CachedTerms>>,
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
            state: Mutex::new(None),
        }
    }

    /// Current version, reading the database when the cache is empty or stale.
    ///
    /// A poisoned mutex is replaced rather than propagated: the cache holds no security state.
    pub async fn current_version(&self, pool: &PgPool) -> Result<Option<String>, GelyanError> {
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.as_ref()
                && cached.loaded_at.elapsed() < self.ttl
            {
                return Ok(cached.version.clone());
            }
        }
        let version = latest_terms_version(pool).await?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(CachedTerms {
            version: version.clone(),
            loaded_at: Instant::now(),
        });
        Ok(version)
    }

    /// Drop the cached version after a publication in this process.
    pub fn invalidate(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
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
}
