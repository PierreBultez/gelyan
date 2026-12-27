//! Price per litre, kilogram or metre on product cards (`docs/specs/vat-and-rounding.md` §1.3).

use gelyan_core::product_links::set_product_links;
use gelyan_core::store_home::get_storefront_home;
use gelyan_core::{
    DEMO_CONFIGURABLE_SKU, DEMO_PRODUCT_SKU, DEMO_PRODUCT_SLUG, DEMO_SOAP_SKU,
    ResolvedStorefrontRoute, StorefrontProductSummary, build_search_document_for_store,
    install_test_catalog, resolve_storefront_path,
};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

async fn product_id(pool: &PgPool, sku: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(sku)
        .fetch_one(pool)
        .await
        .expect("product")
}

/// Card of a product in the listing of its first category.
async fn category_card(pool: &PgPool, id: Uuid) -> StorefrontProductSummary {
    let path: String = sqlx::query_scalar(
        "SELECT ra.path FROM product_categories pc
         JOIN route_aliases ra ON ra.target_type = 'category' AND ra.target_id = pc.category_id
          AND ra.http_status = 200
         WHERE pc.product_id = $1 ORDER BY ra.path LIMIT 1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("category path");
    match resolve_storefront_path(pool, &path, None)
        .await
        .expect("resolve")
    {
        ResolvedStorefrontRoute::Category { category, .. } => category
            .products
            .into_iter()
            .find(|card| card.id == id)
            .expect("card in its category"),
        other => panic!("expected a category, got {other:?}"),
    }
}

/// The search document, hence the header suggestion, shows the same prices as the card.
async fn assert_indexed_like(pool: &PgPool, card: &StorefrontProductSummary) {
    let store: Uuid = sqlx::query_scalar("SELECT id FROM stores WHERE is_default")
        .fetch_one(pool)
        .await
        .expect("default store");
    let document = build_search_document_for_store(pool, store, card.id)
        .await
        .expect("document")
        .expect("indexed product");
    assert_eq!(document.price_display, card.price_display);
    assert_eq!(document.unit_price_display, card.unit_price_display);
}

async fn sell_by(pool: &PgPool, id: Uuid, measure: &str, quantity: Decimal) {
    sqlx::query("UPDATE products SET unit_measure = $2, unit_quantity = $3 WHERE id = $1")
        .bind(id)
        .bind(measure)
        .bind(quantity)
        .execute(pool)
        .await
        .expect("unit");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_card_shows_the_unit_price_of_its_promotional_price(pool: PgPool) {
    install_test_catalog(&pool).await.expect("demo");
    let soap = product_id(&pool, DEMO_SOAP_SKU).await;

    // 500 ml, on sale at 11.00 €.
    let card = category_card(&pool, soap).await;
    assert_eq!(card.price_display, "11,00\u{202F}€");
    assert_eq!(
        card.unit_price_display.as_deref(),
        Some("22,00\u{202F}€ / l")
    );
    assert_indexed_like(&pool, &card).await;

    for (measure, quantity, expected) in [
        ("g", Decimal::from(250), Some("44,00\u{202F}€ / kg")),
        ("m", Decimal::from(2), Some("5,50\u{202F}€ / m")),
        ("piece", Decimal::ONE, None),
        ("pair", Decimal::ONE, None),
    ] {
        sell_by(&pool, soap, measure, quantity).await;
        let card = category_card(&pool, soap).await;
        assert_eq!(card.unit_price_display.as_deref(), expected, "{measure}");
        assert_indexed_like(&pool, &card).await;
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_configurable_card_shows_the_unit_price_of_the_variant_it_prices(pool: PgPool) {
    install_test_catalog(&pool).await.expect("demo");
    let parent = product_id(&pool, DEMO_CONFIGURABLE_SKU).await;
    let variants: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM products WHERE parent_id = $1 ORDER BY id")
            .bind(parent)
            .fetch_all(&pool)
            .await
            .expect("variants");
    assert!(variants.len() >= 2);
    // Every variant costs 60.00 € for 2 l, except the first: 10.00 € for 250 ml.
    sqlx::query("DELETE FROM product_promotions WHERE product_id = ANY($1)")
        .bind(&variants)
        .execute(&pool)
        .await
        .expect("promotions");
    for (index, id) in variants.iter().enumerate() {
        let (price, quantity) = if index == 0 { (10, 250) } else { (60, 2_000) };
        sell_by(&pool, *id, "ml", Decimal::from(quantity)).await;
        sqlx::query("UPDATE product_prices SET price = $2 WHERE product_id = $1")
            .bind(id)
            .bind(Decimal::from(price))
            .execute(&pool)
            .await
            .expect("price");
    }
    let stock = |ids: Vec<Uuid>, quantity: i32| {
        sqlx::query(
            "UPDATE inventory_items SET quantity = $2, reserved_qty = 0, manage_stock = TRUE,
                    allow_backorder = FALSE WHERE product_id = ANY($1)",
        )
        .bind(ids)
        .bind(quantity)
        .execute(&pool)
    };
    stock(variants.clone(), 5).await.expect("stock");
    let card = category_card(&pool, parent).await;
    assert_eq!(card.price_display, "10,00\u{202F}€");
    assert!(card.has_price_range);
    assert_eq!(
        card.unit_price_display.as_deref(),
        Some("40,00\u{202F}€ / l")
    );
    assert_indexed_like(&pool, &card).await;

    // Sold out, the small bottle no longer sets the price, nor the price per litre.
    stock(vec![variants[0]], 0).await.expect("stock");
    let card = category_card(&pool, parent).await;
    assert_eq!(card.price_display, "60,00\u{202F}€");
    assert_eq!(
        card.unit_price_display.as_deref(),
        Some("30,00\u{202F}€ / l")
    );
    assert_indexed_like(&pool, &card).await;
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn home_and_linked_products_show_the_unit_price(pool: PgPool) {
    install_test_catalog(&pool).await.expect("demo");
    let soap = product_id(&pool, DEMO_SOAP_SKU).await;
    let hoodie = product_id(&pool, DEMO_PRODUCT_SKU).await;
    set_product_links(&pool, hoodie, &[soap])
        .await
        .expect("links");
    match resolve_storefront_path(&pool, DEMO_PRODUCT_SLUG, None)
        .await
        .expect("resolve")
    {
        ResolvedStorefrontRoute::Product { product, .. } => assert_eq!(
            product.related_products[0].unit_price_display.as_deref(),
            Some("22,00\u{202F}€ / l")
        ),
        other => panic!("expected a product, got {other:?}"),
    }

    let new_products = || async {
        let home = get_storefront_home(&pool, None).await.expect("home");
        home.new_products.expect("new products").products
    };
    let shown = new_products()
        .await
        .into_iter()
        .find(|card| card.product_type != "configurable")
        .expect("simple product");
    sell_by(&pool, shown.id, "kg", Decimal::ONE).await;
    let card = new_products()
        .await
        .into_iter()
        .find(|card| card.id == shown.id)
        .expect("same product");
    assert_eq!(
        card.unit_price_display,
        Some(format!("{} / kg", card.price_display))
    );
}
