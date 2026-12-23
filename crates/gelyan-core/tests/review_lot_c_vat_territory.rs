#![allow(clippy::unwrap_used, clippy::expect_used)]

//! P0 review Lot C — VAT territory and sequences (`#[sqlx::test]`, PostgreSQL 18, `gelyan_app`).
//!
//! - M4:  a DOM customer who selects "France" with a 97xxx postcode is exported (`G`, 0 %).
//! - M5:  a paid intra-EU sale put on hold still counts toward the EUR 10,000 OSS threshold.
//! - m13: Campione d'Italia is 22061; Åland typed as FI + 22xxx is outside the EU VAT territory.
//! - S1:  the effective VAT destination is persisted on the order, frozen, and read by the OSS counter.
//! - S4:  `sequences.calendar_year` numbers orders per calendar year.

use std::str::FromStr;

use gelyan_core::{
    ConfirmBankTransferInput, PlaceOrderInput, add_cart_item, confirm_bank_transfer, hold_order,
    list_oss_status, place_order, seed_baseline, update_cart_destination,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::Address;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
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

async fn place_paid(pool: &PgPool, product_id: Uuid, country: &str, postcode: &str) -> Uuid {
    let provider = BankTransferProvider::demo();
    let added = add_cart_item(pool, None, None, product_id, Decimal::ONE, json!({}))
        .await
        .expect("add");
    let token = added.cart_token.expect("token");
    let updated = update_cart_destination(pool, Some(&token), None, country, Some(postcode))
        .await
        .expect("destination");
    let expected_total = updated.cart.grand_total;
    let addr = address(country, postcode, None);
    let placed = place_order(
        pool,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: token,
            customer_email: "lotc@example.invalid".to_owned(),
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
        pool,
        placed.order_id,
        &ConfirmBankTransferInput {
            received_amount: expected_total,
            bank_reference: Some(format!("VIR-{}", placed.order_number)),
            received_at: None,
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect("confirm wire");
    placed.order_id
}

async fn destination_and_categories(
    pool: &PgPool,
    order_id: Uuid,
) -> (Option<String>, Vec<String>, Decimal) {
    let (dest, breakdown, tax): (Option<String>, serde_json::Value, Decimal) = sqlx::query_as(
        "SELECT vat_destination_country, tax_breakdown_snapshot, tax_amount FROM orders WHERE id = $1",
    )
    .bind(order_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let categories = breakdown
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["vat_category_code"].as_str().unwrap().to_owned())
        .collect();
    (dest, categories, tax)
}

async fn oss_current_total(pool: &PgPool) -> Decimal {
    list_oss_status(pool).await.expect("oss")[0]
        .current_year_total_eur
        .amount
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn vat_destination_is_persisted_and_drives_oss_including_on_hold_sales(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seeded = seed_baseline(&pool).await.expect("seed");
    // 1,200.00 EUR TTC = 1,000.00 EUR HT at 20 % FR VAT.
    let item = insert_test_product(
        &pool,
        seeded.channel_id,
        seeded.store_id,
        "product_standard",
        "LOTC-ITEM",
        "1200.00",
    )
    .await;

    // M4: Guadeloupe typed as "France" + 97110 is an export: category G, no VAT, no OSS.
    let dom = place_paid(&pool, item, "FR", "97110").await;
    let (dest, categories, tax) = destination_and_categories(&pool, dom).await;
    assert_eq!(dest, None);
    assert!(categories.iter().all(|c| c == "G"), "{categories:?}");
    assert_eq!(tax, Decimal::ZERO);

    // Metropolitan France: domestic VAT, destination FR, never counted by OSS.
    let paris = place_paid(&pool, item, "FR", "75002").await;
    let (dest, categories, tax) = destination_and_categories(&pool, paris).await;
    assert_eq!(dest.as_deref(), Some("FR"));
    assert_eq!(categories, vec!["S".to_owned()]);
    assert!(tax > Decimal::ZERO);

    // m13: Campione d'Italia (22061) and Åland typed as Finland are outside; 22060 is plain Italy.
    let campione = place_paid(&pool, item, "IT", "22061").await;
    assert_eq!(destination_and_categories(&pool, campione).await.0, None);
    let aland = place_paid(&pool, item, "FI", "22100").await;
    assert_eq!(destination_and_categories(&pool, aland).await.0, None);
    assert_eq!(oss_current_total(&pool).await, dec("0.00"));
    let como = place_paid(&pool, item, "IT", "22060").await;
    assert_eq!(
        destination_and_categories(&pool, como).await.0.as_deref(),
        Some("IT")
    );
    assert_eq!(oss_current_total(&pool).await, dec("1000.00"));

    // M5: a paid intra-EU sale put on hold keeps counting toward the threshold.
    let berlin = place_paid(&pool, item, "DE", "10115").await;
    assert_eq!(
        destination_and_categories(&pool, berlin).await.0.as_deref(),
        Some("DE")
    );
    assert_eq!(oss_current_total(&pool).await, dec("2000.00"));
    hold_order(&pool, berlin, Some("Address check"), None)
        .await
        .expect("hold");
    let status: String = sqlx::query_scalar("SELECT order_status FROM orders WHERE id = $1")
        .bind(berlin)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "on_hold");
    assert_eq!(oss_current_total(&pool).await, dec("2000.00"));

    // S1: the persisted destination is part of the frozen financial snapshot (owner included).
    let err = sqlx::query("UPDATE orders SET vat_destination_country = 'DE' WHERE id = $1")
        .bind(paris)
        .execute(&migrator_pool)
        .await
        .expect_err("vat_destination_country is immutable");
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23514")
    );

    // S4: order numbers are counted per calendar year in `sequences.calendar_year`.
    let (calendar_year, value): (i16, i64) = sqlx::query_as(
        "SELECT calendar_year, current_value FROM sequences WHERE entity_type = 'order'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(value, 6);
    let number: String = sqlx::query_scalar("SELECT order_number FROM orders WHERE id = $1")
        .bind(berlin)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(number, format!("ORD-{calendar_year}-000006"));
}
