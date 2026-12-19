//! Clean Room `route_aliases` canonical path & automatic 301 redirect manager.
//!
//! Handles automatic 301 redirect creation (`is_system_managed = TRUE`) on:
//! - product slug renames
//! - category slug renames (including all descendant categories)
//! - category tree moves (including all descendant categories)
//!
//! Flattens prior 301 redirects pointing to the old path so redirect chains never accumulate,
//! and removes any stale redirect when an entity moves back to an older path (zero redirect loops).

use gelyan_types::GelyanError;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

/// Validate a URL slug segment (`^[a-z0-9]+(?:-[a-z0-9]+)*$`, max 128 chars).
#[must_use]
pub fn is_valid_slug(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > 128 {
        return false;
    }
    if raw.starts_with('-') || raw.ends_with('-') || raw.contains("--") {
        return false;
    }
    raw.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Synchronize a single entity's canonical `200` route alias in `store_id`.
///
/// If the entity previously had a different canonical `200` path in this store:
/// 1. The old canonical path becomes a `301` redirect (`is_system_managed = TRUE`) pointing to `new_path`.
/// 2. Any existing `301`/`302` redirects pointing to the old path are flattened to point directly to `new_path`.
/// 3. The new canonical path is upserted with `http_status = 200, redirect_to = NULL` (replacing any old
///    redirect at `new_path` so moving/renaming back never creates a redirect loop).
///
/// Returns `Ok(Some(old_path))` when a redirect was generated, or `Ok(None)` if this was an initial
/// creation or unchanged path.
pub(crate) async fn sync_canonical_route_alias_tx(
    tx: &mut Transaction<'_, Postgres>,
    store_id: Uuid,
    target_type: &str,
    target_id: Uuid,
    new_path: &str,
) -> Result<Option<String>, GelyanError> {
    sync_canonical_route_alias_tx_mode(tx, store_id, target_type, target_id, new_path, true).await
}

/// Move a canonical route without publishing a 301 from the old path.
///
/// Used for a free CMS page that has never been published: its path is not public yet, so
/// changing it must not reveal the new path through a redirect. Once the page goes live the
/// normal [`sync_canonical_route_alias_tx`] takes over and creates redirects from then on.
pub(crate) async fn move_canonical_route_alias_without_redirect_tx(
    tx: &mut Transaction<'_, Postgres>,
    store_id: Uuid,
    target_type: &str,
    target_id: Uuid,
    new_path: &str,
) -> Result<(), GelyanError> {
    sync_canonical_route_alias_tx_mode(tx, store_id, target_type, target_id, new_path, false)
        .await
        .map(|_| ())
}

async fn sync_canonical_route_alias_tx_mode(
    tx: &mut Transaction<'_, Postgres>,
    store_id: Uuid,
    target_type: &str,
    target_id: Uuid,
    new_path: &str,
    create_redirect: bool,
) -> Result<Option<String>, GelyanError> {
    let existing_canonical: Option<(Uuid, String)> = sqlx::query_as!(
        CanonicalRow,
        r#"
        SELECT id, path
        FROM route_aliases
        WHERE store_id = $1
          AND target_type = $2
          AND target_id = $3
          AND http_status = 200
        FOR UPDATE
        "#,
        store_id,
        target_type,
        target_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .map(|r| (r.id, r.path));

    if let Some((_, ref old_path)) = existing_canonical
        && old_path == new_path
    {
        return Ok(None);
    }

    // Check if `new_path` is currently occupied by a DIFFERENT entity's canonical 200 route.
    let occupant = sqlx::query!(
        r#"
        SELECT id, target_type, target_id, http_status
        FROM route_aliases
        WHERE store_id = $1 AND path = $2
        FOR UPDATE
        "#,
        store_id,
        new_path,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    // Any alias, canonical or redirect, that belongs to another entity is a historical public
    // path. It must not be silently overwritten: a free CMS page could otherwise capture the
    // old /legal/cgv redirect and break the checkout link. The owner may reclaim its own path.
    if let Some(ref occ) = occupant
        && (occ.target_type != target_type || occ.target_id != Some(target_id))
    {
        return Err(GelyanError::Conflict {
            code: "route_path_already_in_use".to_owned(),
            message: format!(
                "canonical storefront path '{new_path}' is already used by another {target_type}"
            ),
        });
    }

    // Convert old canonical 200 row into a 301 redirect pointing to `new_path`.
    if !create_redirect {
        if let Some((old_id, _)) = existing_canonical {
            if let Some(occ) = occupant {
                sqlx::query("DELETE FROM route_aliases WHERE id = $1")
                    .bind(occ.id)
                    .execute(&mut **tx)
                    .await
                    .map_err(db_err)?;
            }
            sqlx::query(
                "UPDATE route_aliases SET path = $2, redirect_to = NULL, http_status = 200,
                        is_system_managed = TRUE WHERE id = $1",
            )
            .bind(old_id)
            .bind(new_path)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
            return Ok(None);
        }
        if let Some(occ) = occupant {
            sqlx::query(
                "UPDATE route_aliases SET target_type = $2, target_id = $3, redirect_to = NULL,
                        http_status = 200, is_system_managed = TRUE WHERE id = $1",
            )
            .bind(occ.id)
            .bind(target_type)
            .bind(target_id)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
            return Ok(None);
        }
    }

    let old_path_turned_redirect =
        if create_redirect && let Some((old_id, old_path)) = existing_canonical {
            sqlx::query!(
                r#"
            UPDATE route_aliases
            SET http_status = 301,
                redirect_to = $2,
                is_system_managed = TRUE
            WHERE id = $1
            "#,
                old_id,
                new_path,
            )
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;

            // Flatten any existing system redirects that pointed to `old_path` -> point straight to `new_path`
            // (and avoid self-redirect if `path == new_path`, which will be overwritten below).
            sqlx::query!(
                r#"
            UPDATE route_aliases
            SET redirect_to = $3
            WHERE store_id = $1
              AND http_status IN (301, 302)
              AND redirect_to = $2
              AND path <> $3
            "#,
                store_id,
                old_path,
                new_path,
            )
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;

            Some(old_path)
        } else {
            None
        };

    // Upsert canonical 200 alias at `new_path` (replaces any prior 301/302 at `new_path` so zero loops).
    if let Some(occ) = occupant {
        sqlx::query!(
            r#"
            UPDATE route_aliases
            SET target_type = $2,
                target_id = $3,
                redirect_to = NULL,
                http_status = 200,
                is_system_managed = TRUE
            WHERE id = $1
            "#,
            occ.id,
            target_type,
            target_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    } else {
        sqlx::query!(
            r#"
            INSERT INTO route_aliases (
                store_id, path, target_type, target_id, redirect_to, http_status, is_system_managed
            )
            VALUES ($1, $2, $3, $4, NULL, 200, TRUE)
            "#,
            store_id,
            new_path,
            target_type,
            target_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }

    Ok(old_path_turned_redirect)
}

struct CanonicalRow {
    id: Uuid,
    path: String,
}

/// Remove all `route_aliases` pointing to an entity (used when deleting a draft product or leaf category).
pub(crate) async fn delete_entity_routes_tx(
    tx: &mut Transaction<'_, Postgres>,
    target_type: &str,
    target_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query!(
        "DELETE FROM route_aliases WHERE target_type = $1 AND target_id = $2",
        target_type,
        target_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Remove canonical `200` `route_aliases` rows for an entity (used when a product transitions to
/// `visibility = 'not_visible'`, preserving any manual 301/302 redirects).
pub(crate) async fn delete_canonical_200_routes_tx(
    tx: &mut Transaction<'_, Postgres>,
    target_type: &str,
    target_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query!(
        "DELETE FROM route_aliases WHERE target_type = $1 AND target_id = $2 AND http_status = 200",
        target_type,
        target_id,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "route_aliases database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_url_slugs_strictly() {
        assert!(is_valid_slug("hoodie-essentiel-kopang-noir"));
        assert!(is_valid_slug("vetements"));
        assert!(is_valid_slug("a1-b2"));
        assert!(!is_valid_slug(""));
        assert!(!is_valid_slug("-leading"));
        assert!(!is_valid_slug("trailing-"));
        assert!(!is_valid_slug("double--dash"));
        assert!(!is_valid_slug("UpperCase"));
        assert!(!is_valid_slug("with/slash"));
        assert!(!is_valid_slug("with space"));
    }
}
