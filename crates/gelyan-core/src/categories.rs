//! Hierarchical `ltree` category tree service (`categories`, `category_translations`,
//! `stores.root_category_id`) with automatic `route_aliases` 301 redirect generation
//! on both slug renames and category moves (including all descendants).

use std::collections::{BTreeMap, HashMap};

use gelyan_ext::MediaStorage;
use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::media::{
    EncodedMediaSet, MediaCleanup, MediaEncodingOptions, REPLACED_IMAGE_CLEANUP_DELAY_MINUTES,
    StoredImageView, delete_blobs, media_storage_keys, process_uploaded_image_set_off_runtime,
    store_media_set,
};
use crate::pricing::{JOB_TYPE_SEARCH_UPSERT_PRODUCT, enqueue_search_product_job_tx};
use crate::routing::{delete_entity_routes_tx, is_valid_slug, sync_canonical_route_alias_tx};

/// Flat or nested node in the Admin category tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryTreeNode {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    /// Full 32-hex UUID `ltree` path (e.g. `c_<uuid>.c_<uuid>`).
    pub ltree_path: String,
    pub depth: i32,
    pub position: i32,
    pub is_active: bool,
    pub include_in_menu: bool,
    pub is_store_root: bool,
    pub name: String,
    pub slug: String,
    pub canonical_path: Option<String>,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub product_count: i64,
    /// Optional image of the category (home page tile).
    pub image: Option<StoredImageView>,
    pub children: Vec<CategoryTreeNode>,
}

/// Detailed category view returned on single-node reads and mutations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryDetailView {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub ltree_path: String,
    pub position: i32,
    pub is_active: bool,
    pub include_in_menu: bool,
    pub store_id: Uuid,
    pub name: String,
    pub slug: String,
    pub canonical_path: Option<String>,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    /// Number of automatic `301` redirects created/updated by the last rename or move.
    pub redirects_generated: usize,
}

/// Input to create a category under `parent_id` (defaults to the store's `root_category_id`).
#[derive(Debug, Clone)]
pub struct CreateCategoryInput {
    pub store_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub position: Option<i32>,
    pub is_active: bool,
    pub include_in_menu: bool,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
}

/// Partial update input for a category (dirty-only Admin form).
#[derive(Debug, Clone, Default)]
pub struct UpdateCategoryInput {
    pub store_id: Uuid,
    pub position: Option<i32>,
    pub is_active: Option<bool>,
    pub include_in_menu: Option<bool>,
    pub name: Option<String>,
    pub slug: Option<String>,
    pub description: Option<Option<String>>,
    pub meta_title: Option<Option<String>>,
    pub meta_description: Option<Option<String>>,
}

/// Input to move a category to a new parent and/or sibling position (e.g. CDK drag & drop).
#[derive(Debug, Clone)]
pub struct MoveCategoryInput {
    pub store_id: Uuid,
    pub new_parent_id: Uuid,
    pub new_position: i32,
}

/// Response returned by `GET /api/admin/v1/categories/tree`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryTreeResponse {
    pub store_id: Uuid,
    pub root_category_id: Option<Uuid>,
    pub roots: Vec<CategoryTreeNode>,
}

