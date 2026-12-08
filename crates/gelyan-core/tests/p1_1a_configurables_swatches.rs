use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::{
    Arc,
    atomic::{AtomicI64, AtomicUsize, Ordering},
};

use gelyan_core::{
    AttributeSetItemInput, CreateAdminProductInput, CreateAttributeDefinitionInput,
    CreateAttributeOptionInput, CreateAttributeSetInput, CreateProductPriceInput,
    CreateProductPromotionInput, GenerateVariantAxisInput, GenerateVariantsInput,
    JOB_TYPE_SEARCH_UPSERT_PRODUCT, LocalMediaStorage, PlaceOrderInput, PricedVariantCandidate,
    ProductChannelInput, ProductCompletenessIssue, ProductInventoryInput, ProductTranslationInput,
    ResolvedStorefrontRoute, UpdateAdminProductInput, UpdateAttributeDefinitionInput,
    VariantAxisInput, VariantImageRule, VariantPriceRule, VariantStockRule, VariantWeightRule,
    add_cart_item, aggregate_configurable_price_pool, attach_product_variants,
    build_search_document_for_store, build_search_index_settings, cancel_order,
    compute_variant_combination_key, create_admin_product, create_attribute_definition,
    create_attribute_option, create_attribute_set, create_product_price, create_product_promotion,
    delete_attribute_definition, delete_attribute_option_swatch_image, delete_draft_product,
    detach_product_variant, generate_product_variants, get_admin_product, get_storefront_bootstrap,
    place_order, quote_cart_shipping_rates, resolve_storefront_path, seed_baseline,
    set_product_variant_axes, update_admin_product, update_attribute_definition,
    upload_attribute_option_swatch_image,
};
use gelyan_ext::{MediaStorage, ShippingCarrier, ShippingRateQuote, ShippingRateRequest};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, CurrencyCode, GelyanError, Money};
use image::{ImageFormat, Rgb, RgbImage};
use proptest::prelude::*;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("failed to build gelyan_app pool")
}

fn fr_addr(first: &str, last: &str) -> Address {
    Address {
        first_name: first.to_owned(),
        last_name: last.to_owned(),
        company: None,
        street_line1: "12 Rue de la Paix".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: Some("Île-de-France".to_owned()),
        postcode: "75002".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    }
}

fn synthetic_png_bytes(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut img = RgbImage::new(width, height);
    for (_, _, px) in img.enumerate_pixels_mut() {
        *px = Rgb(rgb);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png)
        .expect("encode png");
    out.into_inner()
}

struct TestCatalogCtx {
    channel_id: Uuid,
    store_id: Uuid,
    tax_class_id: Uuid,
    set_id: Uuid,
    color_attr_id: Uuid,
    size_attr_id: Uuid,
    noir_opt_id: Uuid,
}

