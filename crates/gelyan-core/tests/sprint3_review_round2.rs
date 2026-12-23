//! Regression tests for the second (full-branch) Sprint 3 review of PR #11:
//! - Omnibus: a published product rejects price/promotion periods starting in the past, so the
//!   30-day evidence of prices customers saw can no longer be rewritten (fake discount badge).
//! - Admin product update never deadlocks with PlaceOrder (`FOR NO KEY UPDATE` on `products`).
//! - `search.delete_product` jobs are state-based (a stale/retried delete never drops an
//!   indexable product).
//! - Category moves reject unknown parents (422, not 500) and parents outside the store tree.
//! - Attribute definitions/options/set items still used by products cannot be removed.
//! - GPSR parties require an electronic address (Reg. (EU) 2023/988 Art. 19).
//! - Initial price validation on product creation (422, not 500).
//! - Category pages list products by merchandising position.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use gelyan_core::{
    AsyncJobHandler, AttributeSetItemInput, ClaimedAsyncJob, CreateAdminProductInput,
    CreateAttributeDefinitionInput, CreateAttributeOptionInput, CreateAttributeSetInput,
    CreateCategoryInput, CreateProductPriceInput, CreateProductPromotionInput,
    JOB_TYPE_SEARCH_DELETE_PRODUCT, MoveCategoryInput, ProductChannelInput, ProductInventoryInput,
    ProductTranslationInput, ResolvedStorefrontRoute, SearchAsyncJobHandler,
    UpdateAdminProductInput, UpdateAttributeSetInput, compute_omnibus_reference,
    create_admin_product, create_attribute_definition, create_attribute_option,
    create_attribute_set, create_category, create_product_price, create_product_promotion,
    delete_attribute_definition, delete_attribute_option, move_category, resolve_storefront_path,
    seed_baseline, update_admin_product, update_attribute_set,
};
use gelyan_ext::{SearchDocument, SearchEngine, SearchQuery, SearchResults};
use gelyan_types::{CurrencyCode, GelyanError};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

/// Build a pool where EVERY connection runs `SET ROLE gelyan_app`, so the catalog services and
/// routers under test run with the real least-privilege production grants (`docs/04-data-model.md`).
/// The migrator pool handed to `#[sqlx::test]` is kept only for explicitly privileged fixtures.
async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("failed to build gelyan_app pool");
    let role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&pool)
        .await
        .expect("current_user");
    assert_eq!(role, "gelyan_app", "runtime pool must run as gelyan_app");
    pool
}

fn eur() -> CurrencyCode {
    CurrencyCode::parse("EUR").expect("EUR")
}

async fn tax_class(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
        .fetch_one(pool)
        .await
        .expect("tax class")
}

fn product_input(
    seed: &gelyan_core::SeedSummary,
    tax_class_id: Uuid,
    attribute_set_id: Uuid,
    sku: &str,
    status: &str,
) -> CreateAdminProductInput {
    CreateAdminProductInput {
        rapidly_perishable: false,
        product_type: None,
        sku: sku.to_owned(),
        attribute_set_id,
        tax_class_id,
        status: status.to_owned(),
        visibility: "catalog_search".to_owned(),
        weight_grams: Some(400),
        unit_measure: None,
        unit_quantity: None,
        is_withdrawal_excluded: false,
        withdrawal_exclusion_reason: None,
        gpsr_manufacturer: None,
        gpsr_eu_responsible: None,
        gpsr_safety_warnings_i18n: None,
        attributes: json!({}),
        channels: vec![ProductChannelInput {
            channel_id: seed.channel_id,
            is_enabled: true,
        }],
        translations: vec![ProductTranslationInput {
            store_id: seed.store_id,
            name: format!("Produit {sku}"),
            slug: sku.to_ascii_lowercase(),
            short_description: None,
            description: None,
            meta_title: None,
            meta_description: None,
            attributes_i18n: json!({}),
        }],
        category_ids: vec![],
        inventory: None,
        initial_price: None,
    }
}

