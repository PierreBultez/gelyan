#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 4 Lot C integration tests on native PostgreSQL 18+:
//! - `tax_rules` CRUD, `WITHOUT OVERLAPS`, `ON DELETE RESTRICT`
//! - Region + postcode precedence & EN 16931 `tax_classes` (`S`/`E`/`Z`)
//! - EU OSS €10,000 distance-sales counter (exclusions: MC/DOM/Canaries/CH/unpaid, inclusion: NI `GB BT*`,
//!   80% warning, 100% alert, Art. 59c(4) crossing-cart rule, `fixed_gross` vs `fixed_net`, opt-in)
//! - Art. 293 B CGI prospective toggle + multi-rate (20% + 5.5%) `tax_breakdown_snapshot`.

use std::str::FromStr;

use gelyan_core::{
    CONFIG_TAX_EU_CROSS_BORDER_POLICY, CONFIG_TAX_OSS_OPTED_IN, CORE_MODULE_ID, ConfigService,
    ConfigValueUpdate, ConfirmBankTransferInput, CreateTaxRuleInput, DEMO_LOOKBOOK_SKU,
    DEMO_PRODUCT_SKU, MasterKey, OssAlertLevel, PlaceOrderInput, TaxRuleListFilter,
    UpdateTaxRuleInput, add_cart_item, confirm_bank_transfer, core_config_sections,
    create_tax_rule, delete_tax_rule, get_admin_order_detail, install_test_catalog,
    list_oss_status, list_tax_classes, list_tax_rules, place_order, seed_baseline,
    update_cart_destination, update_legal_entity_tax_regime, update_tax_rule,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, CurrencyCode, GelyanError, Money, Scope, VatCategoryCode};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use time::macros::datetime;
use uuid::Uuid;

/// Build a pool where EVERY connection runs `SET ROLE gelyan_app`, so the code under test is
/// exercised with the least-privilege runtime grants (`checkout-and-payment-state-machine.md §8`).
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

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn address(country_code: &str, postcode: &str, region: Option<&str>) -> Address {
    Address {
        first_name: "Claire".to_owned(),
        last_name: "Dupont".to_owned(),
        company: None,
        street_line1: "12 rue des Lilas".to_owned(),
        street_line2: None,
        city: "Testville".to_owned(),
        region: region.map(str::to_owned),
        postcode: postcode.to_owned(),
        country_code: country_code.to_owned(),
        phone: None,
    }
}