/// Fetch the full hierarchical category tree for a store (rooted at `stores.root_category_id`
/// if configured, or all top-level categories otherwise).
pub async fn get_category_tree(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<CategoryTreeResponse, GelyanError> {
    load_category_tree(pool, store_id, false).await
}

/// Fetch all category branches with the target store's translations and current root marker.
pub async fn get_full_category_tree(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<CategoryTreeResponse, GelyanError> {
    load_category_tree(pool, store_id, true).await
}

async fn load_category_tree(
    pool: &PgPool,
    store_id: Uuid,
    include_all: bool,
) -> Result<CategoryTreeResponse, GelyanError> {
    let store = sqlx::query!(
        "SELECT id, root_category_id FROM stores WHERE id = $1",
        store_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("store {store_id}"),
    })?;

    let rows = sqlx::query!(
        r#"
        SELECT
            c.id,
            c.parent_id,
            c.path::text AS "ltree_path!",
            nlevel(c.path) AS "depth!",
            c.position,
            c.is_active,
            c.include_in_menu,
            COALESCE(ct.name, '') AS "name!",
            COALESCE(ct.slug, '') AS "slug!",
            ct.description,
            ct.meta_title,
            ct.meta_description,
            ra.path AS "canonical_path?",
            (SELECT COUNT(*) FROM product_categories pc WHERE pc.category_id = c.id) AS "product_count!",
            cm.storage_key AS "image_key?",
            cm.width AS "image_width?",
            cm.height AS "image_height?",
            cm.variants AS "image_variants?"
        FROM categories c
        LEFT JOIN category_media cm ON cm.category_id = c.id
        LEFT JOIN category_translations ct
          ON ct.category_id = c.id AND ct.store_id = $1
        LEFT JOIN route_aliases ra
          ON ra.store_id = $1
         AND ra.target_type = 'category'
         AND ra.target_id = c.id
         AND ra.http_status = 200
        ORDER BY nlevel(c.path) ASC, c.position ASC, c.created_at ASC
        "#,
        store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut nodes_by_id: HashMap<Uuid, CategoryTreeNode> = HashMap::with_capacity(rows.len());
    let mut children_map: HashMap<Option<Uuid>, Vec<Uuid>> = HashMap::new();

    for r in rows {
        let is_store_root = store.root_category_id == Some(r.id);
        let id = r.id;
        let parent_id = r.parent_id;
        nodes_by_id.insert(
            id,
            CategoryTreeNode {
                id,
                parent_id,
                ltree_path: r.ltree_path,
                depth: r.depth,
                position: r.position,
                is_active: r.is_active,
                include_in_menu: r.include_in_menu,
                is_store_root,
                name: r.name,
                slug: r.slug,
                canonical_path: r.canonical_path,
                description: r.description,
                meta_title: r.meta_title,
                meta_description: r.meta_description,
                product_count: r.product_count,
                image: match (r.image_key, r.image_width, r.image_height, r.image_variants) {
                    (Some(key), Some(width), Some(height), Some(variants)) => {
                        Some(StoredImageView::new(&key, width, height, &variants))
                    }
                    _ => None,
                },
                children: Vec::new(),
            },
        );
        children_map.entry(parent_id).or_default().push(id);
    }

    fn build_subtree(
        id: Uuid,
        nodes_by_id: &mut HashMap<Uuid, CategoryTreeNode>,
        children_map: &HashMap<Option<Uuid>, Vec<Uuid>>,
    ) -> Option<CategoryTreeNode> {
        let mut node = nodes_by_id.remove(&id)?;
        if let Some(child_ids) = children_map.get(&Some(id)) {
            for &child_id in child_ids {
                if let Some(child) = build_subtree(child_id, nodes_by_id, children_map) {
                    node.children.push(child);
                }
            }
        }
        Some(node)
    }

    let roots = if let Some(root_id) = store.root_category_id.filter(|_| !include_all) {
        build_subtree(root_id, &mut nodes_by_id, &children_map)
            .into_iter()
            .collect()
    } else {
        let top_ids = children_map.get(&None).cloned().unwrap_or_default();
        top_ids
            .into_iter()
            .filter_map(|id| build_subtree(id, &mut nodes_by_id, &children_map))
            .collect()
    };

    Ok(CategoryTreeResponse {
        store_id,
        root_category_id: store.root_category_id,
        roots,
    })
}

/// Create a new category node, compute its full 32-hex UUID `ltree` path (via DB trigger),
/// insert its store translation, and register its canonical `route_aliases` `200` path.
pub async fn create_category(
    pool: &PgPool,
    input: &CreateCategoryInput,
) -> Result<CategoryDetailView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    let out = create_category_tx(&mut tx, input).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(out)
}

/// [`create_category`] inside the caller's transaction (P1.4d import batches).
pub(crate) async fn create_category_tx(
    tx: &mut Transaction<'_, Postgres>,
    input: &CreateCategoryInput,
) -> Result<CategoryDetailView, GelyanError> {
    let name = input.name.trim();
    let slug = input.slug.trim();
    let mut fields = BTreeMap::new();
    if name.is_empty() {
        fields.insert("name".to_owned(), vec!["must not be empty".to_owned()]);
    }
    if !is_valid_slug(slug) {
        fields.insert(
            "slug".to_owned(),
            vec!["must be lowercase kebab-case [a-z0-9-]".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid category payload".to_owned(),
            fields,
        });
    }

    let store_root: Option<Uuid> = sqlx::query_scalar!(
        "SELECT root_category_id FROM stores WHERE id = $1",
        input.store_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("store {}", input.store_id),
    })?;

    let parent_id = input.parent_id.or(store_root);

    let position = match input.position {
        Some(p) => p,
        None => {
            let max_pos: Option<i32> = sqlx::query_scalar!(
                r#"
                SELECT MAX(position)
                FROM categories
                WHERE parent_id IS NOT DISTINCT FROM $1
                "#,
                parent_id,
            )
            .fetch_one(&mut **tx)
            .await
            .map_err(db_err)?;
            max_pos.map_or(0, |m| m.saturating_add(1))
        }
    };

    // Trigger `trg_categories_compute_path` computes the real 32-hex UUID `ltree` path from NEW.id.
    let inserted = sqlx::query!(
        r#"
        INSERT INTO categories (parent_id, path, position, is_active, include_in_menu)
        VALUES ($1, 'c_placeholder'::ltree, $2, $3, $4)
        RETURNING id, parent_id, path::text AS "ltree_path!", position, is_active, include_in_menu, created_at, updated_at
        "#,
        parent_id,
        position,
        input.is_active,
        input.include_in_menu,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(map_category_db_err)?;

    sqlx::query!(
        r#"
        INSERT INTO category_translations (
            category_id, store_id, name, slug, description, meta_title, meta_description
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
        inserted.id,
        input.store_id,
        name,
        slug,
        input.description.as_deref().map(str::trim),
        input.meta_title.as_deref().map(str::trim),
        input.meta_description.as_deref().map(str::trim),
    )
    .execute(&mut **tx)
    .await
    .map_err(|err| map_category_slug_conflict(err, slug))?;

    let _ = sync_subtree_route_aliases_tx(tx, inserted.id).await?;
    let canonical_path = get_canonical_category_path_tx(tx, input.store_id, inserted.id).await?;

    Ok(CategoryDetailView {
        id: inserted.id,
        parent_id: inserted.parent_id,
        ltree_path: inserted.ltree_path,
        position: inserted.position,
        is_active: inserted.is_active,
        include_in_menu: inserted.include_in_menu,
        store_id: input.store_id,
        name: name.to_owned(),
        slug: slug.to_owned(),
        canonical_path,
        description: input.description.as_deref().map(|s| s.trim().to_owned()),
        meta_title: input.meta_title.as_deref().map(|s| s.trim().to_owned()),
        meta_description: input
            .meta_description
            .as_deref()
            .map(|s| s.trim().to_owned()),
        created_at: inserted.created_at,
        updated_at: inserted.updated_at,
        redirects_generated: 0,
    })
}

/// Update category attributes and store translation.
///
/// When `slug` changes, automatically updates canonical URLs and creates `301` redirects
/// (`is_system_managed = TRUE`) in `route_aliases` for this category **and all its descendants**.
pub async fn update_category(
    pool: &PgPool,
    category_id: Uuid,
    input: &UpdateCategoryInput,
) -> Result<CategoryDetailView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    let view = update_category_tx(&mut tx, category_id, input).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(view)
}

/// [`update_category`] inside the caller's transaction (P1.4d import: the name of a created
/// category in the other stores of the channel).
pub(crate) async fn update_category_tx(
    tx: &mut Transaction<'_, Postgres>,
    category_id: Uuid,
    input: &UpdateCategoryInput,
) -> Result<CategoryDetailView, GelyanError> {
    let mut fields = BTreeMap::new();
    if let Some(ref n) = input.name
        && n.trim().is_empty()
    {
        fields.insert("name".to_owned(), vec!["must not be empty".to_owned()]);
    }
    if let Some(ref s) = input.slug
        && !is_valid_slug(s.trim())
    {
        fields.insert(
            "slug".to_owned(),
            vec!["must be lowercase kebab-case [a-z0-9-]".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid category update".to_owned(),
            fields,
        });
    }

    let cat = sqlx::query!(
        r#"
        SELECT id, parent_id, path::text AS "ltree_path!", position, is_active, include_in_menu, created_at, updated_at
        FROM categories
        WHERE id = $1
        FOR UPDATE
        "#,
        category_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("category {category_id}"),
    })?;

    let new_position = input.position.unwrap_or(cat.position);
    let new_is_active = input.is_active.unwrap_or(cat.is_active);
    let new_include_in_menu = input.include_in_menu.unwrap_or(cat.include_in_menu);

    let updated_cat = sqlx::query!(
        r#"
        UPDATE categories
        SET position = $2,
            is_active = $3,
            include_in_menu = $4,
            updated_at = now()
        WHERE id = $1
        RETURNING updated_at
        "#,
        category_id,
        new_position,
        new_is_active,
        new_include_in_menu,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;

    let existing_tr = sqlx::query!(
        r#"
        SELECT name, slug, description, meta_title, meta_description
        FROM category_translations
        WHERE category_id = $1 AND store_id = $2
        "#,
        category_id,
        input.store_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let (old_name, old_slug, old_desc, old_meta_title, old_meta_desc) = match existing_tr {
        Some(t) => (
            t.name,
            t.slug,
            t.description,
            t.meta_title,
            t.meta_description,
        ),
        None => (String::new(), String::new(), None, None, None),
    };

    let new_name = input
        .name
        .as_deref()
        .map(str::trim)
        .unwrap_or(&old_name)
        .to_owned();
    let new_slug = input
        .slug
        .as_deref()
        .map(str::trim)
        .unwrap_or(&old_slug)
        .to_owned();
    let new_desc = match &input.description {
        Some(opt) => opt.as_deref().map(|s| s.trim().to_owned()),
        None => old_desc,
    };
    let new_meta_title = match &input.meta_title {
        Some(opt) => opt.as_deref().map(|s| s.trim().to_owned()),
        None => old_meta_title,
    };
    let new_meta_desc = match &input.meta_description {
        Some(opt) => opt.as_deref().map(|s| s.trim().to_owned()),
        None => old_meta_desc,
    };

    if new_name.is_empty() || !is_valid_slug(&new_slug) {
        let mut f = BTreeMap::new();
        if new_name.is_empty() {
            f.insert("name".to_owned(), vec!["must not be empty".to_owned()]);
        }
        if !is_valid_slug(&new_slug) {
            f.insert(
                "slug".to_owned(),
                vec!["must be lowercase kebab-case [a-z0-9-]".to_owned()],
            );
        }
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "category translation requires valid name and slug".to_owned(),
            fields: f,
        });
    }

    sqlx::query!(
        r#"
        INSERT INTO category_translations (
            category_id, store_id, name, slug, description, meta_title, meta_description
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        ON CONFLICT (category_id, store_id) DO UPDATE
        SET name = EXCLUDED.name,
            slug = EXCLUDED.slug,
            description = EXCLUDED.description,
            meta_title = EXCLUDED.meta_title,
            meta_description = EXCLUDED.meta_description
        "#,
        category_id,
        input.store_id,
        new_name,
        new_slug,
        new_desc,
        new_meta_title,
        new_meta_desc,
    )
    .execute(&mut **tx)
    .await
    .map_err(|err| map_category_slug_conflict(err, &new_slug))?;

    let redirects_generated = if new_slug != old_slug {
        sync_subtree_route_aliases_tx(tx, category_id).await?
    } else {
        0
    };

    if new_name != old_name || new_slug != old_slug || new_is_active != cat.is_active {
        enqueue_search_reindex_for_category_subtree_tx(tx, category_id).await?;
    }

    let canonical_path = get_canonical_category_path_tx(tx, input.store_id, category_id).await?;

    Ok(CategoryDetailView {
        id: cat.id,
        parent_id: cat.parent_id,
        ltree_path: cat.ltree_path,
        position: new_position,
        is_active: new_is_active,
        include_in_menu: new_include_in_menu,
        store_id: input.store_id,
        name: new_name,
        slug: new_slug,
        canonical_path,
        description: new_desc,
        meta_title: new_meta_title,
        meta_description: new_meta_desc,
        created_at: cat.created_at,
        updated_at: updated_cat.updated_at,
        redirects_generated,
    })
}

/// Move a category under `new_parent_id` at `new_position`.
///
/// Relying on PostgreSQL triggers (`a_lock_tree` advisory lock, `trg_categories_compute_path`
/// cycle guard, and `trg_categories_propagate_parent` recursive `ltree` path rebase +
/// `category_translations.parent_category_id` sync):
/// - Rejects moving a store's root category or moving under its own descendant (cycle).
/// - Reindexes sibling positions cleanly.
/// - Recomputes canonical URLs and emits automatic `301` redirects (`is_system_managed = TRUE`)
///   for the moved category **and every descendant**.
pub async fn move_category(
    pool: &PgPool,
    category_id: Uuid,
    input: &MoveCategoryInput,
) -> Result<CategoryDetailView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;

    let is_root: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM stores WHERE root_category_id = $1) AS "exists!""#,
        category_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    if is_root {
        return Err(GelyanError::Conflict {
            code: "cannot_move_root_category".to_owned(),
            message: "cannot move a store's root category".to_owned(),
        });
    }

    // The destination parent must exist AND belong to this store's category tree; otherwise the
    // subtree would silently vanish from the storefront while its old canonical aliases stayed live.
    let parent_in_store = sqlx::query!(
        r#"
        SELECT
            (rc.id IS NULL OR p.path <@ rc.path) AS "inside_store_tree!"
        FROM categories p
        JOIN stores s ON s.id = $2
        LEFT JOIN categories rc ON rc.id = s.root_category_id
        WHERE p.id = $1
        "#,
        input.new_parent_id,
        input.store_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;
    match parent_in_store {
        None => {
            let mut fields = BTreeMap::new();
            fields.insert(
                "new_parent_id".to_owned(),
                vec!["unknown parent category or store".to_owned()],
            );
            return Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "destination parent category (or store) does not exist".to_owned(),
                fields,
            });
        }
        Some(row) if !row.inside_store_tree => {
            let mut fields = BTreeMap::new();
            fields.insert(
                "new_parent_id".to_owned(),
                vec!["must be the store root category or one of its descendants".to_owned()],
            );
            return Err(GelyanError::Validation {
                code: "category_outside_store_tree".to_owned(),
                message: "destination parent is not part of this store's category tree".to_owned(),
                fields,
            });
        }
        Some(_) => {}
    }

    // Updating `parent_id` fires `a_lock_tree` + cycle check + recursive `path` rebase + translation parent sync!
    let updated = sqlx::query!(
        r#"
        UPDATE categories
        SET parent_id = $2,
            position = $3,
            updated_at = now()
        WHERE id = $1
        RETURNING id, parent_id, path::text AS "ltree_path!", position, is_active, include_in_menu, created_at, updated_at
        "#,
        category_id,
        input.new_parent_id,
        input.new_position.max(0),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_category_db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("category {category_id}"),
    })?;

    // Reindex siblings deterministically around `new_position`.
    let sibling_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM categories
        WHERE parent_id = $1 AND id <> $2
        ORDER BY position ASC, created_at ASC
        "#,
        input.new_parent_id,
        category_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let insert_idx = usize::try_from(input.new_position.max(0))
        .unwrap_or(sibling_ids.len())
        .min(sibling_ids.len());
    let mut ordered = sibling_ids;
    ordered.insert(insert_idx, category_id);
    for (idx, sid) in ordered.into_iter().enumerate() {
        sqlx::query!(
            "UPDATE categories SET position = $2 WHERE id = $1",
            sid,
            idx as i32,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    // Recompute canonical URLs & emit 301 redirects for moved category + ALL descendants!
    let redirects_generated = sync_subtree_route_aliases_tx(&mut tx, category_id).await?;
    enqueue_search_reindex_for_category_subtree_tx(&mut tx, category_id).await?;

    let tr = sqlx::query!(
        r#"
        SELECT name, slug, description, meta_title, meta_description
        FROM category_translations
        WHERE category_id = $1 AND store_id = $2
        "#,
        category_id,
        input.store_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let canonical_path =
        get_canonical_category_path_tx(&mut tx, input.store_id, category_id).await?;
    tx.commit().await.map_err(db_err)?;

    Ok(CategoryDetailView {
        id: updated.id,
        parent_id: updated.parent_id,
        ltree_path: updated.ltree_path,
        position: insert_idx as i32,
        is_active: updated.is_active,
        include_in_menu: updated.include_in_menu,
        store_id: input.store_id,
        name: tr.as_ref().map(|t| t.name.clone()).unwrap_or_default(),
        slug: tr.as_ref().map(|t| t.slug.clone()).unwrap_or_default(),
        canonical_path,
        description: tr.as_ref().and_then(|t| t.description.clone()),
        meta_title: tr.as_ref().and_then(|t| t.meta_title.clone()),
        meta_description: tr.as_ref().and_then(|t| t.meta_description.clone()),
        created_at: updated.created_at,
        updated_at: updated.updated_at,
        redirects_generated,
    })
}

/// Delete a leaf category (blocked if it has child categories or is assigned as a store root).
pub async fn delete_category(pool: &PgPool, category_id: Uuid) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;

    let is_root: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM stores WHERE root_category_id = $1) AS "exists!""#,
        category_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if is_root {
        return Err(GelyanError::Conflict {
            code: "cannot_delete_root_category".to_owned(),
            message: "cannot delete a store's root category".to_owned(),
        });
    }

    let has_children: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM categories WHERE parent_id = $1) AS "exists!""#,
        category_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if has_children {
        return Err(GelyanError::Conflict {
            code: "category_has_children".to_owned(),
            message: "cannot delete a category that still has child categories".to_owned(),
        });
    }

    // Products linked to this category must drop it from their search documents
    // (`product_categories` rows are removed by `ON DELETE CASCADE`).
    let linked_active_products: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT pc.product_id
        FROM product_categories pc
        JOIN products p ON p.id = pc.product_id
        WHERE pc.category_id = $1
          AND p.status = 'active'
        "#,
        category_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    delete_entity_routes_tx(&mut tx, "category", category_id).await?;
    remove_category_image_tx(&mut tx, category_id).await?;

    let deleted = sqlx::query!("DELETE FROM categories WHERE id = $1", category_id)
        .execute(&mut *tx)
        .await
        .map_err(map_category_db_err)?
        .rows_affected();

    if deleted == 0 {
        return Err(GelyanError::NotFound {
            resource: format!("category {category_id}"),
        });
    }

    for product_id in linked_active_products {
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    tx.commit().await.map_err(db_err)?;
    Ok(())
}

