//! Sprint P1.5a — SQL invariants of the store content tables, image sizes and price per pair
//! (`docs/specs/demo-storefront.md` §3.5, §4.1, §5.2, case D5).

use gelyan_core::{
    CreateCategoryInput, LocalMediaStorage, MediaEncodingOptions, compute_unit_price_for_locale,
    create_category, delete_category, install_test_catalog, process_uploaded_image_set,
    upload_product_media,
};
use gelyan_types::{CurrencyCode, Money};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    PgPoolOptions::new()
        .max_connections(8)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*migrator_pool.connect_options()).clone())
        .await
        .expect("gelyan_app pool")
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb([120, 80, 40])))
        .write_to(&mut out, ImageFormat::Png)
        .expect("png");
    out.into_inner()
}

/// Name of the constraint a statement must break.
fn broken_constraint<T: std::fmt::Debug>(result: Result<T, sqlx::Error>) -> String {
    match result.expect_err("the statement must be refused") {
        sqlx::Error::Database(err) => err.constraint().unwrap_or_default().to_owned(),
        other => panic!("unexpected error: {other}"),
    }
}

async fn default_store(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("SELECT id FROM stores WHERE is_default")
        .fetch_one(pool)
        .await
        .expect("store")
}

async fn product(pool: &PgPool, sku: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO products (sku, product_type, attribute_set_id, tax_class_id, status, visibility)
         SELECT $1, 'simple', p.attribute_set_id, p.tax_class_id, 'draft', 'catalog_search'
         FROM products p LIMIT 1 RETURNING id",
    )
    .bind(sku)
    .fetch_one(pool)
    .await
    .expect("product")
}

async fn store_media(pool: &PgPool, store_id: Uuid, key: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO store_media (store_id, storage_key, mime_type, width, height)
         VALUES ($1, $2, 'image/webp', 2520, 1080) RETURNING id",
    )
    .bind(store_id)
    .bind(key)
    .fetch_one(pool)
    .await
    .expect("store media")
}

