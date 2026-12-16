//! Writes one resolved product inside the batch transaction, **through the existing catalogue
//! services** (products, prices, promotions, categories, options, media), so every rule of
//! those services (slug redirects, price history, Omnibus guard, search reindex jobs, stock
//! validation) applies to imported data exactly as to Admin edits.

use std::collections::{BTreeMap, HashMap, HashSet};

use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use sqlx::{Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::context::ImportContext;
use super::images::Sha256Digest;
use super::magento::{SourceProductType, slugify};
use super::resolve::{CategoryResolution, Desired};
use crate::attributes::{CreateAttributeOptionInput, create_attribute_option_tx};
use crate::categories::{
    CreateCategoryInput, UpdateCategoryInput, create_category_tx, update_category_tx,
};
use crate::media::{
    StagedProductMedia, insert_imported_product_media_tx, update_imported_product_media_tx,
};
use crate::pricing::{
    CreateProductPriceInput, CreateProductPromotionInput, JOB_TYPE_SEARCH_UPSERT_PRODUCT,
    cap_product_promotion_tx, create_product_price_tx, create_product_promotion_tx,
    delete_product_promotion_tx, enqueue_search_product_job_tx,
};
use crate::products::{
    CreateAdminProductInput, ProductChannelInput, ProductTranslationInput, UpdateAdminProductInput,
    create_admin_product_tx, update_admin_product_tx,
};

/// Options and categories created by the current batch (not yet committed into the context).
#[derive(Debug, Default, Clone)]
pub struct BatchCreated {
    pub options: Vec<(String, String, BTreeMap<String, String>)>,
    option_keys: HashSet<(String, String)>,
    /// (parent, name in the default store of the root) → category.
    pub categories: HashMap<(Uuid, String), Uuid>,
    pub category_records: Vec<(Uuid, Uuid, BTreeMap<Uuid, String>)>,
}

impl BatchCreated {
    /// Fold what a committed SKU savepoint created into the batch.
    pub fn absorb(&mut self, other: BatchCreated) {
        for o in other.options {
            if self.option_keys.insert((o.0.clone(), o.1.clone())) {
                self.options.push(o);
            }
        }
        self.categories.extend(other.categories);
        self.category_records.extend(other.category_records);
    }

    /// Commit the batch's creations into the run context.
    pub fn commit_into(self, ctx: &mut ImportContext) {
        for (attr, code, labels) in self.options {
            ctx.add_option(&attr, code, labels);
        }
        for (id, parent, names) in self.category_records {
            ctx.add_category(id, parent, names);
        }
    }

    fn has_option(&self, attr: &str, code: &str) -> bool {
        self.option_keys
            .contains(&(attr.to_owned(), code.to_owned()))
    }
}

/// What the write did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    Created(Uuid),
    Updated(Uuid),
    Unchanged(Uuid),
}

#[derive(Debug, Default, Clone, Copy)]
pub struct WriteStats {
    pub options_created: u64,
    pub categories_created: u64,
    pub images_added: u64,
}