/// Upload or replace the image of a category (`category_media`). The previous image stays readable
/// for a few minutes: public pages cached with its URL still show it.
pub async fn upload_category_image(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    category_id: Uuid,
    raw_bytes: Vec<u8>,
) -> Result<StoredImageView, GelyanError> {
    let exists: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM categories WHERE id = $1) AS "exists!""#,
        category_id,
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    if !exists {
        return Err(category_not_found(category_id));
    }
    let encoded =
        process_uploaded_image_set_off_runtime(raw_bytes, MediaEncodingOptions::default()).await?;
    store_category_image(pool, storage, category_id, encoded).await
}

/// Second half of [`upload_category_image`], for an image that is already encoded.
pub(crate) async fn store_category_image(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    category_id: Uuid,
    encoded: EncodedMediaSet,
) -> Result<StoredImageView, GelyanError> {
    let storage_key = format!(
        "categories/{category_id}/{}.{}",
        Uuid::now_v7(),
        encoded.main.extension
    );
    let stored = store_media_set(storage, &storage_key, encoded).await?;
    let saved: Result<(), GelyanError> = async {
        let mut tx = pool.begin().await.map_err(db_err)?;
        // The category row serializes two uploads: the replaced image is always cleaned up.
        sqlx::query_scalar!(
            "SELECT id FROM categories WHERE id = $1 FOR NO KEY UPDATE",
            category_id
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| category_not_found(category_id))?;
        remove_category_image_tx(&mut tx, category_id).await?;
        sqlx::query!(
            r#"
            INSERT INTO category_media (category_id, storage_key, mime_type, width, height, variants)
            VALUES ($1, $2, $3, $4, $5, $6)
            "#,
            category_id,
            storage_key,
            stored.mime_type,
            stored.width,
            stored.height,
            stored.variants_json,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)
    }
    .await;
    if let Err(err) = saved {
        delete_blobs(storage, &stored.written_keys).await;
        return Err(err);
    }
    Ok(StoredImageView::new(
        &storage_key,
        stored.width,
        stored.height,
        &stored.variants_json,
    ))
}

