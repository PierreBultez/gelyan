//! Current state of the products of one batch, read before planning so the import writes only
//! what changes (§1.3: "Importing the same files twice changes nothing the second time").

use std::collections::{BTreeMap, BTreeSet, HashMap};

use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use sqlx::PgConnection;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::invoicing::db_err;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingTranslation {
    pub name: String,
    pub slug: String,
    pub short_description: Option<String>,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub attributes_i18n: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExistingInventory {
    pub quantity: Decimal,
    pub reserved_qty: Decimal,
    pub manage_stock: bool,
    pub allow_backorder: bool,
    pub low_stock_threshold: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingPrice {
    pub channel_id: Uuid,
    pub currency: String,
    pub tax_included: bool,
    pub price: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingPromotion {
    pub id: Uuid,
    pub channel_id: Uuid,
    pub price: Decimal,
    pub tax_included: bool,
    pub valid_from: OffsetDateTime,
    pub valid_to: Option<OffsetDateTime>,
}

#[derive(Debug, Clone)]
pub struct ExistingProduct {
    pub id: Uuid,
    pub sku: String,
    pub product_type: String,
    pub status: String,
    pub parent_id: Option<Uuid>,
    pub attribute_set_id: Uuid,
    pub tax_class_id: Uuid,
    pub visibility: String,
    pub weight_grams: Option<i32>,
    pub attributes: serde_json::Value,
    pub channels: BTreeMap<Uuid, bool>,
    pub translations: BTreeMap<Uuid, ExistingTranslation>,
    pub category_ids: BTreeSet<Uuid>,
    pub inventory: Option<ExistingInventory>,
    /// Base price covering now (no customer group, quantity 1), per channel.
    pub prices: BTreeMap<Uuid, ExistingPrice>,
    /// Running or future promotions without customer group.
    pub promotions: Vec<ExistingPromotion>,
    pub media_sha256: BTreeSet<Vec<u8>>,
    /// Imported media by source digest: id, role and alt texts.
    pub media_by_sha: HashMap<Vec<u8>, (Uuid, String, serde_json::Value)>,
    pub has_main_image: bool,
    pub variant_children: BTreeSet<Uuid>,
    pub axis_attribute_ids: Vec<Uuid>,
}

/// Load the products whose SKU is in `skus` (exact, case-sensitive).
pub async fn load_existing(
    conn: &mut PgConnection,
    skus: &[String],
) -> Result<HashMap<String, ExistingProduct>, GelyanError> {
    let mut out: HashMap<String, ExistingProduct> = HashMap::new();
    if skus.is_empty() {
        return Ok(out);
    }
    let rows = sqlx::query!(
        r#"
        SELECT id, sku, product_type, status, parent_id, attribute_set_id, tax_class_id,
               visibility, weight_grams, attributes
        FROM products
        WHERE sku = ANY($1::text[])
        "#,
        skus,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    if rows.is_empty() {
        return Ok(out);
    }
    let mut by_id: HashMap<Uuid, String> = HashMap::new();
    for r in rows {
        by_id.insert(r.id, r.sku.clone());
        out.insert(
            r.sku.clone(),
            ExistingProduct {
                id: r.id,
                sku: r.sku,
                product_type: r.product_type,
                status: r.status,
                parent_id: r.parent_id,
                attribute_set_id: r.attribute_set_id,
                tax_class_id: r.tax_class_id,
                visibility: r.visibility,
                weight_grams: r.weight_grams,
                attributes: r.attributes,
                channels: BTreeMap::new(),
                translations: BTreeMap::new(),
                category_ids: BTreeSet::new(),
                inventory: None,
                prices: BTreeMap::new(),
                promotions: Vec::new(),
                media_sha256: BTreeSet::new(),
                media_by_sha: HashMap::new(),
                has_main_image: false,
                variant_children: BTreeSet::new(),
                axis_attribute_ids: Vec::new(),
            },
        );
    }
    let ids: Vec<Uuid> = by_id.keys().copied().collect();
    let sku_of = |id: &Uuid| by_id.get(id).cloned();

    for r in sqlx::query!(
        "SELECT product_id, channel_id, is_enabled FROM product_channels WHERE product_id = ANY($1)",
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?
    {
        if let Some(p) = sku_of(&r.product_id).and_then(|s| out.get_mut(&s)) {
            p.channels.insert(r.channel_id, r.is_enabled);
        }
    }

    for r in sqlx::query!(
        r#"
        SELECT product_id, store_id, name, slug, short_description, description,
               meta_title, meta_description, attributes_i18n
        FROM product_translations
        WHERE product_id = ANY($1)
        "#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?
    {
        if let Some(p) = sku_of(&r.product_id).and_then(|s| out.get_mut(&s)) {
            p.translations.insert(
                r.store_id,
                ExistingTranslation {
                    name: r.name,
                    slug: r.slug,
                    short_description: r.short_description,
                    description: r.description,
                    meta_title: r.meta_title,
                    meta_description: r.meta_description,
                    attributes_i18n: r.attributes_i18n,
                },
            );
        }
    }

    for r in sqlx::query!(
        "SELECT product_id, category_id FROM product_categories WHERE product_id = ANY($1)",
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?
    {
        if let Some(p) = sku_of(&r.product_id).and_then(|s| out.get_mut(&s)) {
            p.category_ids.insert(r.category_id);
        }
    }

    for r in sqlx::query!(
        r#"
        SELECT product_id, quantity, reserved_qty, manage_stock, allow_backorder, low_stock_threshold
        FROM inventory_items
        WHERE product_id = ANY($1) AND source_code = 'default'
        "#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?
    {
        if let Some(p) = sku_of(&r.product_id).and_then(|s| out.get_mut(&s)) {
            p.inventory = Some(ExistingInventory {
                quantity: r.quantity,
                reserved_qty: r.reserved_qty,
                manage_stock: r.manage_stock,
                allow_backorder: r.allow_backorder,
                low_stock_threshold: r.low_stock_threshold,
            });
        }
    }

    for r in sqlx::query!(
        r#"
        SELECT product_id, channel_id, currency_code, tax_included, price
        FROM product_prices
        WHERE product_id = ANY($1)
          AND customer_group_id IS NULL
          AND min_qty = 1
          AND valid_period @> now()
        "#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?
    {
        if let Some(p) = sku_of(&r.product_id).and_then(|s| out.get_mut(&s)) {
            p.prices.insert(
                r.channel_id,
                ExistingPrice {
                    channel_id: r.channel_id,
                    currency: r.currency_code.trim().to_owned(),
                    tax_included: r.tax_included,
                    price: r.price,
                },
            );
        }
    }

    for r in sqlx::query!(
        r#"
        SELECT id, product_id, channel_id, promotional_price, tax_included,
               lower(valid_period) AS "valid_from!",
               upper(valid_period) AS valid_to
        FROM product_promotions
        WHERE product_id = ANY($1)
          AND customer_group_id IS NULL
          AND (upper_inf(valid_period) OR upper(valid_period) > now())
        ORDER BY lower(valid_period)
        "#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?
    {
        if let Some(p) = sku_of(&r.product_id).and_then(|s| out.get_mut(&s)) {
            p.promotions.push(ExistingPromotion {
                id: r.id,
                channel_id: r.channel_id,
                price: r.promotional_price,
                tax_included: r.tax_included,
                valid_from: r.valid_from,
                valid_to: r.valid_to,
            });
        }
    }

    for r in sqlx::query!(
        "SELECT id, product_id, role, alt_i18n, source_sha256 FROM product_media WHERE product_id = ANY($1)",
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?
    {
        if let Some(p) = sku_of(&r.product_id).and_then(|s| out.get_mut(&s)) {
            if r.role == "main" {
                p.has_main_image = true;
            }
            if let Some(sha) = r.source_sha256 {
                p.media_by_sha
                    .insert(sha.clone(), (r.id, r.role.clone(), r.alt_i18n.clone()));
                p.media_sha256.insert(sha);
            }
        }
    }

    for r in sqlx::query!(
        r#"SELECT id, parent_id AS "parent_id!" FROM products WHERE parent_id = ANY($1)"#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?
    {
        if let Some(p) = sku_of(&r.parent_id).and_then(|s| out.get_mut(&s)) {
            p.variant_children.insert(r.id);
        }
    }

    for r in sqlx::query!(
        "SELECT product_id, attribute_id FROM product_variant_axes WHERE product_id = ANY($1) ORDER BY position",
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?
    {
        if let Some(p) = sku_of(&r.product_id).and_then(|s| out.get_mut(&s)) {
            p.axis_attribute_ids.push(r.attribute_id);
        }
    }

    Ok(out)
}

/// Slugs already used in each store by products other than the ones being imported.
pub async fn slugs_taken(
    conn: &mut PgConnection,
    store_slugs: &[(Uuid, String)],
) -> Result<HashMap<(Uuid, String), String>, GelyanError> {
    if store_slugs.is_empty() {
        return Ok(HashMap::new());
    }
    let stores: Vec<Uuid> = store_slugs.iter().map(|(s, _)| *s).collect();
    let slugs: Vec<String> = store_slugs.iter().map(|(_, s)| s.clone()).collect();
    let rows = sqlx::query!(
        r#"
        SELECT pt.store_id, pt.slug, p.sku
        FROM product_translations pt
        JOIN products p ON p.id = pt.product_id
        JOIN unnest($1::uuid[], $2::text[]) AS w(store_id, slug)
          ON w.store_id = pt.store_id AND w.slug = pt.slug
        "#,
        &stores,
        &slugs,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    Ok(rows
        .into_iter()
        .map(|r| ((r.store_id, r.slug), r.sku))
        .collect())
}