async fn create_simple(
    pool: &PgPool,
    seed: &gelyan_core::SeedSummary,
    sku: &str,
    status: &str,
) -> Uuid {
    let tc = tax_class(pool).await;
    create_admin_product(
        pool,
        &product_input(seed, tc, seed.default_attribute_set_id, sku, status),
    )
    .await
    .expect("create product")
    .id
}

fn price(
    seed: &gelyan_core::SeedSummary,
    amount: i64,
    from: OffsetDateTime,
    close_overlapping_open: bool,
) -> CreateProductPriceInput {
    CreateProductPriceInput {
        channel_id: seed.channel_id,
        customer_group_id: None,
        min_qty: Decimal::ONE,
        currency_code: eur(),
        tax_included: true,
        price: Decimal::from(amount),
        valid_from: from,
        valid_to: None,
        close_overlapping_open,
    }
}

fn promo(
    seed: &gelyan_core::SeedSummary,
    amount: i64,
    from: OffsetDateTime,
    to: Option<OffsetDateTime>,
) -> CreateProductPromotionInput {
    CreateProductPromotionInput {
        channel_id: seed.channel_id,
        customer_group_id: None,
        currency_code: eur(),
        tax_included: true,
        promotional_price: Decimal::from(amount),
        valid_from: from,
        valid_to: to,
    }
}

/// Publish a product "in the past" exactly like `demo install` (status + dated first history row).
async fn publish_in_past(
    pool: &PgPool,
    seed: &gelyan_core::SeedSummary,
    product_id: Uuid,
    published_at: OffsetDateTime,
    amount: i64,
) {
    sqlx::query("UPDATE products SET status = 'active' WHERE id = $1")
        .bind(product_id)
        .execute(pool)
        .await
        .expect("activate");
    sqlx::query(
        "INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at) VALUES ($1, $2, 'EUR', TRUE, $3, $4)",
    )
    .bind(product_id)
    .bind(seed.channel_id)
    .bind(Decimal::from(amount))
    .bind(published_at)
    .execute(pool)
    .await
    .expect("history");
    sqlx::query(
        "UPDATE product_publications SET offered=tstzrange($2,NULL,'[)') WHERE product_id=$1",
    )
    .bind(product_id)
    .bind(published_at)
    .execute(pool)
    .await
    .unwrap();
}

fn assert_validation(err: &GelyanError, expected_code: &str) {
    assert!(
        matches!(err, GelyanError::Validation { code, .. } if code == expected_code),
        "expected validation '{expected_code}', got {err:?}"
    );
}

fn assert_conflict(err: &GelyanError, expected_code: &str) {
    assert!(
        matches!(err, GelyanError::Conflict { code, .. } if code == expected_code),
        "expected conflict '{expected_code}', got {err:?}"
    );
}

