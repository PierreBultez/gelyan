//! « À porter avec » links between listed products (`docs/specs/demo-storefront.md` §3.4).

use std::collections::{BTreeMap, BTreeSet};

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::catalog::{
    ActiveStoreRow, CardVisibility, StorefrontProductSummary, load_photos, load_storefront_cards,
    parse_currency,
};

/// Most links a product can hold.
pub const MAX_PRODUCT_LINKS: usize = 8;
/// Links shown on the storefront product page.
pub const STOREFRONT_PRODUCT_LINKS: usize = 4;

/// One linked product, as edited in the Admin product page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminProductLinkView {
    pub product_id: Uuid,
    pub sku: String,
    pub name: String,
    pub status: String,
    pub visibility: String,
    /// The linked product was attached to a configurable since: it is no longer shown.
    pub is_variant: bool,
    pub image_url: Option<String>,
}

/// Ordered links of a product, whatever their public state.
pub async fn list_product_links(
    pool: &PgPool,
    product_id: Uuid,
) -> Result<Vec<AdminProductLinkView>, GelyanError> {
    let exists: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM products WHERE id = $1) AS "exists!""#,
        product_id,
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    if !exists {
        return Err(product_not_found(product_id));
    }
    let rows = sqlx::query!(
        r#"
        SELECT p.id, p.sku, p.status, p.visibility, p.parent_id,
               COALESCE((
                   SELECT pt.name FROM product_translations pt
                   JOIN stores s ON s.id = pt.store_id
                   WHERE pt.product_id = p.id
                   ORDER BY s.is_default DESC, s.created_at, s.id LIMIT 1
               ), p.sku) AS "name!"
        FROM product_links l
        JOIN products p ON p.id = l.linked_product_id
        WHERE l.product_id = $1 AND l.kind = 'related'
        ORDER BY l.position
        "#,
        product_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
    let photos = load_photos(pool, &ids).await?;
    Ok(rows
        .into_iter()
        .map(|row| AdminProductLinkView {
            image_url: crate::photos::card_image(&photos, row.id).0,
            product_id: row.id,
            sku: row.sku,
            name: row.name,
            status: row.status,
            visibility: row.visibility,
            is_variant: row.parent_id.is_some(),
        })
        .collect())
}

/// Replace the ordered links of a product. A variant is refused, unless it is already in the list:
/// a linked product that was attached to a configurable since must not block another edit.
pub async fn set_product_links(
    pool: &PgPool,
    product_id: Uuid,
    linked_ids: &[Uuid],
) -> Result<Vec<AdminProductLinkView>, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    set_product_links_tx(&mut tx, product_id, linked_ids).await?;
    tx.commit().await.map_err(db_err)?;
    list_product_links(pool, product_id).await
}

/// [`set_product_links`] inside the caller's transaction.
pub(crate) async fn set_product_links_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    linked_ids: &[Uuid],
) -> Result<(), GelyanError> {
    if linked_ids.len() > MAX_PRODUCT_LINKS {
        return Err(invalid_links(
            "validation_failed",
            format!("a product has at most {MAX_PRODUCT_LINKS} linked products"),
        ));
    }
    let unique: BTreeSet<Uuid> = linked_ids.iter().copied().collect();
    if unique.len() != linked_ids.len() {
        return Err(invalid_links(
            "validation_failed",
            "a product can be linked only once".to_owned(),
        ));
    }
    if unique.contains(&product_id) {
        return Err(invalid_links(
            "validation_failed",
            "a product cannot be linked to itself".to_owned(),
        ));
    }

    // Serializes two saves of the same list.
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended('product_links:' || $1::text, 0))",
        product_id.to_string(),
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    let mut wanted: Vec<Uuid> = linked_ids.to_vec();
    wanted.push(product_id);
    let parents: BTreeMap<Uuid, Option<Uuid>> = sqlx::query!(
        "SELECT id, parent_id FROM products WHERE id = ANY($1)",
        &wanted
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?
    .into_iter()
    .map(|row| (row.id, row.parent_id))
    .collect();
    if !parents.contains_key(&product_id) {
        return Err(product_not_found(product_id));
    }
    let kept: BTreeSet<Uuid> = sqlx::query_scalar!(
        "SELECT linked_product_id FROM product_links WHERE product_id = $1 AND kind = 'related'",
        product_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?
    .into_iter()
    .collect();
    if parents
        .iter()
        .any(|(id, parent)| parent.is_some() && !kept.contains(id))
    {
        return Err(invalid_links(
            "product_link_requires_listed_product",
            "a variant cannot be linked: use its parent product".to_owned(),
        ));
    }
    if parents.len() != wanted.len() {
        return Err(invalid_links(
            "validation_failed",
            "a linked product does not exist".to_owned(),
        ));
    }
    sqlx::query!(
        "DELETE FROM product_links WHERE product_id = $1 AND kind = 'related'",
        product_id
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    sqlx::query!(
        r#"
        INSERT INTO product_links (product_id, kind, linked_product_id, position)
        SELECT $1, 'related', linked.id, (linked.rank - 1)::int
        FROM unnest($2::uuid[]) WITH ORDINALITY AS linked(id, rank)
        "#,
        product_id,
        linked_ids,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Cards of the « À porter avec » section: the first four linked products that are active, visible
/// and priced in the store's channel. Sold-out products stay. A variant shows its parent's list.
pub(crate) async fn load_storefront_product_links(
    pool: &PgPool,
    store: &ActiveStoreRow,
    product_id: Uuid,
) -> Result<Vec<StorefrontProductSummary>, GelyanError> {
    let ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT l.linked_product_id
        FROM products current
        JOIN product_links l
          ON l.product_id = COALESCE(current.parent_id, current.id) AND l.kind = 'related'
        JOIN products target ON target.id = l.linked_product_id AND target.parent_id IS NULL
        WHERE current.id = $1
        ORDER BY l.position
        "#,
        product_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    // Four cards at a time: the next links are read only to replace products that are not on sale.
    let mut cards = Vec::with_capacity(STOREFRONT_PRODUCT_LINKS);
    let mut rest = ids.as_slice();
    while cards.len() < STOREFRONT_PRODUCT_LINKS && !rest.is_empty() {
        let (batch, next) = rest.split_at(rest.len().min(STOREFRONT_PRODUCT_LINKS - cards.len()));
        rest = next;
        cards.extend(
            load_storefront_cards(
                pool,
                store,
                parse_currency(&store.currency_code)?,
                u32::try_from(store.currency_minor_units).unwrap_or(2),
                batch,
                CardVisibility::Linked,
                None,
                false,
            )
            .await?,
        );
    }
    Ok(cards)
}

fn invalid_links(code: &str, message: String) -> GelyanError {
    GelyanError::Validation {
        code: code.to_owned(),
        fields: BTreeMap::from([("linked_product_ids".to_owned(), vec![message.clone()])]),
        message,
    }
}

fn product_not_found(product_id: Uuid) -> GelyanError {
    GelyanError::NotFound {
        resource: format!("product {product_id}"),
    }
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "product link database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}