async fn setup_apparel_catalog(pool: &PgPool) -> TestCatalogCtx {
    let seed = seed_baseline(pool).await.expect("seed baseline");
    let tax_class_id: Uuid =
        sqlx::query_scalar!("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(pool)
            .await
            .expect("standard tax class");

    let color_attr = create_attribute_definition(
        pool,
        &CreateAttributeDefinitionInput {
            code: "color".to_owned(),
            label_i18n: json!({"fr-FR": "Couleur", "en": "Color"}),
            data_type: "select".to_owned(),
            is_translatable: false,
            is_filterable: true,
            is_searchable: true,
            is_variant_axis: true,
            is_required: true,
            display_mode: Some("visual_swatch".to_owned()),
            update_preview_image: true,
            use_product_image_for_swatch: true,
            show_in_product_list: true,
            sort_order: 1,
        },
    )
    .await
    .expect("create color attr");

    let noir_opt = create_attribute_option(
        pool,
        color_attr.id,
        &CreateAttributeOptionInput {
            code: "noir".to_owned(),
            label_i18n: json!({"fr-FR": "Noir"}),
            swatch_type: "color".to_owned(),
            swatch_value: Some("#111".to_owned()), // normalized to #111111
            sort_order: 1,
        },
    )
    .await
    .expect("create noir option");
    assert_eq!(noir_opt.swatch_value.as_deref(), Some("#111111"));

    create_attribute_option(
        pool,
        color_attr.id,
        &CreateAttributeOptionInput {
            code: "granit".to_owned(),
            label_i18n: json!({"fr-FR": "Gris granit"}),
            swatch_type: "color".to_owned(),
            swatch_value: Some("#666666".to_owned()),
            sort_order: 2,
        },
    )
    .await
    .expect("create granit option");

    let size_attr = create_attribute_definition(
        pool,
        &CreateAttributeDefinitionInput {
            code: "size".to_owned(),
            label_i18n: json!({"fr-FR": "Taille", "en": "Size"}),
            data_type: "select".to_owned(),
            is_translatable: false,
            is_filterable: true,
            is_searchable: true,
            is_variant_axis: true,
            is_required: true,
            display_mode: Some("text_swatch".to_owned()),
            update_preview_image: false,
            use_product_image_for_swatch: false,
            show_in_product_list: false,
            sort_order: 2,
        },
    )
    .await
    .expect("create size attr");

    for (idx, (code, label)) in [("s", "S"), ("m", "M"), ("l", "L"), ("xxl", "XXL")]
        .into_iter()
        .enumerate()
    {
        create_attribute_option(
            pool,
            size_attr.id,
            &CreateAttributeOptionInput {
                code: code.to_owned(),
                label_i18n: json!({"fr-FR": label}),
                swatch_type: "text".to_owned(),
                swatch_value: Some(label.to_owned()),
                sort_order: idx as i32,
            },
        )
        .await
        .expect("create size option");
    }

    let set = create_attribute_set(
        pool,
        &CreateAttributeSetInput {
            code: "apparel_cfg".to_owned(),
            name: "Vêtements Configurables".to_owned(),
            items: vec![
                AttributeSetItemInput {
                    attribute_id: color_attr.id,
                    group_name: "general".to_owned(),
                    sort_order: 1,
                },
                AttributeSetItemInput {
                    attribute_id: size_attr.id,
                    group_name: "general".to_owned(),
                    sort_order: 2,
                },
            ],
        },
    )
    .await
    .expect("create apparel set");

    TestCatalogCtx {
        channel_id: seed.channel_id,
        store_id: seed.store_id,
        tax_class_id,
        set_id: set.id,
        color_attr_id: color_attr.id,
        size_attr_id: size_attr.id,
        noir_opt_id: noir_opt.id,
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn types_weight_and_configurable_direct_price_promo_stock_guards(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let ctx = setup_apparel_catalog(&pool).await;

    // 1. Virtual product with weight_grams is rejected
    let err = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            sku: "VIRT-WEIGHT-BAD".to_owned(),
            product_type: Some("virtual".to_owned()),
            attribute_set_id: ctx.set_id,
            tax_class_id: ctx.tax_class_id,
            status: "draft".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: Some(100),
            unit_measure: None,
            unit_quantity: None,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: None,
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({}),
            channels: vec![],
            translations: vec![],
            category_ids: vec![],
            inventory: None,
            initial_price: None,
        },
    )
    .await
    .expect_err("virtual with weight must fail");
    assert!(matches!(err, GelyanError::Validation { .. }));

    // 2. Virtual product without weight succeeds and defaults manage_stock = false
    let virt = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            sku: "VIRT-OK-01".to_owned(),
            product_type: Some("virtual".to_owned()),
            attribute_set_id: ctx.set_id,
            tax_class_id: ctx.tax_class_id,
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
                channel_id: ctx.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: ctx.store_id,
                name: "Atelier Privé".to_owned(),
                slug: "atelier-prive".to_owned(),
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
    .expect("create virtual product");
    assert_eq!(virt.product_type, "virtual");
    assert!(!virt.inventory.manage_stock);

    // 3. Configurable with direct price or inventory is rejected with configurable_managed_by_variants
    let err_price = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            sku: "CFG-BAD-PRICE".to_owned(),
            product_type: Some("configurable".to_owned()),
            attribute_set_id: ctx.set_id,
            tax_class_id: ctx.tax_class_id,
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
            channels: vec![],
            translations: vec![],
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
    .await
    .expect_err("configurable with inventory must fail");
    assert!(matches!(
        err_price,
        GelyanError::Validation { ref code, .. } if code == "configurable_managed_by_variants"
    ));

    // 4. Create valid configurable product and verify direct price/promo/stock services & DB triggers reject writes
    let cfg = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            sku: "CFG-HOODIE-01".to_owned(),
            product_type: Some("configurable".to_owned()),
            attribute_set_id: ctx.set_id,
            tax_class_id: ctx.tax_class_id,
            status: "draft".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: None,
            unit_measure: None,
            unit_quantity: None,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: Some(json!({
                "name": "Kopang Nordic Atelier",
                "address": "10 Rue du Nord, 75001 Paris",
                "email": "gpsr@kopang.example"
            })),
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({}),
            channels: vec![ProductChannelInput {
                channel_id: ctx.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: ctx.store_id,
                name: "Hoodie Essentiel".to_owned(),
                slug: "hoodie-essentiel".to_owned(),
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
    .expect("create configurable");
    assert!(
        cfg.completeness_issues
            .contains(&ProductCompletenessIssue::MissingActiveVariants)
    );

    let err_direct_price = create_product_price(
        &pool,
        cfg.id,
        &CreateProductPriceInput {
            channel_id: ctx.channel_id,
            customer_group_id: None,
            min_qty: Decimal::ONE,
            currency_code: CurrencyCode::EUR,
            tax_included: true,
            price: Decimal::from(50),
            valid_from: OffsetDateTime::now_utc(),
            valid_to: None,
            close_overlapping_open: true,
        },
    )
    .await
    .expect_err("direct price on configurable must fail");
    assert!(matches!(
        err_direct_price,
        GelyanError::Validation { ref code, .. } if code == "configurable_managed_by_variants"
    ));

    let err_direct_promo = create_product_promotion(
        &pool,
        cfg.id,
        &CreateProductPromotionInput {
            channel_id: ctx.channel_id,
            customer_group_id: None,
            currency_code: CurrencyCode::EUR,
            tax_included: true,
            promotional_price: Decimal::from(40),
            valid_from: OffsetDateTime::now_utc(),
            valid_to: Some(OffsetDateTime::now_utc() + Duration::days(7)),
        },
    )
    .await
    .expect_err("direct promo on configurable must fail");
    assert!(matches!(
        err_direct_promo,
        GelyanError::Validation { ref code, .. } if code == "configurable_managed_by_variants"
    ));

    // Direct SQL insert into inventory_items on configurable must be rejected by PostgreSQL trigger
    let db_inv_err = sqlx::query(
        "INSERT INTO inventory_items (product_id, source_code, quantity) VALUES ($1, 'default', 10)",
    )
    .bind(cfg.id)
    .execute(&pool)
    .await;
    assert!(
        db_inv_err.is_err(),
        "DB trigger must block inventory_items on configurable"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn hierarchy_and_variant_axes_triggers_and_restrict(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let ctx = setup_apparel_catalog(&pool).await;

    let parent = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            sku: "CFG-HIER-1".to_owned(),
            product_type: Some("configurable".to_owned()),
            attribute_set_id: ctx.set_id,
            tax_class_id: ctx.tax_class_id,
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
                channel_id: ctx.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: ctx.store_id,
                name: "Parent 1".to_owned(),
                slug: "parent-1".to_owned(),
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
    .expect("create parent");

    // Set valid variant axes
    set_product_variant_axes(
        &pool,
        parent.id,
        &[
            VariantAxisInput {
                attribute_id: ctx.color_attr_id,
                position: 0,
            },
            VariantAxisInput {
                attribute_id: ctx.size_attr_id,
                position: 1,
            },
        ],
    )
    .await
    .expect("set variant axes");

    // Disabling is_variant_axis on color while used in product_variant_axes must fail with 409
    let err_disable = update_attribute_definition(
        &pool,
        ctx.color_attr_id,
        &UpdateAttributeDefinitionInput {
            is_variant_axis: Some(false),
            ..Default::default()
        },
    )
    .await
    .expect_err("cannot unset is_variant_axis while used");
    assert!(matches!(
        err_disable,
        GelyanError::Conflict { ref code, .. } if code == "attribute_used_as_variant_axis"
    ));

    // Deleting color attribute while used as variant axis must fail with 409
    let err_del_attr = delete_attribute_definition(&pool, ctx.color_attr_id)
        .await
        .expect_err("cannot delete attribute used as axis");
    assert!(matches!(
        err_del_attr,
        GelyanError::Conflict { ref code, .. } if code == "attribute_used_as_variant_axis"
    ));

    // Self-parenting rejected by DB trigger
    let self_parent = sqlx::query(
        "UPDATE products SET parent_id = id, variant_combination_key = 'x=y' WHERE id = $1",
    )
    .bind(parent.id)
    .execute(&pool)
    .await;
    assert!(self_parent.is_err());

    // Changing attribute_set_id on configurable while axes exist must fail with 409
    let other_set = create_attribute_set(
        &pool,
        &CreateAttributeSetInput {
            code: "other_set".to_owned(),
            name: "Other Set".to_owned(),
            items: vec![],
        },
    )
    .await
    .expect("other set");

    let err_set = update_admin_product(
        &pool,
        parent.id,
        &UpdateAdminProductInput {
            attribute_set_id: Some(other_set.id),
            ..Default::default()
        },
    )
    .await
    .expect_err("cannot change attribute_set_id while axes exist");
    assert!(matches!(
        err_set,
        GelyanError::Conflict { ref code, .. } if code == "attribute_set_locked_by_variants"
    ));

    // Non-select attribute rejected by product_variant_axes trigger
    let text_attr = create_attribute_definition(
        &pool,
        &CreateAttributeDefinitionInput {
            code: "material_note".to_owned(),
            label_i18n: json!({"fr-FR": "Matière"}),
            data_type: "text".to_owned(),
            ..Default::default()
        },
    )
    .await
    .expect("create text attr");
    let db_axis_err = sqlx::query(
        "INSERT INTO product_variant_axes (product_id, attribute_id, position) VALUES ($1, $2, 2)",
    )
    .bind(parent.id)
    .bind(text_attr.id)
    .execute(&pool)
    .await;
    assert!(db_axis_err.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_attach_and_idempotent_generate(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let ctx = setup_apparel_catalog(&pool).await;

    let parent = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            sku: "CFG-CONC".to_owned(),
            product_type: Some("configurable".to_owned()),
            attribute_set_id: ctx.set_id,
            tax_class_id: ctx.tax_class_id,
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
                channel_id: ctx.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: ctx.store_id,
                name: "Hoodie Concurrency".to_owned(),
                slug: "hoodie-concurrency".to_owned(),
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
    .expect("create parent");

    set_product_variant_axes(
        &pool,
        parent.id,
        &[
            VariantAxisInput {
                attribute_id: ctx.color_attr_id,
                position: 0,
            },
            VariantAxisInput {
                attribute_id: ctx.size_attr_id,
                position: 1,
            },
        ],
    )
    .await
    .expect("set axes");

    // Two standalone simple products with the exact same (noir, s) combination
    let mut cands = Vec::new();
    for i in 1..=2 {
        let p = create_admin_product(
            &pool,
            &CreateAdminProductInput {
                sku: format!("CAND-NOIR-S-{i}"),
                product_type: Some("simple".to_owned()),
                attribute_set_id: ctx.set_id,
                tax_class_id: ctx.tax_class_id,
                status: "draft".to_owned(),
                visibility: "not_visible".to_owned(),
                weight_grams: Some(350),
                unit_measure: None,
                unit_quantity: None,
                is_withdrawal_excluded: false,
                withdrawal_exclusion_reason: None,
                gpsr_manufacturer: None,
                gpsr_eu_responsible: None,
                gpsr_safety_warnings_i18n: None,
                attributes: json!({"color": "noir", "size": "s"}),
                channels: vec![ProductChannelInput {
                    channel_id: ctx.channel_id,
                    is_enabled: true,
                }],
                translations: vec![ProductTranslationInput {
                    store_id: ctx.store_id,
                    name: format!("Cand {i}"),
                    slug: format!("cand-noir-s-{i}"),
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
        .expect("create cand");
        cands.push(p.id);
    }

    // Race both attaches concurrently on the same parent & combination
    let c0 = [cands[0]];
    let c1 = [cands[1]];
    let (r1, r2) = tokio::join!(
        attach_product_variants(&pool, parent.id, &c0),
        attach_product_variants(&pool, parent.id, &c1),
    );

    let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
    assert_eq!(ok_count, 1, "exactly one racer must succeed");
    let err = r1.err().or_else(|| r2.err()).expect("one must fail");
    assert!(matches!(
        err,
        GelyanError::Conflict { ref code, .. } if code == "variant_combination_conflict"
    ));

    // Deleting draft configurable with attached child must fail with 409 configurable_has_variants
    let del_err = delete_draft_product(&pool, None, parent.id)
        .await
        .expect_err("cannot delete parent with attached children");
    assert!(matches!(
        del_err,
        GelyanError::Conflict { ref code, .. } if code == "configurable_has_variants"
    ));

    // Re-running generate with (noir) x (s, m) skips existing (noir, s) and creates only (noir, m)
    let gen_out = generate_product_variants(
        &pool,
        None,
        parent.id,
        &GenerateVariantsInput {
            axes: vec![
                GenerateVariantAxisInput {
                    attribute_id: ctx.color_attr_id,
                    position: 0,
                    option_codes: vec!["noir".to_owned()],
                },
                GenerateVariantAxisInput {
                    attribute_id: ctx.size_attr_id,
                    position: 1,
                    option_codes: vec!["s".to_owned(), "m".to_owned()],
                },
            ],
            variant_product_type: "simple".to_owned(),
            default_status: "draft".to_owned(),
            default_visibility: "not_visible".to_owned(),
            price_rule: VariantPriceRule::Single {
                price: Decimal::from(79),
                tax_included: true,
                currency_code: CurrencyCode::EUR,
            },
            stock_rule: VariantStockRule::Single {
                quantity: Decimal::from(10),
                manage_stock: true,
                allow_backorder: false,
                low_stock_threshold: Some(Decimal::from(2)),
            },
            weight_rule: VariantWeightRule::Single { weight_grams: 450 },
            image_rule: VariantImageRule::None,
            overrides: vec![],
        },
    )
    .await
    .expect("generate variants");
    assert_eq!(gen_out.skipped_existing_count, 1);
    assert_eq!(gen_out.created_variants.len(), 1);
    assert_eq!(
        gen_out.created_variants[0]
            .option_values
            .get("size")
            .map(String::as_str),
        Some("m")
    );
}

struct FailingStorage<'a> {
    storage: &'a LocalMediaStorage,
    writes: AtomicUsize,
}

#[async_trait::async_trait]
impl MediaStorage for FailingStorage<'_> {
    async fn put(&self, key: &str, bytes: Vec<u8>, mime_type: &str) -> Result<(), GelyanError> {
        if self.writes.fetch_add(1, Ordering::Relaxed) == 1 {
            return Err(GelyanError::Internal {
                message: "injected test write failure".to_owned(),
            });
        }
        self.storage.put(key, bytes, mime_type).await
    }
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        self.storage.get(key).await
    }
    async fn delete(&self, key: &str) -> Result<(), GelyanError> {
        self.storage.delete(key).await
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn swatch_image_upload_generates_64w_128w_webp_avif_and_cleans_up(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let ctx = setup_apparel_catalog(&pool).await;

    let tmp_dir = std::env::temp_dir().join(format!("gelyan-swatch-test-{}", Uuid::now_v7()));
    let storage = LocalMediaStorage::new(&tmp_dir);

    let png = synthetic_png_bytes(300, 200, [20, 40, 80]);
    let opt = upload_attribute_option_swatch_image(
        &pool,
        &storage,
        ctx.color_attr_id,
        ctx.noir_opt_id,
        png,
    )
    .await
    .expect("upload swatch image");

    assert_eq!(opt.swatch_type, "image");
    let key = opt.swatch_value.clone().expect("storage key");
    assert!(key.starts_with("swatches/") && key.ends_with(".webp"));
    assert_eq!(opt.swatch_image_variants.len(), 4);
    assert!(
        opt.swatch_image_variants
            .iter()
            .any(|v| v.format == "webp" && v.width == 64 && v.height == 64)
    );
    assert!(
        opt.swatch_image_variants
            .iter()
            .any(|v| v.format == "avif" && v.width == 64 && v.height == 64)
    );
    assert!(
        opt.swatch_image_variants
            .iter()
            .any(|v| v.format == "webp" && v.width == 128 && v.height == 128)
    );
    assert!(
        opt.swatch_image_variants
            .iter()
            .any(|v| v.format == "avif" && v.width == 128 && v.height == 128)
    );

    // All blobs exist on disk
    assert!(storage.get(&key).await.expect("get primary").is_some());
    for v in &opt.swatch_image_variants {
        let rel = v.url.trim_start_matches("/media/");
        assert!(storage.get(rel).await.expect("get variant").is_some());
    }

    let failing = FailingStorage {
        storage: &storage,
        writes: AtomicUsize::new(0),
    };
    assert!(
        upload_attribute_option_swatch_image(
            &pool,
            &failing,
            ctx.color_attr_id,
            ctx.noir_opt_id,
            synthetic_png_bytes(140, 180, [3, 5, 6]),
        )
        .await
        .is_err()
    );
    let saved: Option<String> =
        sqlx::query_scalar("SELECT swatch_value FROM attribute_options WHERE id = $1")
            .bind(ctx.noir_opt_id)
            .fetch_one(&pool)
            .await
            .expect("saved swatch");
    assert_eq!(saved.as_deref(), Some(key.as_str()));
    assert!(
        storage
            .get(&key)
            .await
            .expect("published primary remains readable")
            .is_some()
    );

    let replaced = upload_attribute_option_swatch_image(
        &pool,
        &storage,
        ctx.color_attr_id,
        ctx.noir_opt_id,
        synthetic_png_bytes(200, 300, [80, 40, 20]),
    )
    .await
    .expect("replace image");
    assert_ne!(replaced.swatch_value.as_deref(), Some(key.as_str()));
    assert!(storage.get(&key).await.expect("old primary").is_none());
    for candidate in opt.swatch_image_variants {
        let key = candidate.url.trim_start_matches("/media/");
        assert!(storage.get(key).await.expect("old blob").is_none());
    }

    let cleared =
        delete_attribute_option_swatch_image(&pool, &storage, ctx.color_attr_id, ctx.noir_opt_id)
            .await
            .expect("delete swatch image");
    assert_eq!(cleared.swatch_type, "text");
    assert!(cleared.swatch_value.is_none());
    assert!(cleared.swatch_image_variants.is_empty());
    for candidate in replaced.swatch_image_variants {
        let key = candidate.url.trim_start_matches("/media/");
        assert!(storage.get(key).await.expect("new blob").is_none());
    }
    let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
}

struct RecordingCarrier(AtomicI64);

#[async_trait::async_trait]
impl ShippingCarrier for RecordingCarrier {
    fn code(&self) -> &'static str {
        "recording"
    }
    fn title(&self) -> &'static str {
        "Recording test carrier"
    }

    async fn quote_rates(
        &self,
        request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        self.0.store(request.total_weight_grams, Ordering::Relaxed);
        Ok(Vec::new())
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn end_to_end_configurable_pricing_omnibus_gpsr_cart_virtual_checkout_and_search(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let ctx = setup_apparel_catalog(&pool).await;

    // 1. Create active configurable parent with GPSR + Art. L221-28 exclusion = false
    let parent = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            sku: "KPG-HOODIE-CFG".to_owned(),
            product_type: Some("configurable".to_owned()),
            attribute_set_id: ctx.set_id,
            tax_class_id: ctx.tax_class_id,
            status: "draft".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: None,
            unit_measure: None,
            unit_quantity: None,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: Some(json!({
                "name": "Kopang Nordic SARL",
                "address": "10 Rue du Nord, 75001 Paris",
                "email": "gpsr@kopang.example"
            })),
            gpsr_eu_responsible: Some(json!({
                "name": "Kopang EU Rep",
                "address": "12 Avenue Europe, 67000 Strasbourg",
                "email": "eu-rep@kopang.example"
            })),
            gpsr_safety_warnings_i18n: None,
            attributes: json!({}),
            channels: vec![ProductChannelInput {
                channel_id: ctx.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: ctx.store_id,
                name: "Hoodie Essentiel Kopang".to_owned(),
                slug: "hoodie-essentiel-kopang".to_owned(),
                short_description: Some("Coton lourd 420g".to_owned()),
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
    .expect("create active configurable");

    // Set axes then activate parent (0 active variants -> still hidden on storefront & search)
    set_product_variant_axes(
        &pool,
        parent.id,
        &[
            VariantAxisInput {
                attribute_id: ctx.color_attr_id,
                position: 0,
            },
            VariantAxisInput {
                attribute_id: ctx.size_attr_id,
                position: 1,
            },
        ],
    )
    .await
    .expect("set axes on parent");
    update_admin_product(
        &pool,
        parent.id,
        &UpdateAdminProductInput {
            status: Some("active".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("activate configurable parent");

    // With 0 active priced variants: /resolve returns 404 and search returns Ok(None)
    let resolve_empty = resolve_storefront_path(&pool, "hoodie-essentiel-kopang", None).await;
    assert!(matches!(resolve_empty, Err(GelyanError::NotFound { .. })));
    assert!(
        build_search_document_for_store(&pool, ctx.store_id, parent.id)
            .await
            .expect("search doc")
            .is_none()
    );

    // 2. Generate 2 active variants: (noir, s) = 79€ qty 5, (granit, s) = 89€ qty 0 (OOS)
    let generated = generate_product_variants(
        &pool,
        None,
        parent.id,
        &GenerateVariantsInput {
            axes: vec![
                GenerateVariantAxisInput {
                    attribute_id: ctx.color_attr_id,
                    position: 0,
                    option_codes: vec!["noir".to_owned(), "granit".to_owned()],
                },
                GenerateVariantAxisInput {
                    attribute_id: ctx.size_attr_id,
                    position: 1,
                    option_codes: vec!["s".to_owned()],
                },
            ],
            variant_product_type: "simple".to_owned(),
            default_status: "active".to_owned(),
            default_visibility: "not_visible".to_owned(),
            price_rule: VariantPriceRule::ByAttribute {
                attribute_id: ctx.color_attr_id,
                values: BTreeMap::from([
                    ("noir".to_owned(), Decimal::from(79)),
                    ("granit".to_owned(), Decimal::from(89)),
                ]),
                tax_included: true,
                currency_code: CurrencyCode::EUR,
            },
            stock_rule: VariantStockRule::ByAttribute {
                attribute_id: ctx.color_attr_id,
                values: BTreeMap::from([
                    ("noir".to_owned(), Decimal::from(5)),
                    ("granit".to_owned(), Decimal::from(0)),
                ]),
                manage_stock: true,
                allow_backorder: false,
                low_stock_threshold: None,
            },
            weight_rule: VariantWeightRule::Single { weight_grams: 420 },
            image_rule: VariantImageRule::None,
            overrides: vec![],
        },
    )
    .await
    .expect("generate variants");
    assert_eq!(generated.created_variants.len(), 2);

    let noir_v = generated
        .created_variants
        .iter()
        .find(|v| v.option_values.get("color").map(String::as_str) == Some("noir"))
        .expect("noir variant");
    let granit_v = generated
        .created_variants
        .iter()
        .find(|v| v.option_values.get("color").map(String::as_str) == Some("granit"))
        .expect("granit variant");

    // 3. Hidden `not_visible` variant must 404 on /resolve and return None in Meilisearch
    let noir_detail = get_admin_product(&pool, noir_v.id)
        .await
        .expect("noir detail");
    let noir_slug = &noir_detail.translations[0].slug;
    assert!(matches!(
        resolve_storefront_path(&pool, noir_slug, None).await,
        Err(GelyanError::NotFound { .. })
    ));
    assert!(
        build_search_document_for_store(&pool, ctx.store_id, noir_v.id)
            .await
            .expect("hidden variant search")
            .is_none()
    );
    // Variant inherits GPSR manufacturer from parent in admin_product_health & AdminProductDetail
    assert!(
        !noir_detail
            .completeness_issues
            .contains(&ProductCompletenessIssue::MissingGpsrManufacturer)
    );
    assert_eq!(
        noir_detail
            .inherited_gpsr
            .as_ref()
            .and_then(|g| g.gpsr_manufacturer.as_ref())
            .and_then(|m| m.get("name"))
            .and_then(|v| v.as_str()),
        Some("Kopang Nordic SARL")
    );

    // 4. Add a promo on the OOS variant (granit: 59€) — must NOT trigger sale badge on parent while noir is in stock!
    create_product_promotion(
        &pool,
        granit_v.id,
        &CreateProductPromotionInput {
            channel_id: ctx.channel_id,
            customer_group_id: None,
            currency_code: CurrencyCode::EUR,
            tax_included: true,
            promotional_price: Decimal::from(59),
            valid_from: OffsetDateTime::now_utc(),
            valid_to: Some(OffsetDateTime::now_utc() + Duration::days(7)),
        },
    )
    .await
    .expect("promo on OOS granit");

    // Resolve parent on Storefront: only noir (79€) is in stock, so parent price = 79€, has_price_range = false, omnibus = None!
    let resolved = resolve_storefront_path(&pool, "hoodie-essentiel-kopang", None)
        .await
        .expect("resolve configurable");
    let ResolvedStorefrontRoute::Product { product, .. } = resolved else {
        panic!("expected product route");
    };
    assert_eq!(
        product.price.amount,
        Decimal::from_str("79.00").expect("dec")
    );
    assert!(product.omnibus.is_none());
    let cfg_data = product.configurable.expect("configurable data");
    assert!(!cfg_data.has_price_range);
    assert_eq!(cfg_data.axes.len(), 2);
    assert_eq!(cfg_data.variants.len(), 2);
    // Per-variant GPSR inheritance on Storefront
    assert_eq!(
        cfg_data.variants[0]
            .gpsr_manufacturer
            .as_ref()
            .and_then(|m| m.get("name"))
            .and_then(|v| v.as_str()),
        Some("Kopang Nordic SARL")
    );
    // Bootstrap exposes swatch_config & list_swatches on featured configurable
    let boot = get_storefront_bootstrap(&pool, None)
        .await
        .expect("bootstrap");
    assert!(boot.swatch_config.show_out_of_stock_variants);
    let card = boot
        .featured_products
        .iter()
        .find(|p| p.id == parent.id)
        .expect("parent in featured");
    assert!(card.list_swatches.is_some());

    // 5. Meilisearch settings & parent document aggregation
    let settings = build_search_index_settings(&pool).await.expect("settings");
    let sku_idx = settings
        .searchable_attributes
        .iter()
        .position(|s| s == "sku")
        .expect("sku in searchable");
    assert_eq!(settings.searchable_attributes[sku_idx + 1], "variant_skus");
    assert!(
        settings
            .filterable_attributes
            .contains(&"product_type".to_owned())
    );

    let doc = build_search_document_for_store(&pool, ctx.store_id, parent.id)
        .await
        .expect("build doc")
        .expect("parent indexed");
    assert_eq!(doc.product_type, "configurable");
    assert_eq!(doc.variant_skus.len(), 2);
    assert!(doc.in_stock);
    assert!(doc.list_swatches.is_some());

    // 6. Cart rejects direct configurable add with 422 configurable_requires_variant
    let cart_err = add_cart_item(&pool, None, None, parent.id, Decimal::ONE, json!({}))
        .await
        .expect_err("adding configurable directly must fail");
    assert!(matches!(
        cart_err,
        GelyanError::Validation { ref code, .. } if code == "configurable_requires_variant"
    ));

    // 7. Add concrete variant to cart -> enriched with parent_* & selected_options, place order -> immutable snapshot
    let cart_res = add_cart_item(&pool, None, None, noir_v.id, Decimal::ONE, json!({}))
        .await
        .expect("add noir variant");
    assert_eq!(cart_res.cart.items.len(), 1);
    let line = &cart_res.cart.items[0];
    assert_eq!(line.parent_product_id, Some(parent.id));
    assert_eq!(line.parent_name.as_deref(), Some("Hoodie Essentiel Kopang"));
    assert_eq!(line.parent_path.as_deref(), Some("hoodie-essentiel-kopang"));
    assert_eq!(line.selected_options.len(), 2);

    let bank = BankTransferProvider::demo();
    let token = cart_res.cart_token.expect("cart token");
    let jobs_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs WHERE job_type = $1 AND payload->>'product_id' = $2",
    )
    .bind(JOB_TYPE_SEARCH_UPSERT_PRODUCT)
    .bind(parent.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("parent jobs before checkout");
    let placed = place_order(
        &pool,
        &PlaceOrderInput {
            cart_token: token,
            customer_email: "buyer@example.fr".to_owned(),
            customer_first_name: "Jean".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: fr_addr("Jean", "Dupont"),
            shipping_address: Some(fr_addr("Jean", "Dupont")),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            expected_grand_total: cart_res.cart.grand_total,
            terms_accepted: true,
            terms_version: "2026-v1".to_owned(),
        },
        &bank,
    )
    .await
    .expect("place order for variant");

    // Verify immutable order_items.attributes_snapshot contains parent_* & selected_options & effective_gpsr
    let snapshot: serde_json::Value = sqlx::query_scalar!(
        "SELECT attributes_snapshot FROM order_items WHERE order_id = $1",
        placed.order_id,
    )
    .fetch_one(&pool)
    .await
    .expect("order item snapshot");
    assert_eq!(snapshot["parent_sku"].as_str(), Some("KPG-HOODIE-CFG"));
    assert_eq!(
        snapshot["selected_options"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        snapshot["effective_gpsr"]["manufacturer"]["name"].as_str(),
        Some("Kopang Nordic SARL")
    );

    // Verify PlaceOrder propagated search.upsert_product for parent_id
    let parent_jobs: i64 = sqlx::query_scalar!(
        r#"
        SELECT COUNT(*) AS "count!"
        FROM async_jobs
        WHERE job_type = $1 AND payload->>'product_id' = $2
        "#,
        JOB_TYPE_SEARCH_UPSERT_PRODUCT,
        parent.id.to_string(),
    )
    .fetch_one(&pool)
    .await
    .expect("count parent jobs");
    assert_eq!(parent_jobs, jobs_before + 1);

    // Cancel order & dissociate archived variant -> frees combination while preserving order history!
    cancel_order(&pool, placed.order_id, Some("Test cancel"), None)
        .await
        .expect("cancel order");
    update_admin_product(
        &pool,
        noir_v.id,
        &UpdateAdminProductInput {
            status: Some("archived".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("archive noir variant");
    detach_product_variant(&pool, parent.id, noir_v.id)
        .await
        .expect("detach archived variant");

    // Order item still intact & replacement variant with (noir, s) can now be attached!
    let replacement = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            sku: "KPG-HOODIE-NOIR-S-V2".to_owned(),
            product_type: Some("simple".to_owned()),
            attribute_set_id: ctx.set_id,
            tax_class_id: ctx.tax_class_id,
            status: "active".to_owned(),
            visibility: "not_visible".to_owned(),
            weight_grams: Some(420),
            unit_measure: None,
            unit_quantity: None,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: None,
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({"color": "noir", "size": "s"}),
            channels: vec![ProductChannelInput {
                channel_id: ctx.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: ctx.store_id,
                name: "Replacement Noir S".to_owned(),
                slug: "replacement-noir-s".to_owned(),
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
    .expect("create replacement");
    attach_product_variants(&pool, parent.id, &[replacement.id])
        .await
        .expect("attach replacement to freed combination");

    let persisted_after_detach: serde_json::Value =
        sqlx::query_scalar("SELECT attributes_snapshot FROM order_items WHERE order_id = $1")
            .bind(placed.order_id)
            .fetch_one(&pool)
            .await
            .expect("immutable snapshot after detach");
    assert_eq!(persisted_after_detach, snapshot);

    // 8. 100% virtual checkout without shipping_address or shipping_method_code
    let virt = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            sku: "KPG-WORKSHOP-VIRT".to_owned(),
            product_type: Some("virtual".to_owned()),
            attribute_set_id: ctx.set_id,
            tax_class_id: ctx.tax_class_id,
            status: "active".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: None,
            unit_measure: None,
            unit_quantity: None,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: None,
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({"color": "noir", "size": "s"}),
            channels: vec![ProductChannelInput {
                channel_id: ctx.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: ctx.store_id,
                name: "Atelier Numérique".to_owned(),
                slug: "atelier-numerique".to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({}),
            }],
            category_ids: vec![],
            inventory: None,
            initial_price: Some(CreateProductPriceInput {
                channel_id: ctx.channel_id,
                customer_group_id: None,
                min_qty: Decimal::ONE,
                currency_code: CurrencyCode::EUR,
                tax_included: true,
                price: Decimal::from(45),
                valid_from: OffsetDateTime::now_utc(),
                valid_to: None,
                close_overlapping_open: true,
            }),
        },
    )
    .await
    .expect("create active virtual product");

    let virt_cart = add_cart_item(&pool, None, None, virt.id, Decimal::ONE, json!({}))
        .await
        .expect("add virtual to cart");
    assert!(!virt_cart.cart.requires_shipping);
    let recorder = Arc::new(RecordingCarrier(AtomicI64::new(-1)));
    let carriers: [Arc<dyn ShippingCarrier>; 1] = [recorder.clone()];
    let token = virt_cart.cart_token.as_deref().expect("virtual cart token");
    assert!(
        quote_cart_shipping_rates(&pool, token, &carriers)
            .await
            .expect("virtual quotes")
            .is_empty()
    );
    assert_eq!(
        recorder.0.load(Ordering::Relaxed),
        -1,
        "virtual checkout does not call a carrier"
    );

    let mixed = add_cart_item(&pool, None, None, virt.id, Decimal::from(3), json!({}))
        .await
        .expect("virtual line in mixed cart");
    let mixed_token = mixed.cart_token.expect("mixed token");
    let mixed = add_cart_item(
        &pool,
        Some(&mixed_token),
        None,
        granit_v.id,
        Decimal::TWO,
        json!({}),
    )
    .await
    .expect("physical line in mixed cart");
    assert!(mixed.cart.requires_shipping);
    quote_cart_shipping_rates(&pool, &mixed_token, &carriers)
        .await
        .expect("mixed quotes");
    assert_eq!(
        recorder.0.load(Ordering::Relaxed),
        i64::from(granit_v.weight_grams.expect("physical weight")) * 2
    );

    let virtual_checkout = PlaceOrderInput {
        cart_token: virt_cart.cart_token.expect("token"),
        customer_email: "virtual@example.fr".to_owned(),
        customer_first_name: "Alice".to_owned(),
        customer_last_name: "Martin".to_owned(),
        billing_address: fr_addr("Alice", "Martin"),
        shipping_address: None,
        buyer_company_name: None,
        buyer_siren: None,
        buyer_vat_number: None,
        payment_provider_code: "bank_transfer".to_owned(),
        expected_grand_total: Money::new(
            Decimal::from_str("45.00").expect("dec"),
            CurrencyCode::EUR,
        ),
        terms_accepted: true,
        terms_version: "2026-v1".to_owned(),
    };
    let virt_order = place_order(&pool, &virtual_checkout, &bank)
        .await
        .expect("100% virtual order without shipping must succeed");
    assert_eq!(
        virt_order.grand_total.amount,
        Decimal::from_str("45.00").expect("dec")
    );
    let virt_cart = add_cart_item(&pool, None, None, virt.id, Decimal::ONE, json!({}))
        .await
        .expect("new virtual cart");
    let mut stale_shipping = fr_addr("Alice", "Martin");
    stale_shipping.country_code = "BE".to_owned();
    stale_shipping.postcode = "1000".to_owned();
    let virt_order = place_order(
        &pool,
        &PlaceOrderInput {
            cart_token: virt_cart.cart_token.expect("token"),
            shipping_address: Some(stale_shipping),
            ..virtual_checkout
        },
        &bank,
    )
    .await
    .expect("virtual checkout ignores a persisted opposite destination");
    let destination: (Option<String>, Option<serde_json::Value>, Option<String>, Decimal) = sqlx::query_as(
        "SELECT vat_destination_country, shipping_address_snapshot, shipping_method_code, shipping_incl_tax FROM orders WHERE id = $1"
    ).bind(virt_order.order_id).fetch_one(&pool).await.expect("stored virtual destination");
    assert_eq!(
        destination,
        (Some("FR".to_owned()), None, None, Decimal::ZERO)
    );
}

// ============================================================================
// Property Tests (`proptest`) — Spec §10.2
// ============================================================================

proptest! {
    #[test]
    fn prop_variant_combination_key_order_invariant_and_injective(
        entries in prop::collection::btree_map(any::<u128>(), "[a-z0-9][a-z0-9_-]{0,63}", 1..=4),
        other_entries in prop::collection::btree_map(any::<u128>(), "[a-z0-9][a-z0-9_-]{0,63}", 1..=4),
        order in any::<[u32; 4]>(),
    ) {
        let forward: Vec<(Uuid, &str)> = entries
            .iter()
            .map(|(k, v)| (Uuid::from_u128(*k), v.as_str()))
            .collect();
        let mut indices: Vec<_> = (0..forward.len()).collect();
        indices.sort_by_key(|index| order[*index]);
        let reordered: Vec<_> = indices.into_iter().map(|index| forward[index]).collect();

        let key_fwd = compute_variant_combination_key(&forward);
        prop_assert_eq!(&key_fwd, &compute_variant_combination_key(&reordered));

        let other: Vec<(Uuid, &str)> = other_entries
            .iter()
            .map(|(k, v)| (Uuid::from_u128(*k), v.as_str()))
            .collect();
        let key_other = compute_variant_combination_key(&other);
        if entries != other_entries {
            prop_assert_ne!(key_fwd, key_other);
        } else {
            prop_assert_eq!(key_fwd, key_other);
        }
    }

    #[test]
    fn prop_configurable_price_pool_invariants(
        raw in prop::collection::vec((0_i64..=100_000_i64, prop::option::of(0_i64..=100_000_i64), any::<bool>()), 0..=20)
    ) {
        let candidates: Vec<PricedVariantCandidate> = raw
            .into_iter()
            .enumerate()
            .map(|(i, (base, promotion, in_stock))| PricedVariantCandidate {
                id: Uuid::from_u128(i as u128 + 1),
                effective_price: Decimal::new(promotion.unwrap_or(base).min(base), 2),
                in_stock,
            })
            .collect();

        let actual = aggregate_configurable_price_pool(&candidates);
        if candidates.is_empty() {
            prop_assert!(actual.is_none());
            return Ok(());
        }
        let agg = actual.expect("non-empty pool");
        let any_in_stock = candidates.iter().any(|c| c.in_stock);
        prop_assert_eq!(agg.in_stock, any_in_stock);

        let pool: Vec<&PricedVariantCandidate> = if any_in_stock {
            candidates.iter().filter(|c| c.in_stock).collect()
        } else {
            candidates.iter().collect()
        };
        let expected_min = pool.iter().map(|c| c.effective_price).min().expect("min");
        let expected_max = pool.iter().map(|c| c.effective_price).max().expect("max");
        prop_assert_eq!(agg.min_effective_price, expected_min);
        prop_assert_eq!(agg.max_effective_price, expected_max);
        let expected_id = pool.iter().filter(|c| c.effective_price == expected_min).map(|c| c.id).min();
        prop_assert_eq!(Some(agg.min_variant_id), expected_id);
        prop_assert_eq!(agg.has_price_range, expected_min < expected_max);
    }
}
