//! « One photo per colour » (`docs/specs/demo-storefront.md` §4.2): the single place that decides
//! which photos a product shows. The product page, cards, cart, order lines and search index all
//! read their photos here, so a colour photographed on one size is shown on every size.

use std::collections::BTreeMap;

use gelyan_ext::MediaImageVariant;
use gelyan_types::GelyanError;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::pricing::JOB_TYPE_SEARCH_UPSERT_PRODUCT;
use crate::products::{ProductMediaView, load_product_media_batch};

/// Where the photos of a product come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PhotoSource {
    /// The product's own media.
    Own,
    /// A sibling variant with the same option on every axis that switches the preview image.
    Sibling,
    /// The configurable parent.
    Parent,
}

/// Photos resolved for one product, in gallery order.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedPhotos {
    pub source: PhotoSource,
    pub media: Vec<ProductMediaView>,
}

impl ResolvedPhotos {
    /// The photo of cards, cart lines, orders and search hits: `main` first, then gallery order.
    pub fn main(&self) -> Option<&ProductMediaView> {
        self.media
            .iter()
            .find(|media| media.role == "main")
            .or_else(|| self.media.first())
    }

    /// Whether the photo shows this product's own option rather than the parent's generic photo.
    pub fn shows_own_option(&self) -> bool {
        self.source != PhotoSource::Parent
    }
}

/// Main photo of `product_id` as a public URL and its responsive candidates.
pub(crate) fn card_image(
    photos: &BTreeMap<Uuid, ResolvedPhotos>,
    product_id: Uuid,
) -> (Option<String>, Vec<MediaImageVariant>) {
    photos
        .get(&product_id)
        .and_then(ResolvedPhotos::main)
        .map_or((None, Vec::new()), |media| {
            (Some(media.url.clone()), media.variants.clone())
        })
}

/// Resolve the photos of `product_ids`. A variant without media uses, in this order:
///
/// 1. the media of the first sibling (axis option order, then id) that has the same option on the
///    axis marked `update_preview_image` (on all of them when several are marked). A sibling the
///    merchant archived still counts, a draft does not: its photos were never published;
/// 2. the media of its parent.
///
/// A product with no photo at all is absent from the result.
pub(crate) async fn resolve_product_photos(
    conn: &mut PgConnection,
    product_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, ResolvedPhotos>, GelyanError> {
    if product_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let owners = sqlx::query!(
        r#"
        SELECT
            p.id,
            own.present AS "has_own!",
            sibling.id AS "sibling_id?",
            p.parent_id
        FROM products p
        CROSS JOIN LATERAL (
            SELECT EXISTS (SELECT 1 FROM product_media m WHERE m.product_id = p.id) AS present
        ) own
        LEFT JOIN LATERAL (
            SELECT s.id
            FROM products s
            WHERE s.parent_id = p.parent_id
              AND s.id <> p.id
              AND s.status IN ('active', 'archived')
              AND EXISTS (SELECT 1 FROM product_media m WHERE m.product_id = s.id)
              AND EXISTS (
                  SELECT 1
                  FROM product_variant_axes pva
                  JOIN attribute_definitions ad ON ad.id = pva.attribute_id
                  WHERE pva.product_id = p.parent_id AND ad.update_preview_image
              )
              AND NOT EXISTS (
                  SELECT 1
                  FROM product_variant_axes pva
                  JOIN attribute_definitions ad ON ad.id = pva.attribute_id
                  WHERE pva.product_id = p.parent_id
                    AND ad.update_preview_image
                    AND (s.attributes ->> ad.code = p.attributes ->> ad.code) IS NOT TRUE
              )
            ORDER BY (
                -- Rank of the sibling's option on each axis, in axis order.
                SELECT array_agg((
                    SELECT count(*)
                    FROM attribute_options ao
                    JOIN attribute_options mine
                      ON mine.attribute_id = ao.attribute_id
                     AND mine.code = s.attributes ->> ad.code
                    WHERE ao.attribute_id = ad.id
                      AND (ao.sort_order, ao.code) < (mine.sort_order, mine.code)
                ) ORDER BY pva.position, ad.sort_order, ad.code)
                FROM product_variant_axes pva
                JOIN attribute_definitions ad ON ad.id = pva.attribute_id
                WHERE pva.product_id = p.parent_id
            ), s.id
            LIMIT 1
        ) sibling ON NOT own.present
        WHERE p.id = ANY($1)
        "#,
        product_ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;

    let picks: Vec<(Uuid, Uuid, PhotoSource)> = owners
        .into_iter()
        .filter_map(|row| {
            if row.has_own {
                Some((row.id, row.id, PhotoSource::Own))
            } else if let Some(sibling) = row.sibling_id {
                Some((row.id, sibling, PhotoSource::Sibling))
            } else {
                row.parent_id
                    .map(|parent| (row.id, parent, PhotoSource::Parent))
            }
        })
        .collect();
    let mut owner_ids: Vec<Uuid> = picks.iter().map(|(_, owner, _)| *owner).collect();
    owner_ids.sort_unstable();
    owner_ids.dedup();
    let media = load_product_media_batch(conn, &owner_ids).await?;
    Ok(picks
        .into_iter()
        .filter_map(|(product_id, owner, source)| {
            media.get(&owner).map(|media| {
                (
                    product_id,
                    ResolvedPhotos {
                        source,
                        media: media.clone(),
                    },
                )
            })
        })
        .collect())
}

/// Refresh the search documents whose photo can come from `product_id`: the product itself, its
/// parent, and the variants of the same family that are listed on their own.
pub(crate) async fn enqueue_photo_search_jobs_tx(
    conn: &mut PgConnection,
    product_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        SELECT 'default', $1, jsonb_build_object('product_id', p.id), 5
        FROM products changed
        JOIN products p
          ON p.id = changed.id
          OR p.id = changed.parent_id
          OR ((p.parent_id = changed.id OR p.parent_id = changed.parent_id)
              AND p.visibility <> 'not_visible')
        WHERE changed.id = $2 AND p.status = 'active'
        ORDER BY p.id
        "#,
        JOB_TYPE_SEARCH_UPSERT_PRODUCT,
        product_id,
    )
    .execute(conn)
    .await
    .map_err(db_err)?;
    Ok(())
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "product photo database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}