async fn save_home(
    pool: &PgPool,
    store_id: Uuid,
    revision: i64,
    layout: &str,
    sections: serde_json::Value,
) -> Result<sqlx::postgres::PgQueryResult, sqlx::Error> {
    sqlx::query(
        "INSERT INTO store_home_content (store_id, revision, layout_key, sections)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(store_id)
    .bind(revision)
    .bind(layout)
    .bind(sections)
    .execute(pool)
    .await
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn category_media_holds_one_image_per_category_and_goes_with_it(owner: PgPool) {
    let demo = install_test_catalog(&owner).await.expect("demo");
    let pool = connect_as_gelyan_app(&owner).await;
    let category = create_category(
        &pool,
        &CreateCategoryInput {
            store_id: demo.baseline.store_id,
            parent_id: Some(demo.baseline.root_category_id),
            position: None,
            is_active: true,
            include_in_menu: true,
            name: "Images".to_owned(),
            slug: "images".to_owned(),
            description: None,
            meta_title: None,
            meta_description: None,
        },
    )
    .await
    .expect("category")
    .id;
    let insert = |key: &'static str, width: i32| {
        sqlx::query(
            "INSERT INTO category_media (category_id, storage_key, mime_type, width, height)
             VALUES ($1, $2, 'image/webp', $3, 2000)",
        )
        .bind(category)
        .bind(key)
        .bind(width)
        .execute(&pool)
    };
    assert_eq!(
        broken_constraint(insert("categories/zero.webp", 0).await),
        "category_media_width_check"
    );
    insert("categories/one.webp", 1600).await.expect("first");
    assert_eq!(
        broken_constraint(insert("categories/two.webp", 1600).await),
        "category_media_pkey"
    );

    delete_category(&pool, category)
        .await
        .expect("delete category");
    let (rows, cleanups): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM category_media),
                (SELECT COUNT(*) FROM async_jobs WHERE payload::text LIKE '%categories/one.webp%')",
    )
    .fetch_one(&pool)
    .await
    .expect("counts");
    assert_eq!((rows, cleanups), (0, 1), "the row goes, its files follow");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn home_revision_only_increases_and_layout_key_is_well_formed(owner: PgPool) {
    install_test_catalog(&owner).await.expect("demo");
    let pool = connect_as_gelyan_app(&owner).await;
    let store = default_store(&pool).await;

    assert_eq!(
        broken_constraint(save_home(&pool, store, 0, "campaign", json!({})).await),
        "store_home_content_revision_check"
    );
    assert_eq!(
        broken_constraint(save_home(&pool, store, 1, "Not a key", json!({})).await),
        "store_home_content_layout_key_check"
    );
    assert_eq!(
        broken_constraint(save_home(&pool, store, 1, "campaign", json!([])).await),
        "store_home_content_sections_check"
    );
    save_home(&pool, store, 4, "another-theme-key", json!({}))
        .await
        .expect("a key of another theme is kept");
    assert_eq!(
        broken_constraint(save_home(&pool, store, 5, "campaign", json!({})).await),
        "store_home_content_pkey"
    );
    for stale in [3_i64, 4] {
        let update = sqlx::query("UPDATE store_home_content SET revision = $2 WHERE store_id = $1")
            .bind(store)
            .bind(stale)
            .execute(&pool)
            .await;
        assert_eq!(
            broken_constraint(update),
            "store_home_content_revision_increases"
        );
    }
    sqlx::query("UPDATE store_home_content SET revision = 5 WHERE store_id = $1")
        .bind(store)
        .execute(&pool)
        .await
        .expect("next revision");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn store_media_stays_while_the_home_page_uses_it_and_never_changes_store(owner: PgPool) {
    install_test_catalog(&owner).await.expect("demo");
    let pool = connect_as_gelyan_app(&owner).await;
    let store = default_store(&pool).await;
    let used = store_media(&pool, store, "stores/used.webp").await;
    let free = store_media(&pool, store, "stores/free.webp").await;
    save_home(
        &pool,
        store,
        1,
        "campaign",
        json!({ "campaign": { "wide_media_id": used, "title": free } }),
    )
    .await
    .expect("home");

    let other_store: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, locale, base_url, is_default, is_active)
         SELECT channel_id, 'second', 'Second', 'fr-FR', 'http://second.test', FALSE, TRUE
         FROM stores WHERE id = $1 RETURNING id",
    )
    .bind(store)
    .fetch_one(&owner)
    .await
    .expect("second store");
    let moved = sqlx::query("UPDATE store_media SET store_id = $2 WHERE id = $1")
        .bind(free)
        .bind(other_store)
        .execute(&pool)
        .await;
    assert_eq!(broken_constraint(moved), "store_media_owner_is_fixed");

    let delete = |id: Uuid| {
        sqlx::query("DELETE FROM store_media WHERE id = $1")
            .bind(id)
            .execute(&pool)
    };
    assert_eq!(broken_constraint(delete(used).await), "store_media_in_use");
    delete(free)
        .await
        .expect("an image named in a text only is unused");
    for (revision, sections) in [
        (2_i64, json!({ "campaign": { "mobile_media_id": used } })),
        (3, json!({ "editorial": { "media_id": used } })),
        (4, json!({ "sharing": { "media_id": used } })),
        (5, json!({})),
    ] {
        assert_eq!(broken_constraint(delete(used).await), "store_media_in_use");
        sqlx::query(
            "UPDATE store_home_content SET revision = $2, sections = $3 WHERE store_id = $1",
        )
        .bind(store)
        .bind(revision)
        .bind(sections)
        .execute(&pool)
        .await
        .expect("sections");
    }
    delete(used).await.expect("no longer used");

    // Deleting a store takes its home page and images with it.
    let orphan = store_media(&pool, other_store, "stores/other.webp").await;
    save_home(
        &pool,
        other_store,
        1,
        "campaign",
        json!({ "editorial": { "media_id": orphan } }),
    )
    .await
    .expect("second home");
    sqlx::query("DELETE FROM stores WHERE id = $1")
        .bind(other_store)
        .execute(&owner)
        .await
        .expect("delete store");
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_media")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn product_links_are_ordered_unique_bounded_and_go_with_either_product(owner: PgPool) {
    install_test_catalog(&owner).await.expect("demo");
    let pool = connect_as_gelyan_app(&owner).await;
    let a = product(&pool, "LINK-A").await;
    let b = product(&pool, "LINK-B").await;
    let c = product(&pool, "LINK-C").await;
    let link = |from: Uuid, kind: &'static str, to: Uuid, position: i32| {
        sqlx::query(
            "INSERT INTO product_links (product_id, kind, linked_product_id, position)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(from)
        .bind(kind)
        .bind(to)
        .bind(position)
        .execute(&pool)
    };
    link(a, "related", b, 0).await.expect("link");
    assert_eq!(
        broken_constraint(link(a, "related", a, 1).await),
        "product_links_no_self_link"
    );
    assert_eq!(
        broken_constraint(link(a, "related", b, 1).await),
        "product_links_pkey"
    );
    assert_eq!(
        broken_constraint(link(a, "related", c, 0).await),
        "product_links_position_key"
    );
    assert_eq!(
        broken_constraint(link(a, "related", c, 8).await),
        "product_links_position_check"
    );
    assert_eq!(
        broken_constraint(link(a, "upsell", c, 1).await),
        "product_links_kind_check"
    );
    link(a, "related", c, 7).await.expect("eighth position");
    link(b, "related", a, 0).await.expect("a link is one way");

    let count =
        || sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM product_links").fetch_one(&pool);
    for (id, left) in [(c, 2), (a, 0)] {
        sqlx::query("DELETE FROM products WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .expect("delete product");
        assert_eq!(count().await.expect("count"), left);
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d5_a_1600_by_2000_photo_is_stored_at_that_size(owner: PgPool) {
    let demo = install_test_catalog(&owner).await.expect("demo");
    let pool = connect_as_gelyan_app(&owner).await;
    let dir = std::env::temp_dir().join(format!("gelyan-p15a-{}", Uuid::now_v7()));
    let media = upload_product_media(
        &pool,
        &LocalMediaStorage::new(&dir),
        demo.demo_product_id,
        png(1600, 2000),
        "main",
        json!({}),
    )
    .await
    .expect("upload");
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!((media.width, media.height), (Some(1600), Some(2000)));
}

#[test]
fn d5_a_2520_by_1080_home_image_keeps_its_width() {
    let set =
        process_uploaded_image_set(&png(2520, 1080), MediaEncodingOptions::home()).expect("encode");
    assert_eq!((set.main.width, set.main.height), (2520, 1080));
    let mut widths: Vec<_> = set.variants.iter().map(|v| v.width).collect();
    widths.sort_unstable();
    widths.dedup();
    assert_eq!(widths, [800, 1600, 2520]);
}

#[test]
fn d5_three_socks_at_24_90_show_the_price_of_one_pair() {
    let unit = |locale| {
        compute_unit_price_for_locale(
            Money::new(Decimal::new(2490, 2), CurrencyCode::EUR),
            2,
            Some("pair"),
            Some(Decimal::from(3)),
            locale,
        )
        .expect("unit price")
    };
    assert_eq!(unit("fr-FR").unit_price_display, "8,30\u{202F}€ / paire");
    assert!(unit("en").unit_price_display.ends_with("8.30 / pair"));
}