/// Remove the image of a category. Removing an absent image is a `404`.
pub async fn delete_category_image(pool: &PgPool, category_id: Uuid) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    if !remove_category_image_tx(&mut tx, category_id).await? {
        return Err(GelyanError::NotFound {
            resource: format!("image of category {category_id}"),
        });
    }
    tx.commit().await.map_err(db_err)
}

/// Delete the `category_media` row and schedule the removal of its blobs after commit.
async fn remove_category_image_tx(
    tx: &mut Transaction<'_, Postgres>,
    category_id: Uuid,
) -> Result<bool, GelyanError> {
    let Some(old) = sqlx::query!(
        "DELETE FROM category_media WHERE category_id = $1 RETURNING storage_key, variants",
        category_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    else {
        return Ok(false);
    };
    MediaCleanup {
        keys: media_storage_keys(&old.storage_key, &old.variants),
        primary: old.storage_key,
    }
    .enqueue(&mut **tx, REPLACED_IMAGE_CLEANUP_DELAY_MINUTES)
    .await?;
    Ok(true)
}

fn category_not_found(category_id: Uuid) -> GelyanError {
    GelyanError::NotFound {
        resource: format!("category {category_id}"),
    }
}

/// Assign `stores.root_category_id` to an existing category (admin/super_admin only).
pub async fn set_store_root_category(
    pool: &PgPool,
    store_id: Uuid,
    root_category_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;

    let cat_exists: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM categories WHERE id = $1) AS "exists!""#,
        root_category_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if !cat_exists {
        return Err(GelyanError::NotFound {
            resource: format!("category {root_category_id}"),
        });
    }

    let updated = sqlx::query!(
        "UPDATE stores SET root_category_id = $2, updated_at = now() WHERE id = $1",
        store_id,
        root_category_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?
    .rows_affected();

    if updated == 0 {
        return Err(GelyanError::NotFound {
            resource: format!("store {store_id}"),
        });
    }

    let _ = sync_subtree_route_aliases_tx(&mut tx, root_category_id).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(())
}

/// Recompute canonical `route_aliases` paths and generate `301` redirects for `subtree_root_id`
/// and every descendant category across all stores that have translations for them.
pub(crate) async fn sync_subtree_route_aliases_tx(
    tx: &mut Transaction<'_, Postgres>,
    subtree_root_id: Uuid,
) -> Result<usize, GelyanError> {
    let root_path: Option<String> = sqlx::query_scalar!(
        r#"SELECT path::text FROM categories WHERE id = $1"#,
        subtree_root_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?
    .flatten();

    let Some(subtree_ltree) = root_path else {
        return Ok(0);
    };

    // Fetch all categories in the subtree ordered shallowest-first.
    let subtree_nodes = sqlx::query!(
        r#"
        SELECT id, path::text AS "ltree_path!"
        FROM categories
        WHERE path <@ text2ltree($1)
        ORDER BY nlevel(path) ASC, position ASC, id ASC
        "#,
        subtree_ltree,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let stores = sqlx::query!(
        r#"
        SELECT s.id, s.root_category_id, rc.path::text AS "root_ltree?"
        FROM stores s
        LEFT JOIN categories rc ON rc.id = s.root_category_id
        "#
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut redirects_generated = 0_usize;

    for store in stores {
        // Load all (category_id -> slug) for this store in one query.
        let tr_rows = sqlx::query!(
            "SELECT category_id, slug FROM category_translations WHERE store_id = $1",
            store.id,
        )
        .fetch_all(&mut **tx)
        .await
        .map_err(db_err)?;
        let slug_by_cat: HashMap<Uuid, String> = tr_rows
            .into_iter()
            .map(|r| (r.category_id, r.slug))
            .collect();

        let root_prefix_labels: Vec<&str> = store
            .root_ltree
            .as_deref()
            .map(|p| p.split('.').collect())
            .unwrap_or_default();

        for node in &subtree_nodes {
            // Skip the store root itself (it has no storefront category alias).
            if store.root_category_id == Some(node.id) {
                continue;
            }
            if !slug_by_cat.contains_key(&node.id) {
                continue;
            }

            let labels: Vec<&str> = node.ltree_path.split('.').collect();
            let relative_labels = if root_prefix_labels.is_empty() {
                &labels[..]
            } else if labels.len() > root_prefix_labels.len()
                && labels[..root_prefix_labels.len()] == root_prefix_labels[..]
            {
                &labels[root_prefix_labels.len()..]
            } else {
                // Not part of this store's category tree: never publish an alias here.
                continue;
            };

            let mut segments = Vec::with_capacity(relative_labels.len());
            let mut complete = true;
            for label in relative_labels {
                let Some(cat_uuid) = parse_ltree_label_uuid(label) else {
                    complete = false;
                    break;
                };
                if let Some(slug) = slug_by_cat.get(&cat_uuid) {
                    segments.push(slug.as_str());
                } else {
                    complete = false;
                    break;
                }
            }
            if !complete || segments.is_empty() {
                continue;
            }

            let canonical_path = segments.join("/");
            if sync_canonical_route_alias_tx(tx, store.id, "category", node.id, &canonical_path)
                .await?
                .is_some()
            {
                redirects_generated += 1;
            }
        }
    }

    Ok(redirects_generated)
}

async fn get_canonical_category_path_tx(
    tx: &mut Transaction<'_, Postgres>,
    store_id: Uuid,
    category_id: Uuid,
) -> Result<Option<String>, GelyanError> {
    sqlx::query_scalar!(
        r#"
        SELECT path
        FROM route_aliases
        WHERE store_id = $1
          AND target_type = 'category'
          AND target_id = $2
          AND http_status = 200
        "#,
        store_id,
        category_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)
}

async fn enqueue_search_reindex_for_category_subtree_tx(
    tx: &mut Transaction<'_, Postgres>,
    category_id: Uuid,
) -> Result<(), GelyanError> {
    let product_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT DISTINCT pc.product_id
        FROM product_categories pc
        JOIN categories c ON c.id = pc.category_id
        JOIN categories root ON root.id = $1
        JOIN products p ON p.id = pc.product_id
        WHERE c.path <@ root.path
          AND p.status = 'active'
        "#,
        category_id,
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    for pid in product_ids {
        enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, pid).await?;
    }
    Ok(())
}

/// Parse a `c_<32hex>` `ltree` label back into a [`Uuid`].
#[must_use]
pub fn parse_ltree_label_uuid(label: &str) -> Option<Uuid> {
    let hex = label.strip_prefix("c_")?;
    if hex.len() != 32 {
        return None;
    }
    Uuid::parse_str(hex).ok()
}

fn map_category_slug_conflict(err: sqlx::Error, slug: &str) -> GelyanError {
    if let sqlx::Error::Database(ref db_info) = err
        && db_info.code().as_deref() == Some("23505")
    {
        return GelyanError::Conflict {
            code: "category_slug_conflict".to_owned(),
            message: format!("a sibling category with slug '{slug}' already exists in this store"),
        };
    }
    map_category_db_err(err)
}

fn map_category_db_err(err: sqlx::Error) -> GelyanError {
    if let sqlx::Error::Database(ref db_info) = err {
        let code_owned = db_info.code();
        let code = code_owned.as_deref();
        let msg = db_info.message();
        if code == Some("23505") {
            return GelyanError::Conflict {
                code: "category_slug_conflict".to_owned(),
                message: "a sibling category already uses this slug in the destination parent"
                    .to_owned(),
            };
        }
        if code == Some("P0001") && (msg.contains("cycle") || msg.contains("own parent")) {
            return GelyanError::Conflict {
                code: "category_cycle_detected".to_owned(),
                message: "cannot move a category under itself or one of its descendants".to_owned(),
            };
        }
        if code == Some("23503") {
            return GelyanError::Conflict {
                code: "category_constraint_violation".to_owned(),
                message: "category is referenced by child categories or a store root".to_owned(),
            };
        }
    }
    db_err(err)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "categories database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_32_hex_ltree_label_uuid() {
        let id = Uuid::now_v7();
        let label = format!("c_{}", id.simple());
        assert_eq!(parse_ltree_label_uuid(&label), Some(id));
        assert_eq!(parse_ltree_label_uuid("invalid"), None);
    }
}
