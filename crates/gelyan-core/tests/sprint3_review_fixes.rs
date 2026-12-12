//! Regression tests for the Sprint 3 PR review fixes:
//! - Omnibus evidence guard on price/promotion deletion (`*_period_locked`).
//! - Delayed search re-sync jobs at scheduled price/promotion boundaries.
//! - Category deletion re-indexes linked products.
//! - Category aliases are never published in a store whose tree does not contain them.
//! - Draft product deletion removes its media blobs.
//! - `price_history` records the effective price (fake promo >= base records the base).

use gelyan_core::{
    CreateAdminProductInput, CreateCategoryInput, CreateProductPriceInput,
    CreateProductPromotionInput, LocalMediaStorage, ProductChannelInput, ProductTranslationInput,
    UpdateCategoryInput, create_admin_product, create_category, create_product_price,
    create_product_promotion, delete_category, delete_draft_product, delete_product_price,
    delete_product_promotion, get_category_tree, get_full_category_tree, seed_baseline,
    set_store_root_category, update_category, upload_product_media,
};
use gelyan_ext::MediaStorage;
use gelyan_types::{CurrencyCode, GelyanError};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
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

fn synthetic_png(w: u32, h: u32) -> Vec<u8> {
    let img = RgbImage::from_pixel(w, h, Rgb([10, 120, 200]));
    let mut buf = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, ImageFormat::Png)
        .expect("png");
    buf.into_inner()
}

async fn create_product(
    pool: &PgPool,
    seed: &gelyan_core::SeedSummary,
    sku: &str,
    status: &str,
    category_ids: Vec<Uuid>,
) -> Uuid {
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(pool)
            .await
            .expect("tax class");
    create_admin_product(
        pool,
        &CreateAdminProductInput {
            rapidly_perishable: false,
            product_type: None,
            sku: sku.to_owned(),
            attribute_set_id: seed.default_attribute_set_id,
            tax_class_id,
            status: status.to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: Some(200),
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
            category_ids,
            inventory: None,
            initial_price: None,
        },
    )
    .await
    .expect("create product")
    .id
}

fn price_input(
    seed: &gelyan_core::SeedSummary,
    amount: i64,
    from: OffsetDateTime,
    to: Option<OffsetDateTime>,
) -> CreateProductPriceInput {
    CreateProductPriceInput {
        channel_id: seed.channel_id,
        customer_group_id: None,
        min_qty: Decimal::ONE,
        currency_code: eur(),
        tax_included: true,
        price: Decimal::from(amount),
        valid_from: from,
        valid_to: to,
        close_overlapping_open: false,
    }
}