// ============================================================================
// 1. Omnibus evidence cannot be rewritten by backdated periods
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn backdated_periods_on_published_products_are_rejected_and_omnibus_stays_truthful(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let now = OffsetDateTime::now_utc();

    // Customers have been paying 80 EUR for 60 days.
    let product_id = create_simple(&pool, &seed, "SKU-BACKDATE", "draft").await;
    create_product_price(
        &pool,
        product_id,
        &price(&seed, 80, now - Duration::days(60), false),
    )
    .await
    .expect("80 EUR base");
    publish_in_past(
        &migrator_pool,
        &seed,
        product_id,
        now - Duration::days(60),
        80,
    )
    .await;

    // Attack from the review: a 100 EUR price "since 40 days" closing the running 80 EUR row.
    let err = create_product_price(
        &pool,
        product_id,
        &price(&seed, 100, now - Duration::days(40), true),
    )
    .await
    .expect_err("backdated price on a published product must be rejected");
    assert_validation(&err, "period_starts_in_past");

    // The 80 EUR row was NOT truncated (the guard runs before close_overlapping_open).
    let still_open: bool = sqlx::query_scalar(
        "SELECT upper_inf(valid_period) FROM product_prices WHERE product_id = $1 AND price = 80",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("80 EUR row");
    assert!(still_open, "the running 80 EUR price must stay open-ended");

    // Same rule for promotions.
    let err = create_product_promotion(
        &pool,
        product_id,
        &promo(
            &seed,
            70,
            now - Duration::days(2),
            Some(now + Duration::days(2)),
        ),
    )
    .await
    .expect_err("backdated promotion must be rejected");
    assert_validation(&err, "period_starts_in_past");

    // A start a few seconds in the past (client clock skew) is clamped to now().
    let before = OffsetDateTime::now_utc();
    let clamped = create_product_promotion(
        &pool,
        product_id,
        &promo(
            &seed,
            72,
            before - Duration::minutes(1),
            Some(now + Duration::days(5)),
        ),
    )
    .await
    .expect("small clock skew is tolerated");
    assert!(
        clamped.valid_from >= before - Duration::seconds(1),
        "valid_from must be clamped to now(), got {}",
        clamped.valid_from
    );

    // Omnibus stays truthful: the 30-day reference is the 80 EUR customers really paid (-10%).
    let omnibus = compute_omnibus_reference(
        &pool,
        product_id,
        seed.channel_id,
        eur(),
        OffsetDateTime::now_utc() + Duration::minutes(1),
    )
    .await
    .expect("omnibus")
    .expect("priced");
    assert_eq!(
        omnibus.reference_price.expect("ref").amount,
        Decimal::from(80)
    );
    assert_eq!(omnibus.discount_percent, Some(10));

    // A future price change is still allowed on a published product.
    let mut future = price(&seed, 90, now + Duration::days(3), true);
    future.valid_to = None;
    create_product_price(&pool, product_id, &future)
        .await
        .expect("future price");

    // Drafts keep full freedom (nothing was ever displayed).
    let draft_id = create_simple(&pool, &seed, "SKU-BACKDATE-DRAFT", "draft").await;
    create_product_price(
        &pool,
        draft_id,
        &price(&seed, 100, now - Duration::days(40), true),
    )
    .await
    .expect("draft may be backdated");

    // A product created directly as `active` cannot carry a backdated initial price either.
    let tc = tax_class(&pool).await;
    let mut input = product_input(
        &seed,
        tc,
        seed.default_attribute_set_id,
        "SKU-BACKDATE-INIT",
        "active",
    );
    input.initial_price = Some(price(&seed, 50, now - Duration::days(10), true));
    let err = create_admin_product(&pool, &input)
        .await
        .expect_err("backdated initial price on an active product");
    assert_validation(&err, "period_starts_in_past");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn invalid_initial_price_is_a_validation_error_not_a_500(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let tc = tax_class(&pool).await;
    let now = OffsetDateTime::now_utc();

    let mut input = product_input(
        &seed,
        tc,
        seed.default_attribute_set_id,
        "SKU-INIT-USD",
        "draft",
    );
    let mut usd = price(&seed, 10, now, true);
    usd.currency_code = CurrencyCode::parse("XAF").expect("code");
    input.initial_price = Some(usd);
    let err = create_admin_product(&pool, &input)
        .await
        .expect_err("unknown currency");
    assert_validation(&err, "validation_failed");

    let mut input = product_input(
        &seed,
        tc,
        seed.default_attribute_set_id,
        "SKU-INIT-NEG",
        "draft",
    );
    input.initial_price = Some(price(&seed, -1, now, true));
    let err = create_admin_product(&pool, &input)
        .await
        .expect_err("negative price");
    assert_validation(&err, "validation_failed");
}

// ============================================================================
// 2. Admin product update vs PlaceOrder lock ordering (no deadlock)
// ============================================================================

/// PlaceOrder locks `inventory_items` first, then its `order_items` / `inventory_reservations`
/// FKs take `FOR KEY SHARE` on `products`. The Admin update locks `products` first, then
/// `inventory_items`. With `FOR UPDATE` on `products` those two orders deadlock; with
/// `FOR NO KEY UPDATE` the checkout's KEY SHARE is compatible and both commit.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn admin_stock_update_does_not_deadlock_with_checkout_fk_lock(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let product_id = create_simple(&pool, &seed, "SKU-LOCKS", "active").await;

    // Checkout phase 1: reserve stock (row lock on inventory_items)...
    let mut checkout = pool.begin().await.expect("checkout tx");
    sqlx::query(
        "UPDATE inventory_items SET reserved_qty = reserved_qty WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .execute(&mut *checkout)
    .await
    .expect("lock inventory");

    // ...while an operator saves new stock for the same product.
    let admin_pool = pool.clone();
    let admin = tokio::spawn(async move {
        update_admin_product(
            &admin_pool,
            product_id,
            &UpdateAdminProductInput {
                inventory: Some(ProductInventoryInput {
                    quantity: Decimal::from(42),
                    manage_stock: true,
                    allow_backorder: false,
                    low_stock_threshold: None,
                }),
                ..UpdateAdminProductInput::default()
            },
        )
        .await
    });

    // Wait until the admin transaction blocks, since P1.4i on the price history guard that every
    // stock writer takes before any row lock.
    let mut blocked = false;
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation WHERE NOT l.granted AND c.relname = 'inventory_items'",
        )
        .fetch_one(&pool)
        .await
        .expect("pg_locks");
        let waiting_tuple: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_locks WHERE NOT granted AND locktype IN ('transactionid', 'tuple', 'advisory')",
        )
        .fetch_one(&pool)
        .await
        .expect("pg_locks tuple");
        if waiting > 0 || waiting_tuple > 0 {
            blocked = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        blocked,
        "the admin update should be waiting for the checkout"
    );

    // Checkout phase 1 continues: the FK check of `order_items` takes FOR KEY SHARE on products.
    sqlx::query("SELECT 1 FROM products WHERE id = $1 FOR KEY SHARE")
        .bind(product_id)
        .execute(&mut *checkout)
        .await
        .expect("checkout FK lock must not deadlock with the admin update");
    checkout.commit().await.expect("checkout commits");

    let updated = admin
        .await
        .expect("join")
        .expect("admin update commits after checkout");
    assert_eq!(updated.inventory.quantity, "42");
}