/// Write one product. `product_id` is the pre-assigned id of a new product (its images were
/// staged under `products/{id}/` before the transaction).
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
pub async fn write_product(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ImportContext,
    batch: &BatchCreated,
    created: &mut BatchCreated,
    desired: &Desired,
    product_id: Uuid,
    staged: &HashMap<Sha256Digest, StagedProductMedia>,
    now: OffsetDateTime,
    stats: &mut WriteStats,
) -> Result<WriteOutcome, GelyanError> {
    if !desired.has_changes() {
        return Ok(WriteOutcome::Unchanged(product_id));
    }

    // 1. Missing attribute options (§3.8), labelled in every store language.
    let languages: Vec<String> = {
        let mut l: Vec<String> = ctx.stores.values().map(|s| s.language.clone()).collect();
        l.sort();
        l.dedup();
        l
    };
    for opt in &desired.options_to_create {
        if batch.has_option(&opt.attribute_code, &opt.code)
            || created.has_option(&opt.attribute_code, &opt.code)
        {
            continue;
        }
        let Some(attr) = ctx.attributes.get(&opt.attribute_code) else {
            continue;
        };
        let labels: BTreeMap<String, String> = languages
            .iter()
            .map(|l| (l.clone(), opt.label.clone()))
            .collect();
        create_attribute_option_tx(
            tx,
            attr.id,
            &CreateAttributeOptionInput {
                code: opt.code.clone(),
                label_i18n: serde_json::to_value(&labels).unwrap_or_default(),
                swatch_type: "text".to_owned(),
                swatch_value: None,
                sort_order: i32::try_from(attr.options.len()).unwrap_or(0),
            },
        )
        .await?;
        created
            .option_keys
            .insert((opt.attribute_code.clone(), opt.code.clone()));
        created
            .options
            .push((opt.attribute_code.clone(), opt.code.clone(), labels));
        stats.options_created += 1;
    }

    // 2. Categories (§3.7)
    let mut category_ids: Option<Vec<Uuid>> = None;
    if let Some(cats) = &desired.categories {
        let mut ids = Vec::new();
        for res in cats {
            let id = ensure_category(tx, ctx, batch, created, res, stats).await?;
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        category_ids = Some(ids);
    }

    let channels: Vec<ProductChannelInput> = desired
        .channels
        .iter()
        .map(|(id, en)| ProductChannelInput {
            channel_id: *id,
            is_enabled: *en,
        })
        .collect();
    let translations: Vec<ProductTranslationInput> = desired
        .translations
        .iter()
        .map(|t| ProductTranslationInput {
            store_id: t.store_id,
            name: t.name.clone(),
            slug: t.slug.clone(),
            short_description: t.short_description.clone(),
            description: t.description.clone(),
            meta_title: t.meta_title.clone(),
            meta_description: t.meta_description.clone(),
            attributes_i18n: t.attributes_i18n.clone(),
        })
        .collect();

    // 3. Product, translations, channels, categories, stock
    let outcome = if desired.is_new() {
        let input = CreateAdminProductInput {
            sku: desired.sku.clone(),
            product_type: desired.kind.gelyan_type().map(str::to_owned),
            attribute_set_id: desired.attribute_set_id,
            tax_class_id: desired.tax_class_id,
            status: "draft".to_owned(),
            visibility: desired.visibility.clone(),
            weight_grams: desired.weight_grams,
            unit_measure: None,
            unit_quantity: None,
            rapidly_perishable: false,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: None,
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: desired.attributes.clone(),
            channels,
            translations,
            category_ids: category_ids.unwrap_or_default(),
            inventory: desired.inventory.clone(),
            initial_price: None,
        };
        let id = create_admin_product_tx(tx, Some(product_id), &input).await?;
        WriteOutcome::Created(id)
    } else {
        let input = UpdateAdminProductInput {
            attribute_set_id: desired.product_changed.then_some(desired.attribute_set_id),
            tax_class_id: desired.product_changed.then_some(desired.tax_class_id),
            visibility: desired.product_changed.then(|| desired.visibility.clone()),
            weight_grams: (desired.product_changed && desired.kind == SourceProductType::Simple)
                .then_some(desired.weight_grams),
            attributes: desired
                .attributes_changed
                .then(|| desired.attributes.clone()),
            channels: desired.channels_changed.then_some(channels),
            translations: desired.translations_changed.then_some(translations),
            category_ids: if desired.categories_changed {
                category_ids
            } else {
                None
            },
            inventory: desired.inventory.clone(),
            ..UpdateAdminProductInput::default()
        };
        let touches_product = input.attribute_set_id.is_some()
            || input.attributes.is_some()
            || input.channels.is_some()
            || input.translations.is_some()
            || input.category_ids.is_some()
            || input.inventory.is_some();
        if touches_product {
            update_admin_product_tx(tx, product_id, &input).await?;
        }
        WriteOutcome::Updated(product_id)
    };

    // 4. Prices: a new open-ended price closes the previous one (price history and Omnibus
    //    rules of the price service apply).
    for p in &desired.prices {
        create_product_price_tx(
            tx,
            product_id,
            &CreateProductPriceInput {
                channel_id: p.channel_id,
                customer_group_id: None,
                min_qty: Decimal::ONE,
                currency_code: p.currency,
                tax_included: p.tax_included,
                price: p.amount,
                valid_from: now,
                valid_to: None,
                close_overlapping_open: true,
            },
        )
        .await?;
    }

    // 5. Promotions
    for id in &desired.end_promotions {
        delete_product_promotion_tx(tx, product_id, *id).await?;
    }
    for (id, until) in &desired.cap_promotions {
        cap_product_promotion_tx(tx, product_id, *id, *until).await?;
    }
    for p in &desired.promotions {
        create_product_promotion_tx(
            tx,
            product_id,
            &CreateProductPromotionInput {
                channel_id: p.channel_id,
                customer_group_id: None,
                currency_code: p.currency,
                tax_included: p.tax_included,
                promotional_price: p.price,
                valid_from: p.valid_from,
                valid_to: p.valid_to,
            },
        )
        .await?;
    }

    // 6. Images staged before the transaction
    let mut media_added = false;
    for img in &desired.images {
        let Some(staged) = staged.get(&img.sha) else {
            continue;
        };
        if insert_imported_product_media_tx(tx, product_id, staged, img.role, &img.alt, &img.sha)
            .await?
        {
            stats.images_added += 1;
            media_added = true;
        }
    }
    for u in &desired.media_updates {
        update_imported_product_media_tx(tx, product_id, u.media_id, u.role, &u.alt).await?;
        media_added = true;
    }
    // A published product whose only change is a new photo is reindexed too (P14D-036); a
    // draft is indexed when it is activated.
    if media_added && desired.existing_status.as_deref() == Some("active") {
        enqueue_search_product_job_tx(tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    Ok(outcome)
}

/// Activate a draft (§3.4) in its own savepoint: a refusal keeps the product as a draft.
pub async fn try_activate(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
) -> Result<Result<(), GelyanError>, GelyanError> {
    let mut sp = sqlx::Acquire::begin(&mut **tx)
        .await
        .map_err(crate::invoicing::db_err)?;
    let input = UpdateAdminProductInput {
        status: Some("active".to_owned()),
        ..UpdateAdminProductInput::default()
    };
    match update_admin_product_tx(&mut sp, product_id, &input).await {
        Ok(()) => {
            sp.commit().await.map_err(crate::invoicing::db_err)?;
            Ok(Ok(()))
        }
        Err(err) => {
            sp.rollback().await.map_err(crate::invoicing::db_err)?;
            Ok(Err(err))
        }
    }
}

async fn ensure_category(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ImportContext,
    batch: &BatchCreated,
    created: &mut BatchCreated,
    res: &CategoryResolution,
    stats: &mut WriteStats,
) -> Result<Uuid, GelyanError> {
    let mut node = res.anchor;
    if res.create.is_empty() {
        return Ok(node);
    }
    let Some(default_store) = ctx.default_store_of_root(res.root) else {
        return Err(GelyanError::Validation {
            code: "category_root_without_store".to_owned(),
            message: "category root is not linked to a store".to_owned(),
            fields: BTreeMap::new(),
        });
    };
    let stores = ctx.stores_of_root(res.root);
    for name in &res.create {
        let key = (node, name.clone());
        if let Some(id) = batch
            .categories
            .get(&key)
            .or_else(|| created.categories.get(&key))
        {
            node = *id;
            continue;
        }
        let existing = ctx.children_named(node, default_store.id, name);
        if let Some(id) = existing.first() {
            node = *id;
            continue;
        }
        let slug = sibling_slug(ctx, batch, created, node, default_store.id, name);
        let view = create_category_tx(
            tx,
            &CreateCategoryInput {
                store_id: default_store.id,
                parent_id: Some(node),
                position: None,
                is_active: true,
                include_in_menu: true,
                name: name.clone(),
                slug: slug.clone(),
                description: None,
                meta_title: None,
                meta_description: None,
            },
        )
        .await?;
        let mut names = BTreeMap::new();
        names.insert(default_store.id, name.clone());
        for store in &stores {
            if store.id == default_store.id {
                continue;
            }
            update_category_tx(
                tx,
                view.id,
                &UpdateCategoryInput {
                    store_id: store.id,
                    name: Some(name.clone()),
                    slug: Some(slug.clone()),
                    ..UpdateCategoryInput::default()
                },
            )
            .await?;
            names.insert(store.id, name.clone());
        }
        created.categories.insert(key, view.id);
        created.category_records.push((view.id, node, names));
        stats.categories_created += 1;
        node = view.id;
    }
    Ok(node)
}

fn sibling_slug(
    ctx: &ImportContext,
    batch: &BatchCreated,
    created: &BatchCreated,
    parent: Uuid,
    store: Uuid,
    name: &str,
) -> String {
    let mut base = slugify(name);
    if base.is_empty() {
        base = "categorie".to_owned();
    }
    let mut taken: HashSet<String> = ctx
        .children
        .get(&parent)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            ctx.categories
                .get(c)
                .and_then(|n| n.slugs.get(&store).cloned())
        })
        .collect();
    for ((p, n), _) in batch.categories.iter().chain(created.categories.iter()) {
        if *p == parent {
            taken.insert(slugify(n));
        }
    }
    let mut slug = base.clone();
    let mut i = 2;
    while taken.contains(&slug) {
        slug = format!("{base}-{i}");
        i += 1;
    }
    slug
}