fn promo_input(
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

/// Test fixture: publish a product "in the past" like `demo install` does (`active` + first
/// `price_history` row dated `published_at`). Past periods can only be built on a draft.
async fn publish_in_past(
    pool: &PgPool,
    seed: &gelyan_core::SeedSummary,
    product_id: Uuid,
    published_at: OffsetDateTime,
    price: i64,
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
    .bind(Decimal::from(price))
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

async fn pending_search_jobs(pool: &PgPool, product_id: Uuid) -> Vec<(String, OffsetDateTime)> {
    sqlx::query_as(
        r#"
        SELECT job_type, run_at
        FROM async_jobs
        WHERE status = 'pending'
          AND payload->>'product_id' = $1::text
        ORDER BY run_at ASC
        "#,
    )
    .bind(product_id)
    .fetch_all(pool)
    .await
    .expect("jobs")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn deleting_started_periods_on_published_products_preserves_omnibus_evidence(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    // Built as a draft (past periods are only allowed before publication), then published 90 days ago.
    let product_id = create_product(&pool, &seed, "SKU-EVIDENCE", "draft", vec![]).await;
    let now = OffsetDateTime::now_utc();

    create_product_price(
        &pool,
        product_id,
        &price_input(&seed, 100, now - Duration::days(90), None),
    )
    .await
    .expect("base price");

    let past = create_product_promotion(
        &pool,
        product_id,
        &promo_input(
            &seed,
            60,
            now - Duration::days(20),
            Some(now - Duration::days(10)),
        ),
    )
    .await
    .expect("past promo");
    let running = create_product_promotion(
        &pool,
        product_id,
        &promo_input(
            &seed,
            80,
            now - Duration::days(1),
            Some(now + Duration::days(5)),
        ),
    )
    .await
    .expect("running promo");
    let future = create_product_promotion(
        &pool,
        product_id,
        &promo_input(
            &seed,
            70,
            now + Duration::days(10),
            Some(now + Duration::days(12)),
        ),
    )
    .await
    .expect("future promo");

    let old_price = create_product_price(
        &pool,
        product_id,
        &CreateProductPriceInput {
            min_qty: Decimal::from(5),
            ..price_input(
                &seed,
                90,
                now - Duration::days(40),
                Some(now - Duration::days(30)),
            )
        },
    )
    .await
    .expect("old tier price");
    publish_in_past(
        &migrator_pool,
        &seed,
        product_id,
        now - Duration::days(90),
        100,
    )
    .await;

    // Past promotion on a published product: locked as Omnibus evidence.
    let err = delete_product_promotion(&pool, product_id, past.id)
        .await
        .expect_err("past promo must be locked");
    assert!(
        matches!(err, GelyanError::Conflict { ref code, .. } if code == "promotion_period_locked"),
        "unexpected error: {err:?}"
    );

    // Running promotion: ended now, row kept.
    delete_product_promotion(&pool, product_id, running.id)
        .await
        .expect("end running promo");
    let (still_there, ended): (bool, bool) = sqlx::query_as(
        "SELECT TRUE, NOT upper_inf(valid_period) AND upper(valid_period) <= now() FROM product_promotions WHERE id = $1",
    )
    .bind(running.id)
    .fetch_one(&pool)
    .await
    .expect("running row kept");
    assert!(still_there && ended);

    // Future promotion: physically deleted.
    delete_product_promotion(&pool, product_id, future.id)
        .await
        .expect("delete future promo");
    let future_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM product_promotions WHERE id = $1")
            .bind(future.id)
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(future_count, 0);

    // Past base price on a published product: locked too.
    let err = delete_product_price(&pool, product_id, old_price.id)
        .await
        .expect_err("past price must be locked");
    assert!(
        matches!(err, GelyanError::Conflict { ref code, .. } if code == "price_period_locked"),
        "unexpected error: {err:?}"
    );

    // Draft products keep full freedom (never published, no evidence to preserve).
    let draft_id = create_product(&pool, &seed, "SKU-EVIDENCE-DRAFT", "draft", vec![]).await;
    let draft_promo = create_product_promotion(
        &pool,
        draft_id,
        &promo_input(
            &seed,
            50,
            now - Duration::days(20),
            Some(now - Duration::days(10)),
        ),
    )
    .await
    .expect("draft past promo");
    delete_product_promotion(&pool, draft_id, draft_promo.id)
        .await
        .expect("draft promo deletable");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn scheduled_periods_enqueue_delayed_search_jobs_at_each_boundary(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let product_id = create_product(&pool, &seed, "SKU-BOUNDARY", "draft", vec![]).await;
    let now = OffsetDateTime::now_utc();
    create_product_price(
        &pool,
        product_id,
        &price_input(&seed, 100, now - Duration::days(30), None),
    )
    .await
    .expect("base price");
    publish_in_past(
        &migrator_pool,
        &seed,
        product_id,
        now - Duration::days(30),
        100,
    )
    .await;
    sqlx::query("DELETE FROM async_jobs")
        .execute(&pool)
        .await
        .expect("reset jobs");

    let start = now + Duration::days(2);
    let end = now + Duration::days(9);
    create_product_promotion(&pool, product_id, &promo_input(&seed, 70, start, Some(end)))
        .await
        .expect("scheduled promo");

    let jobs = pending_search_jobs(&pool, product_id).await;
    let delayed: Vec<OffsetDateTime> = jobs
        .iter()
        .filter(|(job_type, _)| job_type == gelyan_core::JOB_TYPE_SEARCH_UPSERT_PRODUCT)
        .map(|(_, run_at)| *run_at)
        .collect();
    assert_eq!(
        delayed.len(),
        2,
        "one job at start and one at end: {jobs:?}"
    );
    assert!((delayed[0] - start).abs() < Duration::seconds(1));
    assert!((delayed[1] - end).abs() < Duration::seconds(1));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn fake_promotion_records_effective_base_price_in_history(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let product_id = create_product(&pool, &seed, "SKU-HISTORY", "draft", vec![]).await;
    let now = OffsetDateTime::now_utc();
    create_product_price(
        &pool,
        product_id,
        &price_input(&seed, 100, now - Duration::days(30), None),
    )
    .await
    .expect("base price");
    publish_in_past(
        &migrator_pool,
        &seed,
        product_id,
        now - Duration::days(30),
        100,
    )
    .await;

    // Promotion priced ABOVE the base price: customers still pay 100.
    create_product_promotion(
        &pool,
        product_id,
        &promo_input(
            &seed,
            120,
            now - Duration::minutes(1),
            Some(now + Duration::days(3)),
        ),
    )
    .await
    .expect("fake promo");

    let latest: Decimal = sqlx::query_scalar(
        "SELECT effective_price FROM price_history WHERE product_id = $1 ORDER BY recorded_at DESC, id DESC LIMIT 1",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("history");
    assert_eq!(latest, Decimal::from(100));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn deleting_a_category_reindexes_linked_active_products(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let cat = create_category(
        &pool,
        &CreateCategoryInput {
            store_id: seed.store_id,
            parent_id: Some(seed.root_category_id),
            position: Some(0),
            is_active: true,
            include_in_menu: true,
            name: "Soldes".to_owned(),
            slug: "soldes".to_owned(),
            description: None,
            meta_title: None,
            meta_description: None,
        },
    )
    .await
    .expect("category");
    let product_id = create_product(&pool, &seed, "SKU-CATDEL", "active", vec![cat.id]).await;
    sqlx::query("DELETE FROM async_jobs")
        .execute(&pool)
        .await
        .expect("reset jobs");

    delete_category(&pool, cat.id)
        .await
        .expect("delete category");

    let jobs = pending_search_jobs(&pool, product_id).await;
    assert!(
        jobs.iter()
            .any(|(job_type, _)| job_type == gelyan_core::JOB_TYPE_SEARCH_UPSERT_PRODUCT),
        "linked product must be re-indexed: {jobs:?}"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn category_aliases_stay_inside_their_store_tree(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");

    let store_b: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, base_url) VALUES ($1, 'store_b', 'Store B', 'https://b.example.test') RETURNING id",
    )
    .bind(seed.channel_id)
    .fetch_one(&pool)
    .await
    .expect("store B");
    let root_b = create_category(
        &pool,
        &CreateCategoryInput {
            store_id: store_b,
            parent_id: None,
            position: Some(0),
            is_active: true,
            include_in_menu: false,
            name: "Racine B".to_owned(),
            slug: "racine-b".to_owned(),
            description: None,
            meta_title: None,
            meta_description: None,
        },
    )
    .await
    .expect("root B");
    set_store_root_category(&pool, store_b, root_b.id)
        .await
        .expect("assign root B");

    let store_tree = get_category_tree(&pool, store_b).await.expect("store tree");
    assert_eq!(store_tree.roots.len(), 1);
    assert_eq!(store_tree.roots[0].id, root_b.id);
    let full_tree = get_full_category_tree(&pool, store_b)
        .await
        .expect("full category tree for choosing a new store root");
    assert_eq!(full_tree.root_category_id, Some(root_b.id));
    assert!(
        full_tree
            .roots
            .iter()
            .any(|root| root.id == seed.root_category_id)
    );
    assert!(
        full_tree
            .roots
            .iter()
            .any(|root| root.id == root_b.id && root.is_store_root)
    );

    // Category in store A's tree, then translated for store B as well.
    let cat = create_category(
        &pool,
        &CreateCategoryInput {
            store_id: seed.store_id,
            parent_id: Some(seed.root_category_id),
            position: Some(0),
            is_active: true,
            include_in_menu: true,
            name: "Chaussures".to_owned(),
            slug: "chaussures".to_owned(),
            description: None,
            meta_title: None,
            meta_description: None,
        },
    )
    .await
    .expect("category A");
    update_category(
        &pool,
        cat.id,
        &UpdateCategoryInput {
            store_id: store_b,
            name: Some("Shoes".to_owned()),
            slug: Some("shoes".to_owned()),
            ..UpdateCategoryInput::default()
        },
    )
    .await
    .expect("translate for B");

    let aliases_in_b: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM route_aliases WHERE store_id = $1 AND target_type = 'category' AND target_id = $2",
    )
    .bind(store_b)
    .bind(cat.id)
    .fetch_one(&pool)
    .await
    .expect("count");
    assert_eq!(
        aliases_in_b, 0,
        "category outside store B's tree must not get a B alias"
    );

    let aliases_in_a: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM route_aliases WHERE store_id = $1 AND target_type = 'category' AND target_id = $2 AND http_status = 200",
    )
    .bind(seed.store_id)
    .bind(cat.id)
    .fetch_one(&pool)
    .await
    .expect("count");
    assert_eq!(aliases_in_a, 1);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn deleting_a_draft_product_removes_its_media_blobs(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let product_id = create_product(&pool, &seed, "SKU-DRAFTMEDIA", "draft", vec![]).await;
    let media_dir = std::env::temp_dir().join(format!("gelyan-review-media-{}", Uuid::now_v7()));
    let storage = LocalMediaStorage::new(&media_dir);

    let media = upload_product_media(
        &pool,
        &storage,
        product_id,
        synthetic_png(64, 48),
        "main",
        json!({ "fr-FR": "Visuel" }),
    )
    .await
    .expect("upload");
    assert!(
        storage
            .get(&media.storage_key)
            .await
            .expect("get")
            .is_some()
    );

    delete_draft_product(&pool, Some(&storage), product_id)
        .await
        .expect("delete draft");
    assert!(
        storage
            .get(&media.storage_key)
            .await
            .expect("get")
            .is_none(),
        "media blob must be removed with the draft product"
    );
    let _ = std::fs::remove_dir_all(&media_dir);
}