// ============================================================================
// 3. State-based search delete jobs
// ============================================================================

#[derive(Default)]
struct RecordingEngine {
    upserts: Mutex<Vec<Uuid>>,
    deletes: Mutex<Vec<Uuid>>,
}

#[async_trait]
impl SearchEngine for RecordingEngine {
    async fn upsert_documents(
        &self,
        _store_code: &str,
        documents: &[SearchDocument],
    ) -> Result<(), GelyanError> {
        self.upserts
            .lock()
            .expect("lock")
            .extend(documents.iter().map(|d| d.product_id));
        Ok(())
    }

    async fn delete_documents(
        &self,
        _store_code: &str,
        product_ids: &[Uuid],
    ) -> Result<(), GelyanError> {
        self.deletes
            .lock()
            .expect("lock")
            .extend(product_ids.iter().copied());
        Ok(())
    }

    async fn search(&self, _query: &SearchQuery) -> Result<SearchResults, GelyanError> {
        Ok(SearchResults::default())
    }
}

fn delete_job(product_id: Uuid) -> ClaimedAsyncJob {
    ClaimedAsyncJob {
        id: Uuid::now_v7(),
        queue: "default".to_owned(),
        job_type: JOB_TYPE_SEARCH_DELETE_PRODUCT.to_owned(),
        payload: json!({ "product_id": product_id }),
        attempts: 1,
        max_attempts: 5,
        locked_at: time::OffsetDateTime::now_utc(),
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn stale_search_delete_job_never_drops_an_indexable_product(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let product_id = create_simple(&pool, &seed, "SKU-REACTIVATED", "active").await;
    create_product_price(
        &pool,
        product_id,
        &price(&seed, 30, OffsetDateTime::now_utc(), false),
    )
    .await
    .expect("price");

    let engine = Arc::new(RecordingEngine::default());
    let handler = SearchAsyncJobHandler::new(pool.clone(), engine.clone());

    // A delete job enqueued by an earlier archival, retried after the product was re-activated.
    handler
        .handle(&delete_job(product_id))
        .await
        .expect("delete job");
    assert_eq!(*engine.upserts.lock().expect("lock"), vec![product_id]);
    assert!(
        engine.deletes.lock().expect("lock").is_empty(),
        "an indexable product must be re-synchronized, not deleted"
    );

    // A physically deleted product is still removed.
    let gone = Uuid::now_v7();
    handler.handle(&delete_job(gone)).await.expect("delete job");
    assert!(engine.deletes.lock().expect("lock").contains(&gone));
}

// ============================================================================
// 4. Category move destination validation
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn category_move_rejects_unknown_parent_and_parent_outside_store_tree(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let cat = |name: &str, slug: &str, parent: Option<Uuid>| CreateCategoryInput {
        store_id: seed.store_id,
        parent_id: parent,
        position: None,
        is_active: true,
        include_in_menu: true,
        name: name.to_owned(),
        slug: slug.to_owned(),
        description: None,
        meta_title: None,
        meta_description: None,
    };
    let shoes = create_category(&pool, &cat("Chaussures", "chaussures", None))
        .await
        .expect("shoes");
    assert_eq!(shoes.canonical_path.as_deref(), Some("chaussures"));

    // Unknown parent: 422 instead of a trigger error surfacing as 500.
    let err = move_category(
        &pool,
        shoes.id,
        &MoveCategoryInput {
            store_id: seed.store_id,
            new_parent_id: Uuid::now_v7(),
            new_position: 0,
        },
    )
    .await
    .expect_err("unknown parent");
    assert_validation(&err, "validation_failed");

    // A top-level category outside the store root (e.g. another store's tree).
    let foreign_root: Uuid = sqlx::query_scalar(
        "INSERT INTO categories (parent_id, path, position) VALUES (NULL, 'c_tmp'::ltree, 0) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("foreign root");
    let err = move_category(
        &pool,
        shoes.id,
        &MoveCategoryInput {
            store_id: seed.store_id,
            new_parent_id: foreign_root,
            new_position: 0,
        },
    )
    .await
    .expect_err("parent outside the store tree");
    assert_validation(&err, "category_outside_store_tree");

    // Nothing moved: the canonical storefront URL still resolves.
    let resolved = resolve_storefront_path(&pool, "chaussures", None)
        .await
        .expect("still resolvable");
    assert!(matches!(
        resolved,
        ResolvedStorefrontRoute::Category {
            http_status: 200,
            ..
        }
    ));
}

// ============================================================================
// 5. Attribute registry: no orphan values
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn attributes_still_used_by_products_cannot_be_removed(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");

    let def = |code: &str, data_type: &str| CreateAttributeDefinitionInput {
        code: code.to_owned(),
        label_i18n: json!({ "fr": code }),
        data_type: data_type.to_owned(),
        is_translatable: false,
        is_filterable: false,
        is_filterable_in_search: None,
        facet_position: None,
        is_searchable: false,
        is_variant_axis: false,
        is_required: false,
        sort_order: 0,
        ..Default::default()
    };
    let opt = |code: &str| CreateAttributeOptionInput {
        code: code.to_owned(),
        label_i18n: json!({ "fr": code }),
        swatch_type: "text".to_owned(),
        swatch_value: None,
        sort_order: 0,
    };

    let color = create_attribute_definition(&pool, &def("teinte", "select"))
        .await
        .expect("teinte");
    let rouge = create_attribute_option(&pool, color.id, &opt("rouge"))
        .await
        .expect("rouge");
    let bleu = create_attribute_option(&pool, color.id, &opt("bleu"))
        .await
        .expect("bleu");
    let tags = create_attribute_definition(&pool, &def("matieres", "multiselect"))
        .await
        .expect("matieres");
    let lin = create_attribute_option(&pool, tags.id, &opt("lin"))
        .await
        .expect("lin");
    let unused = create_attribute_definition(&pool, &def("inutilise", "text"))
        .await
        .expect("unused");

    let item = |attribute_id: Uuid| AttributeSetItemInput {
        attribute_id,
        group_name: "general".to_owned(),
        sort_order: 0,
    };
    let set = create_attribute_set(
        &pool,
        &CreateAttributeSetInput {
            code: "linge".to_owned(),
            name: "Linge".to_owned(),
            items: vec![item(color.id), item(tags.id), item(unused.id)],
        },
    )
    .await
    .expect("set");

    let tc = tax_class(&pool).await;
    let mut input = product_input(&seed, tc, set.id, "SKU-ATTR-USED", "draft");
    input.attributes = json!({ "teinte": "rouge", "matieres": ["lin"] });
    create_admin_product(&pool, &input).await.expect("product");

    // Definition still used.
    let err = delete_attribute_definition(&pool, color.id)
        .await
        .expect_err("definition in use");
    assert_conflict(&err, "attribute_in_use");
    // Select option still used / multiselect element still used.
    let err = delete_attribute_option(&pool, color.id, rouge.id)
        .await
        .expect_err("select option in use");
    assert_conflict(&err, "attribute_in_use");
    let err = delete_attribute_option(&pool, tags.id, lin.id)
        .await
        .expect_err("multiselect option in use");
    assert_conflict(&err, "attribute_in_use");
    // Removing a used attribute from the product's set.
    let err = update_attribute_set(
        &pool,
        set.id,
        &UpdateAttributeSetInput {
            name: None,
            items: Some(vec![item(tags.id), item(unused.id)]),
        },
    )
    .await
    .expect_err("set item in use");
    assert_conflict(&err, "attribute_in_use");

    // Unused things can still be removed.
    delete_attribute_option(&pool, color.id, bleu.id)
        .await
        .expect("unused option");
    update_attribute_set(
        &pool,
        set.id,
        &UpdateAttributeSetInput {
            name: None,
            items: Some(vec![item(color.id), item(tags.id)]),
        },
    )
    .await
    .expect("unused set item");
    delete_attribute_definition(&pool, unused.id)
        .await
        .expect("unused definition");
}

// ============================================================================
// 6. GPSR electronic address
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn gpsr_parties_require_an_electronic_address(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let tc = tax_class(&pool).await;

    let mut input = product_input(
        &seed,
        tc,
        seed.default_attribute_set_id,
        "SKU-GPSR-1",
        "draft",
    );
    input.gpsr_manufacturer = Some(json!({ "name": "Atelier", "address": "Lyon, FR" }));
    let err = create_admin_product(&pool, &input)
        .await
        .expect_err("postal address only");
    let GelyanError::Validation { fields, .. } = err else {
        panic!("expected validation error, got {err:?}");
    };
    assert!(
        fields["gpsr_manufacturer"]
            .iter()
            .any(|m| m.contains("electronic address")),
        "{fields:?}"
    );

    let mut input = product_input(
        &seed,
        tc,
        seed.default_attribute_set_id,
        "SKU-GPSR-2",
        "draft",
    );
    input.gpsr_manufacturer =
        Some(json!({ "name": "Atelier", "address": "Lyon, FR", "email": "pas-un-email" }));
    input.gpsr_eu_responsible =
        Some(json!({ "name": "Rep UE", "address": "Bruxelles, BE", "url": "ftp://x" }));
    let err = create_admin_product(&pool, &input)
        .await
        .expect_err("malformed electronic addresses");
    let GelyanError::Validation { fields, .. } = err else {
        panic!("expected validation error, got {err:?}");
    };
    assert!(fields.contains_key("gpsr_manufacturer"));
    assert!(fields.contains_key("gpsr_eu_responsible"));

    let mut input = product_input(
        &seed,
        tc,
        seed.default_attribute_set_id,
        "SKU-GPSR-3",
        "draft",
    );
    input.gpsr_manufacturer =
        Some(json!({ "name": "Atelier", "address": "Lyon, FR", "email": "contact@atelier.test" }));
    input.gpsr_eu_responsible = Some(
        json!({ "name": "Rep UE", "address": "Bruxelles, BE", "url": "https://rep.example.test" }),
    );
    create_admin_product(&pool, &input)
        .await
        .expect("email or url is enough");
}

// ============================================================================
// 7. Category page ordering
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn category_page_lists_products_by_merchandising_position(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let cat = create_category(
        &pool,
        &CreateCategoryInput {
            store_id: seed.store_id,
            parent_id: None,
            position: None,
            is_active: true,
            include_in_menu: true,
            name: "Sacs".to_owned(),
            slug: "sacs".to_owned(),
            description: None,
            meta_title: None,
            meta_description: None,
        },
    )
    .await
    .expect("category");

    // Created in order A, B, C (ascending UUIDv7) but merchandised C, A, B.
    let tc = tax_class(&pool).await;
    let mut ids = Vec::new();
    for sku in ["SKU-POS-A", "SKU-POS-B", "SKU-POS-C"] {
        let mut input = product_input(&seed, tc, seed.default_attribute_set_id, sku, "active");
        input.category_ids = vec![cat.id];
        input.initial_price = Some(price(&seed, 10, OffsetDateTime::now_utc(), true));
        ids.push(
            create_admin_product(&pool, &input)
                .await
                .expect("product")
                .id,
        );
    }
    for (product_id, position) in [(ids[0], 1), (ids[1], 2), (ids[2], 0)] {
        sqlx::query(
            "UPDATE product_categories SET position = $3 WHERE product_id = $1 AND category_id = $2",
        )
        .bind(product_id)
        .bind(cat.id)
        .bind(position)
        .execute(&pool)
        .await
        .expect("position");
    }

    let ResolvedStorefrontRoute::Category { category, .. } =
        resolve_storefront_path(&pool, "sacs", None)
            .await
            .expect("category page")
    else {
        panic!("expected a category page");
    };
    let skus: Vec<&str> = category.products.iter().map(|p| p.sku.as_str()).collect();
    assert_eq!(skus, vec!["SKU-POS-C", "SKU-POS-A", "SKU-POS-B"]);
}

// ============================================================================
// 8. Redirects carry their target type (storefront URL prefix)
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn redirects_expose_their_target_entity_type(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let category = create_category(
        &pool,
        &CreateCategoryInput {
            store_id: seed.store_id,
            parent_id: None,
            position: None,
            is_active: true,
            include_in_menu: true,
            name: "Pulls".to_owned(),
            slug: "pulls".to_owned(),
            description: None,
            meta_title: None,
            meta_description: None,
        },
    )
    .await
    .expect("category");
    gelyan_core::update_category(
        &pool,
        category.id,
        &gelyan_core::UpdateCategoryInput {
            store_id: seed.store_id,
            slug: Some("pulls-et-gilets".to_owned()),
            ..gelyan_core::UpdateCategoryInput::default()
        },
    )
    .await
    .expect("rename");

    assert_eq!(
        resolve_storefront_path(&pool, "pulls", None)
            .await
            .expect("301"),
        ResolvedStorefrontRoute::Redirect {
            http_status: 301,
            redirect_to: "pulls-et-gilets".to_owned(),
            target_type: "category".to_owned(),
        }
    );
}

// ============================================================================
// 9. The running public base price of a live product is replaced, never ended
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn running_base_price_of_a_live_product_cannot_be_ended_only_replaced(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let product_id = create_simple(&pool, &seed, "SKU-BASE-RUNNING", "active").await;
    let running = create_product_price(
        &pool,
        product_id,
        &price(&seed, 100, OffsetDateTime::now_utc(), true),
    )
    .await
    .expect("base price");

    let err = gelyan_core::delete_product_price(&pool, product_id, running.id)
        .await
        .expect_err("the charged base price cannot be ended");
    assert_conflict(&err, "running_base_price_required");

    // Replacing it is the supported path: the old row is closed and kept as Omnibus evidence.
    create_product_price(
        &pool,
        product_id,
        &price(&seed, 90, OffsetDateTime::now_utc(), true),
    )
    .await
    .expect("replacement price");
    let (open_rows, total_rows): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*) FILTER (WHERE upper_inf(valid_period)), COUNT(*) FROM product_prices WHERE product_id = $1",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("rows");
    assert_eq!((open_rows, total_rows), (1, 2));

    // Tier prices and scheduled prices stay removable.
    let mut tier = price(&seed, 80, OffsetDateTime::now_utc(), false);
    tier.min_qty = Decimal::from(10);
    let tier = create_product_price(&pool, product_id, &tier)
        .await
        .expect("tier");
    gelyan_core::delete_product_price(&pool, product_id, tier.id)
        .await
        .expect("tier price can be ended");

    // Draft products keep full freedom.
    let draft_id = create_simple(&pool, &seed, "SKU-BASE-DRAFT", "draft").await;
    let draft_price = create_product_price(
        &pool,
        draft_id,
        &price(&seed, 100, OffsetDateTime::now_utc(), true),
    )
    .await
    .expect("draft price");
    gelyan_core::delete_product_price(&pool, draft_id, draft_price.id)
        .await
        .expect("draft price deletable");
}

// ============================================================================
// 10. Degressive (quantity) pricing: product page and cart agree
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn tier_prices_shown_on_the_product_page_match_what_the_cart_charges(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let product_id = create_simple(&pool, &seed, "SKU-TIERS", "active").await;
    let now = OffsetDateTime::now_utc();
    create_product_price(&pool, product_id, &price(&seed, 100, now, true))
        .await
        .expect("base");
    for (min_qty, amount) in [(5, 90), (10, 80), (20, 95)] {
        let mut tier = price(&seed, amount, now, true);
        tier.min_qty = Decimal::from(min_qty);
        create_product_price(&pool, product_id, &tier)
            .await
            .expect("tier");
    }
    sqlx::query(
        "UPDATE inventory_items SET quantity = 100 WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .execute(&pool)
    .await
    .expect("stock");

    let ResolvedStorefrontRoute::Product { product, .. } =
        resolve_storefront_path(&pool, "sku-tiers", None)
            .await
            .expect("product page")
    else {
        panic!("expected a product page");
    };
    let tiers: Vec<(&str, &str)> = product
        .tier_prices
        .iter()
        .map(|t| (t.min_qty.as_str(), t.unit_price_display.as_str()))
        .collect();
    // The 20+ break (95) would cost MORE than the 10+ one: never charged, never advertised.
    assert_eq!(
        tiers,
        vec![("5", "90,00\u{202F}€"), ("10", "80,00\u{202F}€")]
    );

    // The cart charges exactly the advertised unit price for each quantity.
    let cart = gelyan_core::add_cart_item(&pool, None, None, product_id, Decimal::ONE, json!({}))
        .await
        .expect("add");
    let token = cart.cart_token.expect("token");
    let item_id = cart.cart.items[0].id;
    for (qty, expected) in [(1, 100), (4, 100), (5, 90), (9, 90), (10, 80), (20, 80)] {
        let cart = gelyan_core::update_cart_item(&pool, &token, item_id, Decimal::from(qty))
            .await
            .expect("update qty");
        assert_eq!(
            cart.cart.items[0].unit_price_incl_tax.amount,
            Decimal::from(expected),
            "qty {qty}"
        );
    }
}
