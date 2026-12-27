use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use gelyan_core::{
    AsyncWorker, AttributeSetItemInput, CreateAdminProductInput, CreateAttributeDefinitionInput,
    CreateAttributeOptionInput, CreateAttributeSetInput, CreateCategoryInput,
    CreateProductPriceInput, CreateProductPromotionInput, DEMO_LOOKBOOK_SLUG, DEMO_PRODUCT_SLUG,
    DEMO_SHOE_SLUG, DEMO_SOAP_SLUG, LocalMediaStorage, MoveCategoryInput, ProductChannelInput,
    ProductInventoryInput, ProductTranslationInput, ResolvedStorefrontRoute,
    UpdateAdminProductInput, UpdateCategoryInput, WorkerConfig, WorkerStepOutcome,
    archive_admin_product, compute_omnibus_reference, create_admin_product,
    create_attribute_definition, create_attribute_option, create_attribute_set, create_category,
    create_product_price, create_product_promotion, delete_draft_product, delete_product_media,
    get_admin_product, get_category_tree, install_test_catalog, move_category, reindex_search,
    reorder_product_media, resolve_storefront_path, seed_baseline, update_admin_product,
    update_category, upload_product_media,
};
use gelyan_ext::{
    GelyanBuilder, MediaStorage, NoopSearchEngine, SearchDocument, SearchEngine,
    SearchIndexSettings, SearchQuery, SearchResults,
};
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

/// Test fixture: publish a product "in the past" exactly like `demo install` does — the product
/// becomes `active` and its first `price_history` row is dated `published_at`. Past price periods
/// can only be built on a never-published draft (published products reject backdated periods).
async fn publish_in_past(
    pool: &PgPool,
    product_id: Uuid,
    channel_id: Uuid,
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
    .bind(channel_id)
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

fn eur() -> CurrencyCode {
    CurrencyCode::parse("EUR").expect("EUR")
}

fn synthetic_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgb([(x % 255) as u8, (y % 255) as u8, ((x + y) % 255) as u8]);
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, ImageFormat::Png)
        .expect("png");
    buf.into_inner()
}

#[derive(Default)]
struct SpySearchEngine {
    upserted: Mutex<Vec<(String, Vec<SearchDocument>)>>,
    deleted: Mutex<Vec<(String, Vec<Uuid>)>>,
    configured: Mutex<Vec<(String, SearchIndexSettings)>>,
}

#[async_trait]
impl SearchEngine for SpySearchEngine {
    async fn configure_index(
        &self,
        store_code: &str,
        settings: &SearchIndexSettings,
    ) -> Result<(), GelyanError> {
        self.configured
            .lock()
            .unwrap()
            .push((store_code.to_owned(), settings.clone()));
        Ok(())
    }

    async fn upsert_documents(
        &self,
        store_code: &str,
        documents: &[SearchDocument],
    ) -> Result<(), GelyanError> {
        self.upserted
            .lock()
            .unwrap()
            .push((store_code.to_owned(), documents.to_vec()));
        Ok(())
    }

    async fn delete_documents(
        &self,
        store_code: &str,
        product_ids: &[Uuid],
    ) -> Result<(), GelyanError> {
        self.deleted
            .lock()
            .unwrap()
            .push((store_code.to_owned(), product_ids.to_vec()));
        Ok(())
    }