async fn insert_test_product(
    pool: &PgPool,
    channel_id: Uuid,
    store_id: Uuid,
    tax_class_code: &str,
    sku: &str,
    price_ttc: &str,
) -> Uuid {
    let attr_set_id: Uuid =
        sqlx::query_scalar("SELECT id FROM attribute_sets WHERE code = 'default'")
            .fetch_one(pool)
            .await
            .expect("default attribute set");
    let tax_class_id: Uuid = sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = $1")
        .bind(tax_class_code)
        .fetch_one(pool)
        .await
        .expect("tax class");

    let product_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO products (sku, product_type, attribute_set_id, tax_class_id, status, visibility)
        VALUES ($1, 'simple', $2, $3, 'active', 'catalog_search')
        RETURNING id
        "#,
    )
    .bind(sku)
    .bind(attr_set_id)
    .bind(tax_class_id)
    .fetch_one(pool)
    .await
    .expect("insert product");

    sqlx::query(
        "INSERT INTO product_channels (product_id, channel_id, is_enabled) VALUES ($1, $2, TRUE)",
    )
    .bind(product_id)
    .bind(channel_id)
    .execute(pool)
    .await
    .expect("product_channels");

    let slug = sku.to_ascii_lowercase();
    sqlx::query(
        "INSERT INTO product_translations (product_id, store_id, name, slug) VALUES ($1, $2, $3, $4)",
    )
    .bind(product_id)
    .bind(store_id)
    .bind(format!("Product {sku}"))
    .bind(&slug)
    .execute(pool)
    .await
    .expect("product_translations");

    sqlx::query(
        r#"
        INSERT INTO product_prices (product_id, channel_id, currency_code, min_qty, tax_included, price, valid_period)
        VALUES ($1, $2, 'EUR', 1, TRUE, $3, tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)'))
        "#,
    )
    .bind(product_id)
    .bind(channel_id)
    .bind(dec(price_ttc))
    .execute(pool)
    .await
    .expect("product_prices");

    sqlx::query(
        "INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty, manage_stock, allow_backorder) VALUES ($1, 'default', 500, 0, TRUE, FALSE)",
    )
    .bind(product_id)
    .execute(pool)
    .await
    .expect("inventory_items");

    product_id
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn tax_rules_crud_enforces_without_overlaps_and_on_delete_restrict(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let _seeded = seed_baseline(&pool).await.expect("seed");

    let classes = list_tax_classes(&pool, None).await.expect("tax classes");
    let prod_std = classes
        .iter()
        .find(|c| c.code == "product_standard")
        .expect("product_standard");
    assert_eq!(prod_std.vat_category_code.as_deref(), Some("S"));

    let prod_exempt = classes
        .iter()
        .find(|c| c.code == "product_exempt")
        .expect("product_exempt");
    assert_eq!(prod_exempt.vat_category_code.as_deref(), Some("E"));
    assert!(prod_exempt.exemption_mention.is_some());

    let cust_retail = classes
        .iter()
        .find(|c| c.code == "customer_retail")
        .expect("customer_retail");

    // 1. Create DE 19% rule over [2025-01-01, 2026-01-01)
    let r1 = create_tax_rule(
        &pool,
        &CreateTaxRuleInput {
            product_tax_class_id: prod_std.id,
            customer_tax_class_id: cust_retail.id,
            country_code: "DE".to_owned(),
            region_code: String::new(),
            postcode_pattern: String::new(),
            rate: dec("19.0000"),
            name: "DE MwSt 2025".to_owned(),
            priority: 0,
            valid_from: datetime!(2025-01-01 00:00:00 UTC),
            valid_to: Some(datetime!(2026-01-01 00:00:00 UTC)),
        },
    )
    .await
    .expect("create r1");
    assert_eq!(r1.rate, "19.0000");

    // 2. Overlapping DE rule MUST fail with 409 tax_rule_overlap (PostgreSQL 18 WITHOUT OVERLAPS)
    let overlap_err = create_tax_rule(
        &pool,
        &CreateTaxRuleInput {
            product_tax_class_id: prod_std.id,
            customer_tax_class_id: cust_retail.id,
            country_code: "DE".to_owned(),
            region_code: String::new(),
            postcode_pattern: String::new(),
            rate: dec("20.0000"),
            name: "DE MwSt Overlap".to_owned(),
            priority: 0,
            valid_from: datetime!(2025-06-01 00:00:00 UTC),
            valid_to: None,
        },
    )
    .await
    .expect_err("overlapping tax rule must be rejected");
    assert!(matches!(
        overlap_err,
        GelyanError::Conflict { ref code, .. } if code == "tax_rule_overlap"
    ));

    // 3. Adjacent half-open [2026-01-01, NULL) MUST succeed cleanly
    let r2 = create_tax_rule(
        &pool,
        &CreateTaxRuleInput {
            product_tax_class_id: prod_std.id,
            customer_tax_class_id: cust_retail.id,
            country_code: "DE".to_owned(),
            region_code: String::new(),
            postcode_pattern: String::new(),
            rate: dec("19.0000"),
            name: "DE MwSt 2026+".to_owned(),
            priority: 0,
            valid_from: datetime!(2026-01-01 00:00:00 UTC),
            valid_to: None,
        },
    )
    .await
    .expect("adjacent non-overlapping rule must succeed");
    assert!(r2.valid_to.is_none());

    // 4. Positive rate on exempt tax class MUST be rejected
    let mismatch_err = create_tax_rule(
        &pool,
        &CreateTaxRuleInput {
            product_tax_class_id: prod_exempt.id,
            customer_tax_class_id: cust_retail.id,
            country_code: "DE".to_owned(),
            region_code: String::new(),
            postcode_pattern: String::new(),
            rate: dec("19.0000"),
            name: "Invalid exempt with 19%".to_owned(),
            priority: 0,
            valid_from: datetime!(2026-01-01 00:00:00 UTC),
            valid_to: None,
        },
    )
    .await
    .expect_err("positive rate on E class must be rejected");
    assert!(matches!(mismatch_err, GelyanError::Validation { .. }));

    // 5. ON DELETE RESTRICT prevents deleting a country or tax_class referenced by tax_rules
    let del_country_err = sqlx::query("DELETE FROM countries WHERE code = 'DE'")
        .execute(&pool)
        .await
        .expect_err("ON DELETE RESTRICT must protect countries referenced by tax_rules");
    assert!(del_country_err.to_string().contains("foreign key"));

    let del_class_err = sqlx::query("DELETE FROM tax_classes WHERE id = $1")
        .bind(prod_std.id)
        .execute(&pool)
        .await
        .expect_err("ON DELETE RESTRICT must protect tax_classes referenced by tax_rules");
    assert!(del_class_err.to_string().contains("foreign key"));

    // 6. Update & Delete
    let updated = update_tax_rule(
        &pool,
        r2.id,
        &UpdateTaxRuleInput {
            rate: Some(dec("19.5000")),
            name: Some("DE MwSt Updated".to_owned()),
            priority: Some(5),
            valid_from: None,
            valid_to: None,
        },
    )
    .await
    .expect("update r2");
    assert_eq!(updated.rate, "19.5000");
    assert_eq!(updated.priority, 5);

    let listed = list_tax_rules(
        &pool,
        &TaxRuleListFilter {
            country_code: Some("DE".to_owned()),
            ..TaxRuleListFilter::default()
        },
    )
    .await
    .expect("list DE tax rules");
    assert_eq!(listed.len(), 2);

    delete_tax_rule(&pool, r1.id).await.expect("delete r1");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn tax_rule_precedence_and_en16931_tax_class_categories(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seeded = seed_baseline(&pool).await.expect("seed");
    let classes = list_tax_classes(&pool, None).await.expect("classes");
    let prod_std = classes
        .iter()
        .find(|c| c.code == "product_standard")
        .unwrap();
    let cust_retail = classes
        .iter()
        .find(|c| c.code == "customer_retail")
        .unwrap();

    // Add Corsica-like postcode prefix rule (`20*` -> 10%) and exact postcode (`20000` -> 2.1%) on FR
    create_tax_rule(
        &pool,
        &CreateTaxRuleInput {
            product_tax_class_id: prod_std.id,
            customer_tax_class_id: cust_retail.id,
            country_code: "FR".to_owned(),
            region_code: String::new(),
            postcode_pattern: "20*".to_owned(),
            rate: dec("10.0000"),
            name: "FR Corse 10%".to_owned(),
            priority: 0,
            valid_from: datetime!(2020-01-01 00:00:00 UTC),
            valid_to: None,
        },
    )
    .await
    .expect("create 20* rule");

    create_tax_rule(
        &pool,
        &CreateTaxRuleInput {
            product_tax_class_id: prod_std.id,
            customer_tax_class_id: cust_retail.id,
            country_code: "FR".to_owned(),
            region_code: String::new(),
            postcode_pattern: "20000".to_owned(),
            rate: dec("2.1000"),
            name: "FR Ajaccio Exact 2.1%".to_owned(),
            priority: 0,
            valid_from: datetime!(2020-01-01 00:00:00 UTC),
            valid_to: None,
        },
    )
    .await
    .expect("create 20000 exact rule");

    let std_product = insert_test_product(
        &pool,
        seeded.channel_id,
        seeded.store_id,
        "product_standard",
        "PRECEDENCE-STD",
        "120.00",
    )
    .await;

    let cart = add_cart_item(&pool, None, None, std_product, Decimal::ONE, json!({}))
        .await
        .expect("add std");
    let token = cart.cart_token.expect("token");
    // Default FR empty postcode -> 20%
    assert_eq!(cart.cart.tax_breakdown[0].rate, "20.0000");

    // 20200 matches `20*` -> 10%
    let bastia = update_cart_destination(&pool, Some(&token), None, "FR", Some("20200"))
        .await
        .expect("dest 20200");
    assert_eq!(bastia.cart.tax_breakdown[0].rate, "10.0000");

    // 20000 matches exact `20000` over `20*` -> 2.1%
    let ajaccio = update_cart_destination(&pool, Some(&token), None, "FR", Some("20000"))
        .await
        .expect("dest 20000");
    assert_eq!(ajaccio.cart.tax_breakdown[0].rate, "2.1000");

    // Product with `product_exempt` emits category `E` with DB exemption mention & reason code
    let exempt_product = insert_test_product(
        &pool,
        seeded.channel_id,
        seeded.store_id,
        "product_exempt",
        "EXEMPT-ART261",
        "50.00",
    )
    .await;
    let exempt_cart = add_cart_item(&pool, None, None, exempt_product, Decimal::ONE, json!({}))
        .await
        .expect("add exempt");
    assert_eq!(exempt_cart.cart.tax_amount.amount, dec("0.00"));
    assert_eq!(
        exempt_cart.cart.tax_breakdown[0].vat_category_code,
        VatCategoryCode::E
    );
    assert_eq!(
        exempt_cart.cart.tax_breakdown[0]
            .exemption_reason_code
            .as_deref(),
        Some("VATEX-EU-132")
    );
    assert!(
        exempt_cart.cart.tax_breakdown[0]
            .exemption_mention
            .as_deref()
            .is_some_and(|m| m.contains("261"))
    );

    // Zero-rated `product_zero_rated` (`Z`) emits category `Z` without exemption mention
    let z_class_id: Uuid = sqlx::query_scalar(
        "INSERT INTO tax_classes (code, name, class_type, vat_category_code) VALUES ('product_zero_rated', 'Zero Rated', 'product', 'Z') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("insert Z class");
    create_tax_rule(
        &pool,
        &CreateTaxRuleInput {
            product_tax_class_id: z_class_id,
            customer_tax_class_id: cust_retail.id,
            country_code: "FR".to_owned(),
            region_code: String::new(),
            postcode_pattern: String::new(),
            rate: dec("0.0000"),
            name: "FR Zero-rated 0%".to_owned(),
            priority: 0,
            valid_from: datetime!(2020-01-01 00:00:00 UTC),
            valid_to: None,
        },
    )
    .await
    .expect("create Z rule");
    let z_product = insert_test_product(
        &pool,
        seeded.channel_id,
        seeded.store_id,
        "product_zero_rated",
        "ZERO-RATED-1",
        "40.00",
    )
    .await;
    let z_cart = add_cart_item(&pool, None, None, z_product, Decimal::ONE, json!({}))
        .await
        .expect("add zero-rated");
    assert_eq!(
        z_cart.cart.tax_breakdown[0].vat_category_code,
        VatCategoryCode::Z
    );
    assert!(z_cart.cart.tax_breakdown[0].exemption_mention.is_none());
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn eu_oss_threshold_tracker_crossing_cart_fixed_gross_fixed_net_and_exclusions(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seeded = seed_baseline(&pool).await.expect("seed");
    let classes = list_tax_classes(&pool, None).await.expect("classes");
    let prod_std = classes
        .iter()
        .find(|c| c.code == "product_standard")
        .unwrap();
    let cust_retail = classes
        .iter()
        .find(|c| c.code == "customer_retail")
        .unwrap();

    // Provision DE 19% VAT rule for OSS destination calculations
    create_tax_rule(
        &pool,
        &CreateTaxRuleInput {
            product_tax_class_id: prod_std.id,
            customer_tax_class_id: cust_retail.id,
            country_code: "DE".to_owned(),
            region_code: String::new(),
            postcode_pattern: String::new(),
            rate: dec("19.0000"),
            name: "DE MwSt Standard 19%".to_owned(),
            priority: 0,
            valid_from: datetime!(2020-01-01 00:00:00 UTC),
            valid_to: None,
        },
    )
    .await
    .expect("create DE 19% rule");

    // Product priced at 120.00 EUR TTC (100.00 EUR HT at 20% FR VAT)
    let item_120 = insert_test_product(
        &pool,
        seeded.channel_id,
        seeded.store_id,
        "product_standard",
        "OSS-ITEM-120",
        "120.00",
    )
    .await;
    // High-value item: 4800.00 EUR TTC (= 4000.00 EUR HT at 20% FR VAT)
    let item_4800 = insert_test_product(
        &pool,
        seeded.channel_id,
        seeded.store_id,
        "product_standard",
        "OSS-ITEM-4800",
        "4800.00",
    )
    .await;

    let provider = BankTransferProvider::demo();

    // Helper to place & confirm a paid order to any destination
    let place_paid = |product_id: Uuid, qty: i64, country: &'static str, postcode: &'static str| {
        let pool = pool.clone();
        let provider = provider.clone();
        async move {
            let added = add_cart_item(&pool, None, None, product_id, Decimal::from(qty), json!({}))
                .await
                .expect("add");
            let token = added.cart_token.expect("token");
            let updated =
                update_cart_destination(&pool, Some(&token), None, country, Some(postcode))
                    .await
                    .expect("dest");
            let expected_total = updated.cart.grand_total;
            let addr = address(country, postcode, None);
            let placed = place_order(
                &pool,
                &PlaceOrderInput {
                    pricing_revision: None,
                    cart_token: token,
                    customer_email: "eu@example.invalid".to_owned(),
                    customer_first_name: "Claire".to_owned(),
                    customer_last_name: "Dupont".to_owned(),
                    billing_address: addr.clone(),
                    shipping_address: Some(addr),
                    buyer_company_name: None,
                    buyer_siren: None,
                    buyer_vat_number: None,
                    payment_provider_code: "bank_transfer".to_owned(),
                    terms_accepted: true,
                    terms_version: "v1.0-fr".to_owned(),
                    expected_grand_total: expected_total,
                },
                &provider,
            )
            .await
            .expect("place order");
            confirm_bank_transfer(
                &pool,
                placed.order_id,
                &ConfirmBankTransferInput {
                    received_amount: expected_total,
                    bank_reference: Some(format!("VIR-OSS-{}", placed.order_number)),
                    received_at: None,
                    comment: None,
                    admin_id: None,
                },
            )
            .await
            .expect("confirm wire");
            placed.order_id
        }
    };

    // 1. Excluded sales MUST add 0.00 EUR to the EU OSS counter:
    //    - Monaco (`MC`, domestic FR equivalent)
    //    - Guadeloupe (`GP`, DOM export G)
    //    - Canary Islands (`ES 35001`, excluded EU postal zone G)
    //    - Switzerland (`CH`, non-EU export G)
    let _ = place_paid(item_4800, 1, "MC", "98000").await;
    let _ = place_paid(item_4800, 1, "GP", "97100").await;
    let _ = place_paid(item_4800, 1, "ES", "35001").await;
    let _ = place_paid(item_4800, 1, "CH", "1201").await;

    let oss_after_excluded = list_oss_status(&pool).await.expect("oss status");
    assert_eq!(
        oss_after_excluded[0].current_year_total_eur.amount,
        dec("0.00")
    );
    assert_eq!(oss_after_excluded[0].alert_level, OssAlertLevel::None);
    assert!(!oss_after_excluded[0].oss_active);

    // 2. Below €10,000, FR -> DE B2C pays FR 20% VAT!
    let de_below = add_cart_item(&pool, None, None, item_120, Decimal::ONE, json!({}))
        .await
        .expect("add 120");
    let de_tok = de_below.cart_token.expect("tok");
    let de_below_cart = update_cart_destination(&pool, Some(&de_tok), None, "DE", Some("10115"))
        .await
        .expect("dest DE");
    assert_eq!(de_below_cart.cart.tax_breakdown[0].rate, "20.0000");

    // 3. Qualifying sales: 1 × DE (4,000 HT) + 1 × Northern Ireland GB BT1 1AA (4,000 HT) = 8,000 HT -> Warning80!
    let _ = place_paid(item_4800, 1, "DE", "10115").await;
    let _ = place_paid(item_4800, 1, "GB", "BT1 1AA").await;

    let oss_80 = list_oss_status(&pool).await.expect("oss 80");
    assert_eq!(oss_80[0].current_year_total_eur.amount, dec("8000.00"));
    assert_eq!(oss_80[0].qualifying_orders_current_year, 2);
    assert_eq!(oss_80[0].percent_of_threshold, "80.00");
    assert_eq!(oss_80[0].alert_level, OssAlertLevel::Warning80);
    assert!(!oss_80[0].oss_active);

    // 4. Add 1,950 HT (2,340 TTC via 19.5? Use 19 × 120 TTC = 1,900 HT -> total 9,900 HT, still < 10,000)
    let _ = place_paid(item_120, 19, "DE", "10115").await;
    let oss_9900 = list_oss_status(&pool).await.expect("oss 9900");
    assert_eq!(oss_9900[0].current_year_total_eur.amount, dec("9900.00"));
    assert!(!oss_9900[0].oss_active);

    // 5. Art. 59c(4) crossing-cart rule: cart of 2 × 120 TTC (= 200 HT) pushes 9,900 + 200 = 10,100 > 10,000!
    //    MUST immediately switch to DE 19% VAT under default `fixed_gross`:
    //    240.00 TTC -> B = round(240 / 1.19) = 201.68 HT, V = 38.32 VAT!
    let cross_added = add_cart_item(&pool, None, None, item_120, Decimal::from(2), json!({}))
        .await
        .expect("add crossing cart");
    let cross_tok = cross_added.cart_token.expect("cross tok");
    let cross_de_gross =
        update_cart_destination(&pool, Some(&cross_tok), None, "DE", Some("10115"))
            .await
            .expect("dest DE crossing");
    assert_eq!(cross_de_gross.cart.tax_breakdown[0].rate, "19.0000");
    assert_eq!(cross_de_gross.cart.grand_total.amount, dec("240.00"));
    assert_eq!(cross_de_gross.cart.subtotal_excl_tax.amount, dec("201.68"));
    assert_eq!(cross_de_gross.cart.tax_amount.amount, dec("38.32"));

    // 6. Switch channel policy to `fixed_net` via declarative ConfigService -> same cart becomes
    //    200.00 HT + 38.00 DE 19% VAT = 238.00 TTC!
    let cfg = ConfigService::new(pool.clone(), MasterKey::generate(), core_config_sections())
        .expect("config service");
    cfg.update_values(
        Scope::Channel(seeded.channel_id),
        &[ConfigValueUpdate {
            module_id: CORE_MODULE_ID.to_owned(),
            path: CONFIG_TAX_EU_CROSS_BORDER_POLICY.to_owned(),
            value: Some(json!("fixed_net")),
            inherit: false,
        }],
    )
    .await
    .expect("set fixed_net");

    let cross_de_net = update_cart_destination(&pool, Some(&cross_tok), None, "DE", Some("10115"))
        .await
        .expect("dest DE fixed_net");
    assert_eq!(cross_de_net.cart.tax_breakdown[0].rate, "19.0000");
    assert_eq!(cross_de_net.cart.subtotal_excl_tax.amount, dec("200.00"));
    assert_eq!(cross_de_net.cart.tax_amount.amount, dec("38.00"));
    assert_eq!(cross_de_net.cart.grand_total.amount, dec("238.00"));

    // 7. Confirming the crossing order pushes S_curr > 10,000 -> Exceeded100 & oss_active = true
    let _ = place_paid(item_120, 2, "DE", "10115").await;
    let oss_exceeded = list_oss_status(&pool).await.expect("oss exceeded");
    assert!(oss_exceeded[0].current_year_total_eur.amount > dec("10000.00"));
    assert_eq!(oss_exceeded[0].alert_level, OssAlertLevel::Exceeded100);
    assert!(oss_exceeded[0].oss_active);

    // 8. Voluntary `tax.oss_opted_in` is a legal-entity-wide election (`m16`): it is refused at
    //    Channel scope and accepted at Global scope so every channel stays consistent.
    let channel_err = cfg
        .update_values(
            Scope::Channel(seeded.channel_id),
            &[ConfigValueUpdate {
                module_id: CORE_MODULE_ID.to_owned(),
                path: CONFIG_TAX_OSS_OPTED_IN.to_owned(),
                value: Some(json!(true)),
                inherit: false,
            }],
        )
        .await
        .expect_err("oss_opted_in must not be configurable per channel");
    assert!(matches!(
        channel_err,
        gelyan_types::GelyanError::Validation { ref code, .. } if code == "invalid_config_scope"
    ));
    cfg.update_values(
        Scope::Global,
        &[ConfigValueUpdate {
            module_id: CORE_MODULE_ID.to_owned(),
            path: CONFIG_TAX_OSS_OPTED_IN.to_owned(),
            value: Some(json!(true)),
            inherit: false,
        }],
    )
    .await
    .expect("set oss_opted_in");
    let oss_optin = list_oss_status(&pool).await.expect("oss opted in");
    assert!(oss_optin[0].oss_opted_in);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn art_293_b_exemption_prospective_toggle_and_multi_rate_breakdown_snapshot(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let report = install_test_catalog(&pool).await.expect("demo install");
    let provider = BankTransferProvider::demo();

    let hoodie_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_PRODUCT_SKU)
        .fetch_one(&pool)
        .await
        .expect("hoodie");
    let lookbook_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_LOOKBOOK_SKU)
        .fetch_one(&pool)
        .await
        .expect("lookbook");

    // 1. Multi-rate basket (20% hoodie 89.90 + 5.5% lookbook 18.00 = 107.90 TTC)
    let c1 = add_cart_item(&pool, None, None, hoodie_id, Decimal::ONE, json!({}))
        .await
        .expect("add hoodie");
    let tok1 = c1.cart_token.expect("tok1");
    let c2 = add_cart_item(
        &pool,
        Some(&tok1),
        None,
        lookbook_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("add lookbook");
    assert_eq!(c2.cart.tax_breakdown.len(), 2);
    assert_eq!(c2.cart.tax_breakdown[0].rate, "20.0000");
    assert_eq!(c2.cart.tax_breakdown[1].rate, "5.5000");
    assert_eq!(c2.cart.grand_total.amount, dec("107.90"));

    let fr_addr = address("FR", "75001", None);
    let order_normal = place_order(
        &pool,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: tok1,
            customer_email: "multi@example.invalid".to_owned(),
            customer_first_name: "Claire".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: fr_addr.clone(),
            shipping_address: Some(fr_addr.clone()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: c2.cart.grand_total,
        },
        &provider,
    )
    .await
    .expect("place normal order");

    let detail_normal = get_admin_order_detail(&pool, order_normal.order_id)
        .await
        .expect("normal detail");
    assert_eq!(detail_normal.tax_breakdown_snapshot.len(), 2);
    for (entry, original) in detail_normal
        .tax_breakdown_snapshot
        .iter()
        .zip(&c2.cart.tax_breakdown)
    {
        assert_eq!(&entry.snapshot, original);
        assert_eq!(
            entry.taxable_amount_display,
            Money::new(dec(&original.taxable_amount), CurrencyCode::EUR)
                .display_for_locale_with_minor_units("fr-FR", 2)
        );
        assert_eq!(
            entry.vat_amount_display,
            Money::new(dec(&original.vat_amount), CurrencyCode::EUR)
                .display_for_locale_with_minor_units("fr-FR", 2)
        );
    }
    assert_eq!(
        detail_normal.tax_breakdown_snapshot[1].rate_display,
        "5,5\u{202F}%"
    );

    // 2. Enable Art. 293 B CGI franchise on the legal entity (rejecting blank mention first!)
    let bad_293b =
        update_legal_entity_tax_regime(&pool, report.baseline.legal_entity_id, true, Some("   "))
            .await
            .expect_err("blank Art. 293 B mention must be rejected");
    assert!(matches!(bad_293b, GelyanError::Validation { .. }));

    let mention = "TVA non applicable, art. 293 B du CGI";
    let toggled =
        update_legal_entity_tax_regime(&pool, report.baseline.legal_entity_id, true, Some(mention))
            .await
            .expect("enable 293 B");
    assert!(toggled.is_vat_exempt);

    // 3. New cart under Art. 293 B charges 0% VAT, keeps catalog price intact, emits single E group
    let c_exempt = add_cart_item(&pool, None, None, hoodie_id, Decimal::ONE, json!({}))
        .await
        .expect("add under 293 B");
    let tok_exempt = c_exempt.cart_token.expect("tok_exempt");
    assert!(c_exempt.cart.is_vat_exempt);
    assert_eq!(c_exempt.cart.tax_amount.amount, dec("0.00"));
    assert_eq!(c_exempt.cart.subtotal_excl_tax.amount, dec("89.90"));
    assert_eq!(c_exempt.cart.grand_total.amount, dec("89.90"));
    assert_eq!(c_exempt.cart.tax_breakdown.len(), 1);
    assert_eq!(
        c_exempt.cart.tax_breakdown[0].vat_category_code,
        VatCategoryCode::E
    );
    assert_eq!(
        c_exempt.cart.tax_breakdown[0]
            .exemption_reason_code
            .as_deref(),
        Some("VATEX-FR-FRANCHISE")
    );
    assert_eq!(
        c_exempt.cart.tax_breakdown[0].exemption_mention.as_deref(),
        Some(mention)
    );

    let order_exempt = place_order(
        &pool,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: tok_exempt,
            customer_email: "exempt@example.invalid".to_owned(),
            customer_first_name: "Claire".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: fr_addr.clone(),
            shipping_address: Some(fr_addr),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: c_exempt.cart.grand_total,
        },
        &provider,
    )
    .await
    .expect("place 293 B order");

    // 4. Switch back to VAT-registered (prospective only!): historical 293 B & normal orders stay untouched!
    update_legal_entity_tax_regime(&pool, report.baseline.legal_entity_id, false, None)
        .await
        .expect("disable 293 B");

    let detail_exempt = get_admin_order_detail(&pool, order_exempt.order_id)
        .await
        .expect("exempt order detail");
    assert_eq!(detail_exempt.tax_amount.amount, dec("0.00"));
    assert_eq!(
        detail_exempt.tax_breakdown_snapshot[0]
            .snapshot
            .vat_category_code,
        VatCategoryCode::E
    );
    assert_eq!(
        detail_exempt.tax_breakdown_snapshot[0]
            .snapshot
            .exemption_mention
            .as_deref(),
        Some(mention)
    );
    assert_eq!(
        detail_exempt.contract_snapshot["seller"]["is_vat_exempt"],
        json!(true)
    );

    // The historical exempt sale is invoiced and credited after the VAT regime changes.
    let paid = confirm_bank_transfer(
        &pool,
        order_exempt.order_id,
        &ConfirmBankTransferInput {
            received_amount: order_exempt.grand_total,
            bank_reference: None,
            received_at: None,
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect("confirm exempt sale after regime change");
    let invoice = gelyan_core::list_order_invoices(&pool, paid.id)
        .await
        .expect("invoices")
        .remove(0);
    let invoice = gelyan_core::get_invoice(&pool, invoice.id)
        .await
        .expect("frozen VAT invoice");
    assert_eq!(invoice.seller_snapshot["is_vat_exempt"], true);
    assert_eq!(
        invoice.tax_breakdown_snapshot[0]["exemption_reason_code"],
        "VATEX-FR-FRANCHISE"
    );

    let classes = list_tax_classes(&pool, None).await.expect("classes");
    let standard = classes
        .iter()
        .find(|class| class.code == "product_standard")
        .unwrap();
    let registry = gelyan_ext::GelyanBuilder::new().build().expect("registry");
    let credit = gelyan_core::create_credit_memo(
        &pool,
        &registry,
        paid.id,
        &gelyan_core::CreateCreditMemoInput {
            invoice_id: invoice.id,
            items: vec![gelyan_core::CreditMemoItemInput {
                order_item_id: paid.items[0].id,
                qty: Decimal::ONE,
                return_to_stock: false,
            }],
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: Some(gelyan_core::CreditMemoAdjustmentInput {
                amount_excl_tax: dec("-1"),
                label: "Retained fee".to_owned(),
                tax_class_id: Some(standard.id),
            }),
            refund_mode: gelyan_core::RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: None,
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .expect("credit preserves Art. 293 B on explicit adjustment");
    assert_eq!(credit.adjustment_tax_rate, Decimal::ZERO);
    assert_eq!(credit.adjustment_tax_amount, Decimal::ZERO);
    assert_eq!(
        credit.tax_breakdown_snapshot[0]["exemption_reason_code"],
        "VATEX-FR-FRANCHISE"
    );

    let detail_normal_after = get_admin_order_detail(&pool, order_normal.order_id)
        .await
        .expect("normal order unchanged");
    assert_eq!(detail_normal_after.tax_breakdown_snapshot.len(), 2);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn credit_memo_oss_reversal_uses_paris_issuance_year(owner: PgPool) {
    use gelyan_core::{
        CreateCreditMemoInput, CreditMemoAdjustmentInput, RefundMode, create_credit_memo,
        list_order_invoices, tax::compute_oss_totals_tx,
    };

    let app = connect_as_gelyan_app(&owner).await;
    let seeded = seed_baseline(&app).await.expect("seed");
    let classes = list_tax_classes(&app, None).await.expect("tax classes");
    let standard = classes
        .iter()
        .find(|class| class.code == "product_standard")
        .unwrap();
    let retail = classes
        .iter()
        .find(|class| class.code == "customer_retail")
        .unwrap();
    create_tax_rule(
        &app,
        &CreateTaxRuleInput {
            product_tax_class_id: standard.id,
            customer_tax_class_id: retail.id,
            country_code: "DE".to_owned(),
            region_code: String::new(),
            postcode_pattern: String::new(),
            rate: dec("19.00"),
            name: "DE VAT".to_owned(),
            priority: 0,
            valid_from: datetime!(2020-01-01 00:00:00 UTC),
            valid_to: None,
        },
    )
    .await
    .expect("destination rule");

    let product = insert_test_product(
        &app,
        seeded.channel_id,
        seeded.store_id,
        "product_standard",
        "CROSS-YEAR-OSS",
        "120.00",
    )
    .await;
    let token = add_cart_item(&app, None, None, product, dec("101"), json!({}))
        .await
        .expect("cart")
        .cart_token
        .unwrap();
    let cart = update_cart_destination(&app, Some(&token), None, "DE", Some("10115"))
        .await
        .expect("German checkout");
    assert_eq!(cart.cart.tax_breakdown[0].rate, "19.0000");
    let destination = address("DE", "10115", None);
    let order = place_order(
        &app,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: token,
            customer_email: "buyer@example.test".to_owned(),
            customer_first_name: "Claire".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: destination.clone(),
            shipping_address: Some(destination),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        &BankTransferProvider::demo(),
    )
    .await
    .expect("sale");
    confirm_bank_transfer(
        &app,
        order.order_id,
        &ConfirmBankTransferInput {
            received_amount: order.grand_total,
            bank_reference: None,
            received_at: None,
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect("capture");
    let invoice = &list_order_invoices(&app, order.order_id)
        .await
        .expect("invoice")[0];
    let (year, sale_base): (i16, Decimal) = sqlx::query_as(
        "SELECT extract(year FROM created_at AT TIME ZONE 'Europe/Paris')::smallint,
            subtotal_excl_tax + shipping_excl_tax FROM orders WHERE id = $1",
    )
    .bind(order.order_id)
    .fetch_one(&app)
    .await
    .expect("original sale");
    let (_, midnight) =
        gelyan_types::calendar_year_bounds_utc(year, "Europe/Paris").expect("local bounds");

    sqlx::raw_sql(
        "CREATE SCHEMA oss_clock;
         CREATE FUNCTION oss_clock.now() RETURNS timestamptz LANGUAGE sql STABLE AS
         $$ SELECT COALESCE(NULLIF(current_setting('gelyan.test_issued_at', true), '')::timestamptz, pg_catalog.now()) $$;
         GRANT USAGE ON SCHEMA oss_clock TO gelyan_app;
         ALTER FUNCTION stamp_accounting_doc_issuance() SET search_path = oss_clock, pg_catalog, public, pg_temp;",
    ).execute(&owner).await.expect("simulated issuance clock");

    let registry = gelyan_ext::GelyanBuilder::new().build().expect("registry");
    let credit_before = sale_base - dec("10050");
    for (timestamp, amount) in [
        (midnight - time::Duration::seconds(1), credit_before),
        (midnight, dec("100")),
    ] {
        let options = (*owner.connect_options()).clone();
        let clocked_app = sqlx::postgres::PgPoolOptions::new().after_connect(move |conn, _| {
            Box::pin(async move {
                sqlx::raw_sql("SET ROLE gelyan_app; SET search_path = oss_clock, pg_catalog, public, pg_temp;")
                    .execute(&mut *conn).await?;
                sqlx::query("SELECT set_config('gelyan.test_issued_at', $1::timestamptz::text, false)")
                    .bind(timestamp).execute(conn).await?;
                Ok(())
            })
        }).connect_with(options).await.expect("clocked pool");
        let credit = create_credit_memo(
            &clocked_app,
            &registry,
            order.order_id,
            &CreateCreditMemoInput {
                invoice_id: invoice.id,
                items: vec![],
                shipping_refund_excl_tax: Decimal::ZERO,
                adjustment: Some(CreditMemoAdjustmentInput {
                    amount_excl_tax: amount,
                    label: "Issued credit".to_owned(),
                    tax_class_id: Some(standard.id),
                }),
                refund_mode: RefundMode::Offline,
                mark_offline_settled: false,
                bank_reference: None,
                reason: None,
                actor_admin_id: None,
                actor_name: None,
            },
        )
        .await
        .expect("credit issued using the original sale's VAT region");
        assert_eq!(credit.issued_at, timestamp);
        assert_eq!(credit.adjustment_tax_rate, dec("19"));
        if timestamp == midnight {
            let added = add_cart_item(&clocked_app, None, None, product, Decimal::ONE, json!({}))
                .await
                .expect("new-year basket");
            sqlx::query("UPDATE carts SET expires_at = $2 WHERE id = $1")
                .bind(added.cart.id)
                .bind(midnight + time::Duration::days(1))
                .execute(&clocked_app)
                .await
                .expect("clocked cart validity");
            let destination = update_cart_destination(
                &clocked_app,
                added.cart_token.as_deref(),
                None,
                "DE",
                Some("10115"),
            )
            .await
            .expect("checkout uses previous calendar-year counter");
            assert_eq!(destination.cart.tax_breakdown[0].rate, "19.0000");
        }
        clocked_app.close().await;
    }
    let legal_entity_id = invoice.legal_entity_id;
    let mut tx = app.begin().await.expect("OSS read transaction");
    let totals = compute_oss_totals_tx(&mut tx, legal_entity_id, "FR", "Europe/Paris", midnight)
        .await
        .expect("OSS totals");
    assert_eq!(totals.previous_year_total_eur, dec("10050"));
    assert_eq!(totals.current_year_total_eur, dec("-100"));
    assert_eq!(totals.qualifying_orders_previous_year, 1);
    assert_eq!(totals.qualifying_orders_current_year, 0);
    assert!(totals.should_apply_destination_vat(false, dec("100")));
}