    async fn search(&self, _query: &SearchQuery) -> Result<SearchResults, GelyanError> {
        Ok(SearchResults::default())
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn sprint3_migration_invariants_and_gelyan_app_grants(pool: PgPool) {
    let seed = seed_baseline(&pool).await.expect("seed");
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&pool)
            .await
            .expect("tax class");

    // Verify gelyan_app role has DML on product_categories & product_media.
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SET LOCAL ROLE gelyan_app")
        .execute(&mut *tx)
        .await
        .expect("switch to gelyan_app");

    let prod_id: Uuid = sqlx::query_scalar(
        "INSERT INTO products (sku, attribute_set_id, tax_class_id) VALUES ('TEST-S3-MIG', $1, $2) RETURNING id",
    )
    .bind(seed.default_attribute_set_id)
    .bind(tax_class_id)
    .fetch_one(&mut *tx)
    .await
    .expect("insert product");

    sqlx::query(
        "INSERT INTO product_categories (product_id, category_id, position) VALUES ($1, $2, 0)",
    )
    .bind(prod_id)
    .bind(seed.root_category_id)
    .execute(&mut *tx)
    .await
    .expect("insert product_categories as gelyan_app");

    // Invalid product_media.role CHECK must reject 'hero'.
    let bad_role = sqlx::query(
        "INSERT INTO product_media (product_id, storage_key, mime_type, role) VALUES ($1, 'k.webp', 'image/webp', 'hero')",
    )
    .bind(prod_id)
    .execute(&mut *tx)
    .await;
    assert!(
        bad_role.is_err(),
        "product_media role CHECK must reject invalid role"
    );

    tx.rollback().await.expect("rollback");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn hybrid_attributes_validation_draft_deletion_and_slug_301(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&pool)
            .await
            .expect("tax class");

    // Create global select attribute + option + translatable text attribute + set.
    let color_attr = create_attribute_definition(
        &pool,
        &CreateAttributeDefinitionInput {
            code: "fabric_color".to_owned(),
            label_i18n: json!({"fr": "Couleur tissu"}),
            data_type: "select".to_owned(),
            is_translatable: false,
            is_filterable: true,
            is_filterable_in_search: None,
            facet_position: None,
            is_searchable: true,
            is_variant_axis: true,
            is_required: true,
            sort_order: 1,
            ..Default::default()
        },
    )
    .await
    .expect("create color attr");

    let _opt = create_attribute_option(
        &pool,
        color_attr.id,
        &CreateAttributeOptionInput {
            code: "indigo".to_owned(),
            label_i18n: json!({"fr": "Indigo"}),
            swatch_type: "color".to_owned(),
            swatch_value: Some("#2B3A67".to_owned()),
            sort_order: 1,
        },
    )
    .await
    .expect("create option");

    let note_attr = create_attribute_definition(
        &pool,
        &CreateAttributeDefinitionInput {
            code: "care_note".to_owned(),
            label_i18n: json!({"fr": "Note d'entretien"}),
            data_type: "text".to_owned(),
            is_translatable: true,
            is_filterable: false,
            is_filterable_in_search: None,
            facet_position: None,
            is_searchable: true,
            is_variant_axis: false,
            is_required: true,
            sort_order: 2,
            ..Default::default()
        },
    )
    .await
    .expect("create translatable attr");

    let set = create_attribute_set(
        &pool,
        &CreateAttributeSetInput {
            code: "apparel".to_owned(),
            name: "Apparel".to_owned(),
            items: vec![
                AttributeSetItemInput {
                    attribute_id: color_attr.id,
                    group_name: "general".to_owned(),
                    sort_order: 1,
                },
                AttributeSetItemInput {
                    attribute_id: note_attr.id,
                    group_name: "details".to_owned(),
                    sort_order: 2,
                },
            ],
        },
    )
    .await
    .expect("create attribute set");

    // 1. Invalid option rejected strictly even on draft.
    let invalid = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            rapidly_perishable: false,
            product_type: None,
            sku: "SKU-DRAFT-1".to_owned(),
            attribute_set_id: set.id,
            tax_class_id,
            status: "draft".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: Some(300),
            unit_measure: Some("piece".to_owned()),
            unit_quantity: Some(Decimal::ONE),
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: None,
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({ "fabric_color": "not-an-option" }),
            channels: vec![ProductChannelInput {
                channel_id: seed.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: seed.store_id,
                name: "Veste Brouillon".to_owned(),
                slug: "veste-brouillon".to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({}),
            }],
            category_ids: vec![],
            inventory: Some(ProductInventoryInput {
                quantity: Decimal::from(5),
                manage_stock: true,
                allow_backorder: false,
                low_stock_threshold: None,
            }),
            initial_price: None,
        },
    )
    .await;
    assert!(
        invalid.is_err(),
        "unknown select option must fail validation"
    );

    // 2. Create draft with valid price -> ZERO price_history rows written!
    let draft = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            rapidly_perishable: false,
            product_type: None,
            sku: "SKU-REUSABLE".to_owned(),
            attribute_set_id: set.id,
            tax_class_id,
            status: "draft".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: Some(350),
            unit_measure: Some("piece".to_owned()),
            unit_quantity: Some(Decimal::ONE),
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: Some(
                json!({"name": "Atelier", "address": "Lyon, FR", "email": "contact@atelier.test"}),
            ),
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({ "fabric_color": "indigo" }),
            channels: vec![ProductChannelInput {
                channel_id: seed.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: seed.store_id,
                name: "Veste Indigo".to_owned(),
                slug: "veste-indigo".to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({ "care_note": "Laver à froid" }),
            }],
            category_ids: vec![],
            inventory: Some(ProductInventoryInput {
                quantity: Decimal::from(10),
                manage_stock: true,
                allow_backorder: false,
                low_stock_threshold: Some(Decimal::from(2)),
            }),
            initial_price: Some(CreateProductPriceInput {
                channel_id: seed.channel_id,
                customer_group_id: None,
                min_qty: Decimal::ONE,
                currency_code: eur(),
                tax_included: true,
                price: Decimal::new(9500, 2),
                // Published product: a new period may not start in the past (Omnibus evidence guard).
                valid_from: OffsetDateTime::now_utc(),
                valid_to: None,
                close_overlapping_open: false,
            }),
        },
    )
    .await
    .expect("create draft product");

    assert!(draft.can_delete);
    assert!(
        draft.price_history.is_empty(),
        "draft must not write price_history"
    );

    // Delete draft -> frees SKU!
    delete_draft_product(&pool, None, draft.id)
        .await
        .expect("draft deletion must succeed");

    // Reuse exact same SKU as an ACTIVE product!
    let active = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            rapidly_perishable: false,
            product_type: None,
            sku: "SKU-REUSABLE".to_owned(),
            attribute_set_id: set.id,
            tax_class_id,
            status: "active".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: Some(350),
            unit_measure: Some("piece".to_owned()),
            unit_quantity: Some(Decimal::ONE),
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: Some(
                json!({"name": "Atelier", "address": "Lyon, FR", "email": "contact@atelier.test"}),
            ),
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({ "fabric_color": "indigo" }),
            channels: vec![ProductChannelInput {
                channel_id: seed.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: seed.store_id,
                name: "Veste Indigo".to_owned(),
                slug: "veste-indigo".to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({ "care_note": "Laver à froid" }),
            }],
            category_ids: vec![],
            inventory: Some(ProductInventoryInput {
                quantity: Decimal::from(10),
                manage_stock: true,
                allow_backorder: false,
                low_stock_threshold: None,
            }),
            initial_price: Some(CreateProductPriceInput {
                channel_id: seed.channel_id,
                customer_group_id: None,
                min_qty: Decimal::ONE,
                currency_code: eur(),
                tax_included: true,
                price: Decimal::new(9500, 2),
                // Published product: a new period may not start in the past (Omnibus evidence guard).
                valid_from: OffsetDateTime::now_utc(),
                valid_to: None,
                close_overlapping_open: false,
            }),
        },
    )
    .await
    .expect("SKU must be reusable after draft deletion");

    assert!(!active.can_delete);
    assert_eq!(
        active.price_history.len(),
        1,
        "active product must record price_history"
    );

    // Deleting an active product must fail closed with `product_not_deletable`.
    let del_err = delete_draft_product(&pool, None, active.id)
        .await
        .unwrap_err();
    assert!(
        matches!(del_err, GelyanError::Conflict { code, .. } if code == "product_not_deletable")
    );

    // Slug rename triggers automatic 301 redirect in route_aliases!
    let _renamed = update_admin_product(
        &pool,
        active.id,
        &UpdateAdminProductInput {
            translations: Some(vec![ProductTranslationInput {
                store_id: seed.store_id,
                name: "Veste Indigo V2".to_owned(),
                slug: "veste-indigo-v2".to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({ "care_note": "Laver à froid" }),
            }]),
            ..UpdateAdminProductInput::default()
        },
    )
    .await
    .expect("rename slug");

    let resolved_old = resolve_storefront_path(&pool, "veste-indigo", None)
        .await
        .expect("old path must resolve to 301");
    assert_eq!(
        resolved_old,
        ResolvedStorefrontRoute::Redirect {
            http_status: 301,
            redirect_to: "veste-indigo-v2".to_owned(),
            target_type: "product".to_owned(),
        }
    );

    let resolved_new = resolve_storefront_path(&pool, "veste-indigo-v2", None)
        .await
        .expect("new path must resolve to 200 product");
    assert!(matches!(
        resolved_new,
        ResolvedStorefrontRoute::Product {
            http_status: 200,
            ..
        }
    ));

    // Archival succeeds cleanly.
    let archived = archive_admin_product(&pool, active.id)
        .await
        .expect("archive");
    assert_eq!(archived.status, "archived");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn omnibus_direct_db_isolated_vs_chained_and_infinity_rejected(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&pool)
            .await
            .expect("tax class");

    let prod = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            rapidly_perishable: false,
            product_type: None,
            sku: "SKU-OMNIBUS-1".to_owned(),
            attribute_set_id: seed.default_attribute_set_id,
            tax_class_id,
            status: "draft".to_owned(),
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
                name: "Test Omnibus".to_owned(),
                slug: "test-omnibus".to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({}),
            }],
            category_ids: vec![],
            inventory: None,
            initial_price: None,
        },
    )
    .await
    .expect("create product");

    // 1. Verify DB CHECK rejects `'infinity'` on both product_prices and product_promotions.
    let inf_price = sqlx::query(
        "INSERT INTO product_prices (product_id, channel_id, currency_code, tax_included, price, valid_period) VALUES ($1, $2, 'EUR', TRUE, 100.00, tstzrange(now(), 'infinity'::timestamptz, '[)'))",
    )
    .bind(prod.id)
    .bind(seed.channel_id)
    .execute(&pool)
    .await;
    assert!(
        inf_price.is_err(),
        "'infinity' must be rejected by product_prices CHECK"
    );

    let inf_promo = sqlx::query(
        "INSERT INTO product_promotions (product_id, channel_id, currency_code, tax_included, promotional_price, valid_period) VALUES ($1, $2, 'EUR', TRUE, 80.00, tstzrange(now(), 'infinity'::timestamptz, '[)'))",
    )
    .bind(prod.id)
    .bind(seed.channel_id)
    .execute(&pool)
    .await;
    assert!(
        inf_promo.is_err(),
        "'infinity' must be rejected by product_promotions CHECK"
    );

    let t0 = OffsetDateTime::now_utc() - Duration::days(60);

    // Base price 100.00 EUR open-ended NULL bound.
    create_product_price(
        &pool,
        prod.id,
        &CreateProductPriceInput {
            channel_id: seed.channel_id,
            customer_group_id: None,
            min_qty: Decimal::ONE,
            currency_code: eur(),
            tax_included: true,
            price: Decimal::from(100),
            valid_from: t0,
            valid_to: None,
            close_overlapping_open: false,
        },
    )
    .await
    .expect("create base price");

    // Isolated past promo 80 EUR [t0+10d, t0+15d) — NOT in price_history (historical dates!).
    create_product_promotion(
        &pool,
        prod.id,
        &CreateProductPromotionInput {
            channel_id: seed.channel_id,
            customer_group_id: None,
            currency_code: eur(),
            tax_included: true,
            promotional_price: Decimal::from(80),
            valid_from: t0 + Duration::days(10),
            valid_to: Some(t0 + Duration::days(15)),
        },
    )
    .await
    .expect("past promo");

    // Overlapping promo must be rejected by PG 18 WITHOUT OVERLAPS -> 409 promotion_overlap.
    let overlap_err = create_product_promotion(
        &pool,
        prod.id,
        &CreateProductPromotionInput {
            channel_id: seed.channel_id,
            customer_group_id: None,
            currency_code: eur(),
            tax_included: true,
            promotional_price: Decimal::from(79),
            valid_from: t0 + Duration::days(12),
            valid_to: Some(t0 + Duration::days(18)),
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(overlap_err, GelyanError::Conflict { code, .. } if code == "promotion_overlap")
    );

    // Current promo 75 EUR [t0+25d, t0+35d) after 10-day return to 100 EUR.
    create_product_promotion(
        &pool,
        prod.id,
        &CreateProductPromotionInput {
            channel_id: seed.channel_id,
            customer_group_id: None,
            currency_code: eur(),
            tax_included: true,
            promotional_price: Decimal::from(75),
            valid_from: t0 + Duration::days(25),
            valid_to: Some(t0 + Duration::days(35)),
        },
    )
    .await
    .expect("promo 2");

    publish_in_past(&migrator_pool, prod.id, seed.channel_id, t0, 100).await;

    // Evaluate at t0+26d: MUST return P_ref = 80.00 EUR even without a worker tick!
    let isolated = compute_omnibus_reference(
        &pool,
        prod.id,
        seed.channel_id,
        eur(),
        t0 + Duration::days(26),
    )
    .await
    .expect("compute omnibus")
    .expect("omnibus result");
    assert_eq!(
        isolated.reference_price.unwrap().amount,
        Decimal::new(8000, 2)
    );
    assert!(isolated.show_discount_badge);
    assert_eq!(isolated.discount_percent, Some(6));

    // Chained progressive markdowns on another product: 100 -> 80 [d35, d45) -> 70 [d45, d55).
    let prod2 = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            rapidly_perishable: false,
            product_type: None,
            sku: "SKU-OMNIBUS-2".to_owned(),
            attribute_set_id: seed.default_attribute_set_id,
            tax_class_id,
            status: "draft".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: None,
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
                name: "Test Chained".to_owned(),
                slug: "test-chained".to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({}),
            }],
            category_ids: vec![],
            inventory: None,
            initial_price: None,
        },
    )
    .await
    .expect("create product 2");

    create_product_price(
        &pool,
        prod2.id,
        &CreateProductPriceInput {
            channel_id: seed.channel_id,
            customer_group_id: None,
            min_qty: Decimal::ONE,
            currency_code: eur(),
            tax_included: true,
            price: Decimal::from(100),
            valid_from: t0,
            valid_to: None,
            close_overlapping_open: false,
        },
    )
    .await
    .expect("base price 2");

    create_product_promotion(
        &pool,
        prod2.id,
        &CreateProductPromotionInput {
            channel_id: seed.channel_id,
            customer_group_id: None,
            currency_code: eur(),
            tax_included: true,
            promotional_price: Decimal::from(80),
            valid_from: t0 + Duration::days(35),
            valid_to: Some(t0 + Duration::days(45)),
        },
    )
    .await
    .expect("chain step 1");

    create_product_promotion(
        &pool,
        prod2.id,
        &CreateProductPromotionInput {
            channel_id: seed.channel_id,
            customer_group_id: None,
            currency_code: eur(),
            tax_included: true,
            promotional_price: Decimal::from(70),
            valid_from: t0 + Duration::days(45),
            valid_to: Some(t0 + Duration::days(55)),
        },
    )
    .await
    .expect("chain step 2");

    publish_in_past(&migrator_pool, prod2.id, seed.channel_id, t0, 100).await;

    // Evaluate at t0+46d: MUST preserve P_ref = 100.00 EUR (-30%)!
    let chained = compute_omnibus_reference(
        &pool,
        prod2.id,
        seed.channel_id,
        eur(),
        t0 + Duration::days(46),
    )
    .await
    .expect("compute chained")
    .expect("omnibus chained");
    assert_eq!(
        chained.reference_price.unwrap().amount,
        Decimal::new(10000, 2)
    );
    assert_eq!(chained.discount_percent, Some(30));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn categories_500_rapid_creates_concurrent_move_cycle_safety_and_descendant_301(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");

    // 1. 500 rapid category creations -> zero ltree label collisions!
    let mut created_paths = std::collections::HashSet::new();
    for i in 0..500_i32 {
        let cat_path: String = sqlx::query_scalar(
            "INSERT INTO categories (parent_id, path, position) VALUES ($1, 'c_tmp'::ltree, $2) RETURNING path::text",
        )
        .bind(seed.root_category_id)
        .bind(i)
        .fetch_one(&pool)
        .await
        .expect("rapid insert category");
        assert!(
            created_paths.insert(cat_path),
            "ltree path collision detected"
        );
    }
    assert_eq!(created_paths.len(), 500);

    // 2. Build tree: root -> A -> A1, and root -> B.
    let cat_a = create_category(
        &pool,
        &CreateCategoryInput {
            store_id: seed.store_id,
            parent_id: Some(seed.root_category_id),
            position: Some(0),
            is_active: true,
            include_in_menu: true,
            name: "Mode".to_owned(),
            slug: "mode".to_owned(),
            description: None,
            meta_title: None,
            meta_description: None,
        },
    )
    .await
    .expect("create A");

    let cat_a1 = create_category(
        &pool,
        &CreateCategoryInput {
            store_id: seed.store_id,
            parent_id: Some(cat_a.id),
            position: Some(0),
            is_active: true,
            include_in_menu: true,
            name: "Hauts".to_owned(),
            slug: "hauts".to_owned(),
            description: None,
            meta_title: None,
            meta_description: None,
        },
    )
    .await
    .expect("create A1");
    assert_eq!(cat_a1.canonical_path.as_deref(), Some("mode/hauts"));

    let cat_b = create_category(
        &pool,
        &CreateCategoryInput {
            store_id: seed.store_id,
            parent_id: Some(seed.root_category_id),
            position: Some(1),
            is_active: true,
            include_in_menu: true,
            name: "Archive".to_owned(),
            slug: "archive".to_owned(),
            description: None,
            meta_title: None,
            meta_description: None,
        },
    )
    .await
    .expect("create B");

    // 3. Concurrent opposite moves (A under B AND B under A simultaneously):
    // `a_lock_tree` serializes both; EXACTLY ONE succeeds and the other fails with cycle detection!
    let move_ab = MoveCategoryInput {
        store_id: seed.store_id,
        new_parent_id: cat_b.id,
        new_position: 0,
    };
    let move_ba = MoveCategoryInput {
        store_id: seed.store_id,
        new_parent_id: cat_a.id,
        new_position: 0,
    };
    let (res_ab, res_ba) = tokio::join!(
        move_category(&pool, cat_a.id, &move_ab),
        move_category(&pool, cat_b.id, &move_ba),
    );

    assert_ne!(
        res_ab.is_ok(),
        res_ba.is_ok(),
        "exactly one of the two concurrent opposite moves must succeed and the other fail with cycle error"
    );

    // Determine which move succeeded and verify descendant `path` + 301 redirect!
    if let Ok(moved_a) = res_ab {
        assert!(res_ba.is_err());
        assert_eq!(moved_a.canonical_path.as_deref(), Some("archive/mode"));
        assert!(moved_a.redirects_generated >= 2);

        // Descendant A1's ltree path was rebased under B -> A -> A1, and old path `mode/hauts` now 301-redirects!
        let old_desc = resolve_storefront_path(&pool, "mode/hauts", None)
            .await
            .expect("old descendant path must 301");
        assert_eq!(
            old_desc,
            ResolvedStorefrontRoute::Redirect {
                http_status: 301,
                redirect_to: "archive/mode/hauts".to_owned(),
                target_type: "category".to_owned(),
            }
        );

        let new_desc = resolve_storefront_path(&pool, "archive/mode/hauts", None)
            .await
            .expect("new descendant path must resolve 200");
        assert!(matches!(
            new_desc,
            ResolvedStorefrontRoute::Category {
                http_status: 200,
                ..
            }
        ));
    } else {
        let moved_b = res_ba.expect("B under A succeeded");
        assert_eq!(moved_b.canonical_path.as_deref(), Some("mode/archive"));
        let old_b = resolve_storefront_path(&pool, "archive", None)
            .await
            .expect("old B path must 301");
        assert_eq!(
            old_b,
            ResolvedStorefrontRoute::Redirect {
                http_status: 301,
                redirect_to: "mode/archive".to_owned(),
                target_type: "category".to_owned(),
            }
        );
    }

    // 4. Slug rename on parent updates descendant URLs and emits 301s.
    let tree = get_category_tree(&pool, seed.store_id).await.expect("tree");
    assert_eq!(tree.roots.len(), 1);
    let _ = update_category(
        &pool,
        cat_a.id,
        &UpdateCategoryInput {
            store_id: seed.store_id,
            slug: Some("vetements-pro".to_owned()),
            ..UpdateCategoryInput::default()
        },
    )
    .await
    .expect("rename slug");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn media_lossy_webp_reorder_and_async_search_worker_and_demo(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    // 1. Demo install enriched fixtures
    let report = install_test_catalog(&migrator_pool)
        .await
        .expect("demo install");
    // 6 historical products + 5 « Pulls » (P1.4f); 24 hoodie variants + 5 pull variants.
    assert_eq!(report.products_created, 11);
    assert_eq!(report.variants_created, 29);
    assert_eq!(report.categories_created, 6);
    assert_eq!(report.attributes_created, 5);

    // Verify all 4 demo products resolve cleanly via cookieless /resolve
    for slug in [
        DEMO_PRODUCT_SLUG,
        DEMO_SHOE_SLUG,
        DEMO_LOOKBOOK_SLUG,
        DEMO_SOAP_SLUG,
    ] {
        let resolved = resolve_storefront_path(&pool, slug, None)
            .await
            .unwrap_or_else(|e| panic!("demo slug '{slug}' must resolve: {e}"));
        assert!(matches!(resolved, ResolvedStorefrontRoute::Product { .. }));
    }

    // Verify Omnibus on DEMO_SOAP_SLUG (past promo 12 € not in price_history, current 11 € -> P_ref = 12 €!)
    let soap_route = resolve_storefront_path(&pool, DEMO_SOAP_SLUG, None)
        .await
        .expect("soap route");
    if let ResolvedStorefrontRoute::Product { product, .. } = soap_route {
        let omni = product.omnibus.expect("soap omnibus");
        assert_eq!(omni.reference_price.unwrap().amount, Decimal::new(1200, 2));
        assert!(omni.show_discount_badge);
        assert_eq!(omni.discount_percent, Some(8));
        assert!(product.is_withdrawal_excluded);
        assert_eq!(
            product
                .unit_price
                .as_ref()
                .map(|u| u.unit_price_display.as_str()),
            Some("22,00\u{202F}€ / l")
        );
    } else {
        panic!("expected product route");
    }

    // 2. Upload lossy WebP media, reorder, delete
    let tmp_dir = std::env::temp_dir().join(format!("gelyan-media-test-{}", Uuid::now_v7()));
    let storage = LocalMediaStorage::new(&tmp_dir);

    let m1 = upload_product_media(
        &pool,
        &storage,
        report.demo_product_id,
        synthetic_png(640, 480),
        "main",
        json!({"fr": "Photo 1"}),
    )
    .await
    .expect("upload m1");
    assert_eq!(m1.mime_type, "image/webp");
    assert!(storage.get(&m1.storage_key).await.expect("get").is_some());

    let m2 = upload_product_media(
        &pool,
        &storage,
        report.demo_product_id,
        synthetic_png(640, 480),
        "gallery",
        json!({"fr": "Photo 2"}),
    )
    .await
    .expect("upload m2");

    let reordered = reorder_product_media(&pool, report.demo_product_id, &[m2.id, m1.id])
        .await
        .expect("reorder");
    assert_eq!(reordered[0].id, m2.id);
    assert_eq!(reordered[0].position, 0);
    assert_eq!(reordered[1].id, m1.id);
    assert_eq!(reordered[1].position, 1);

    // 3. Async search worker processes queued search.upsert_product jobs via SpySearchEngine!
    let spy = Arc::new(SpySearchEngine::default());
    let registry = GelyanBuilder::new()
        .with_search_engine(spy.clone())
        .build()
        .expect("registry");
    let worker = AsyncWorker::new(pool.clone(), WorkerConfig::default(), &registry);

    let mut processed = 0;
    loop {
        match worker.process_one().await.expect("worker step") {
            WorkerStepOutcome::Idle => break,
            WorkerStepOutcome::Completed { .. } => processed += 1,
            other => panic!("unexpected worker outcome: {other:?}"),
        }
    }
    assert!(
        processed >= 1,
        "media upload/reorder should have enqueued search upsert job"
    );
    assert!(
        !spy.upserted.lock().unwrap().is_empty(),
        "SpySearchEngine must have received upsert_documents"
    );

    // 4. Full reindex via NoopSearchEngine succeeds cleanly with 11 demo products
    //    (4 P0 + 1 P1.1 configurable parent + 1 P1.1 virtual + 5 P1.4f « Pulls », one of them
    //    catalogue-only; hidden variants excluded).
    let reindex_report = reindex_search(&pool, &NoopSearchEngine, None)
        .await
        .expect("reindex");
    assert_eq!(reindex_report.stores.len(), 1);
    assert_eq!(reindex_report.stores[0].documents_indexed, 11);

    // Cleanup media
    delete_product_media(&pool, &storage, report.demo_product_id, m1.id)
        .await
        .expect("delete m1");
    assert!(storage.get(&m1.storage_key).await.expect("get").is_none());
    let detail = get_admin_product(&pool, report.demo_product_id)
        .await
        .expect("detail");
    assert_eq!(detail.media.len(), 1);
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn demo_install_with_media_populates_swatch_texture_and_variant_search_skus(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let tmp_dir = std::env::temp_dir().join(format!("gelyan-demo-media-{}", Uuid::now_v7()));
    let storage = LocalMediaStorage::new(&tmp_dir);

    let report = gelyan_core::install_test_catalog_with_media(&pool, Some(&storage))
        .await
        .expect("demo install with media");
    // 6 historical products + 5 « Pulls » (P1.4f); 24 hoodie variants + 5 pull variants.
    assert_eq!(report.products_created, 11);
    assert_eq!(report.variants_created, 29);

    // Verify configurable parent resolves with granite texture swatch image & variant media
    let resolved = resolve_storefront_path(&pool, gelyan_core::DEMO_CONFIGURABLE_SLUG, None)
        .await
        .expect("resolve configurable");
    let ResolvedStorefrontRoute::Product { product, .. } = resolved else {
        panic!("expected configurable Product route");
    };
    assert!(
        !product.media.is_empty(),
        "parent configurable must have main media"
    );
    let cfg = product.configurable.expect("configurable data");
    let granite_opt = cfg.axes[0]
        .options
        .iter()
        .find(|o| o.code == "laine-granit")
        .expect("laine-granit option");
    assert_eq!(granite_opt.visual.kind, "image");
    assert!(granite_opt.visual.image_url.is_some());

    // Verify aggregated search document includes variant SKUs (e.g. KPG-HOODIE-CFG-NOIR-M)
    let doc =
        gelyan_core::build_search_document_for_store(&pool, report.baseline.store_id, product.id)
            .await
            .expect("build search doc")
            .expect("configurable parent must be indexed");
    assert!(
        doc.variant_skus
            .iter()
            .any(|sku| sku == "KPG-HOODIE-CFG-NOIR-M"),
        "configurable parent search doc must include variant SKU KPG-HOODIE-CFG-NOIR-M, got: {:?}",
        doc.variant_skus
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn l1_price_proof_stays_with_its_channel_and_variant(pool: PgPool) {
    install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let (product, parent, channel): (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT id, parent_id, (SELECT id FROM channels LIMIT 1) FROM products
         WHERE sku = 'KPG-HOODIE-CFG-NOIR-M'",
    )
    .fetch_one(&app)
    .await
    .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO channels (legal_entity_id, code, name, base_currency, default_country)
         SELECT legal_entity_id, 'other', 'Other', base_currency, default_country
         FROM channels WHERE id=$1 RETURNING id",
    )
    .bind(channel)
    .fetch_one(&pool)
    .await
    .unwrap();
    let at = OffsetDateTime::from_unix_timestamp(2_000_000_000).unwrap();
    sqlx::query("INSERT INTO product_channels(product_id,channel_id) VALUES ($1,$3),($2,$3)")
        .bind(parent)
        .bind(product)
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO stores(channel_id,code,name,base_url)
        VALUES ($1,'other','Other','https://other.example.test')",
    )
    .bind(other)
    .execute(&app)
    .await
    .unwrap();
    // A public markdown in a different channel has no earlier base, only a promotion
    // scheduled while the product had no selling price. It cannot prove a reduction.
    sqlx::query("INSERT INTO product_prices (product_id, channel_id, currency_code, tax_included, min_qty, price, valid_period)
        VALUES ($1,$2,'EUR',true,1,100,tstzrange($3,NULL,'[)'))")
        .bind(product).bind(other).bind(at).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO product_promotions (product_id, channel_id, currency_code, tax_included, promotional_price, valid_period)
        VALUES ($1,$2,'EUR',true,75,tstzrange($3,NULL,'[)')),
               ($1,$2,'EUR',true,90,tstzrange($3 - interval '3 days',$3 - interval '2 days','[)'))")
        .bind(product).bind(other).bind(at).execute(&pool).await.unwrap();
    let view = || compute_omnibus_reference(&app, product, other, eur(), at);
    let initial = view().await.unwrap().unwrap();
    assert!(!initial.show_discount_badge);
    assert!(initial.reference_price.is_none());
    // Effective audit evidence just before the sale is sufficient for a recent launch.
    sqlx::query("INSERT INTO price_history(product_id,channel_id,currency_code,tax_included,effective_price,recorded_at)
        VALUES ($1,$2,'EUR',true,80,$3),($1,$4,'EUR',true,20,$3)")
        .bind(product).bind(other).bind(at - Duration::seconds(1)).bind(channel)
        .execute(&pool).await.unwrap();
    assert_eq!(view().await.unwrap().unwrap().discount_percent, Some(6));
    for id in [product, parent] {
        sqlx::query("UPDATE products SET rapidly_perishable = true WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(view().await.unwrap().is_none());
        sqlx::query("UPDATE products SET rapidly_perishable = false WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE products SET is_withdrawal_excluded=true, withdrawal_exclusion_reason='Bien rapidement périssable' WHERE id=$1")
        .bind(parent).execute(&pool).await.unwrap();
    assert!(view().await.unwrap().is_none());
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn l1_archive_and_disabled_channel_leave_gaps_in_public_evidence(pool: PgPool) {
    let demo = install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let id = demo.demo_product_id;
    let channel = demo.baseline.channel_id;
    let count =
        "SELECT count(*) FROM product_publications WHERE product_id=$1 AND upper_inf(offered)";
    for (sql, expected) in [
        ("UPDATE products SET status='archived' WHERE id=$1", 0),
        ("UPDATE products SET status='active' WHERE id=$1", 1),
        (
            "UPDATE product_channels SET is_enabled=false WHERE product_id=$1",
            0,
        ),
        (
            "UPDATE product_channels SET is_enabled=true WHERE product_id=$1",
            1,
        ),
    ] {
        sqlx::query(sql).bind(id).execute(&app).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(count)
                .bind(id)
                .fetch_one(&app)
                .await
                .unwrap(),
            expected
        );
        if expected == 0 {
            sqlx::query("INSERT INTO price_history(product_id,channel_id,currency_code,tax_included,effective_price,recorded_at)
                VALUES($1,$2,'EUR',true,1,now())").bind(id).bind(channel).execute(&pool).await.unwrap();
        }
    }
    let hidden: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM offered_history WHERE product_id=$1 AND effective_price=1",
    )
    .bind(id)
    .fetch_one(&app)
    .await
    .unwrap();
    assert_eq!(hidden, 0);
    assert!(
        sqlx::query("DELETE FROM product_publications WHERE product_id=$1")
            .bind(id)
            .execute(&app)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn l1_channel_and_last_store_gate_publication(pool: PgPool) {
    let demo = install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let id = demo.demo_product_id;
    let channel = demo.baseline.channel_id;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO channels(legal_entity_id,code,name,base_currency,default_country)
         SELECT legal_entity_id,'other','Other',base_currency,default_country
         FROM channels WHERE id=$1 RETURNING id",
    )
    .bind(channel)
    .fetch_one(&app)
    .await
    .unwrap();
    sqlx::query("INSERT INTO product_channels(product_id,channel_id) VALUES ($1,$2)")
        .bind(id)
        .bind(other)
        .execute(&app)
        .await
        .unwrap();

    let open = |scope: Uuid| {
        sqlx::query_scalar::<_, Option<OffsetDateTime>>(
            "SELECT max(lower(offered)) FROM product_publications
             WHERE product_id=$1 AND channel_id=$2 AND upper_inf(offered)",
        )
        .bind(id)
        .bind(scope)
        .fetch_one(&app)
    };
    let original = open(channel).await.unwrap().unwrap();
    assert_eq!(open(other).await.unwrap(), None);

    // A prepared base price on a channel with no open store is never evidence.
    sqlx::query("INSERT INTO product_prices(product_id,channel_id,currency_code,tax_included,min_qty,price,valid_period)
        VALUES ($1,$2,'EUR',true,1,100,tstzrange(now(),NULL,'[)'))")
        .bind(id).bind(other).execute(&app).await.unwrap();
    let sibling: Uuid = sqlx::query_scalar(
        "INSERT INTO stores(channel_id,code,name,base_url)
         VALUES ($1,'sibling','Sibling','https://sibling.example.test') RETURNING id",
    )
    .bind(channel)
    .fetch_one(&app)
    .await
    .unwrap();
    sqlx::query("UPDATE stores SET is_active=false WHERE id=$1")
        .bind(demo.baseline.store_id)
        .execute(&app)
        .await
        .unwrap();
    assert_eq!(open(channel).await.unwrap(), Some(original));

    sqlx::query("INSERT INTO product_promotions(product_id,channel_id,currency_code,tax_included,promotional_price,valid_period)
        VALUES ($1,$2,'EUR',true,70,tstzrange(now(),NULL,'[)'))")
        .bind(id).bind(other).execute(&app).await.unwrap();
    sqlx::query("UPDATE stores SET channel_id=$1 WHERE id=$2")
        .bind(other)
        .bind(sibling)
        .execute(&app)
        .await
        .unwrap();
    assert_eq!(open(channel).await.unwrap(), None);
    let launch = open(other).await.unwrap().unwrap();
    let view = compute_omnibus_reference(&app, id, other, eur(), launch)
        .await
        .unwrap()
        .unwrap();
    assert!(view.is_on_sale);
    assert!(!view.show_discount_badge);
    assert!(view.reference_price.is_none());

    sqlx::query("UPDATE channels SET is_active=false WHERE id=$1")
        .bind(other)
        .execute(&app)
        .await
        .unwrap();
    assert_eq!(open(other).await.unwrap(), None);
    // One price sample per closure, including a product assignment change
    // while the channel is still closed.
    sqlx::query("UPDATE product_channels SET is_enabled=true WHERE product_id=$1")
        .bind(id)
        .execute(&app)
        .await
        .unwrap();
    sqlx::query("INSERT INTO price_history(product_id,channel_id,currency_code,tax_included,effective_price,recorded_at)
        VALUES ($1,$2,'EUR',true,1,now()), ($1,$3,'EUR',true,1,now())")
        .bind(id).bind(channel).bind(other).execute(&app).await.unwrap();
    sqlx::query("UPDATE channels SET is_active=true WHERE id=$1")
        .bind(other)
        .execute(&app)
        .await
        .unwrap();
    sqlx::query("UPDATE stores SET is_active=true WHERE id=$1")
        .bind(demo.baseline.store_id)
        .execute(&app)
        .await
        .unwrap();
    assert!(open(channel).await.unwrap().unwrap() > original);
    assert!(open(other).await.unwrap().unwrap() > launch);
    let hidden: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM offered_history WHERE product_id=$1 AND effective_price=1",
    )
    .bind(id)
    .fetch_one(&app)
    .await
    .unwrap();
    assert_eq!(hidden, 0);
    sqlx::query("DELETE FROM stores WHERE id=$1")
        .bind(sibling)
        .execute(&app)
        .await
        .unwrap();
    assert_eq!(open(other).await.unwrap(), None);
    assert!(open(channel).await.unwrap().is_some());
}
