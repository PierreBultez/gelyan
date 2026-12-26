#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 4b storefront API additions on native PostgreSQL 18+ (runtime role `gelyan_app`):
//! - `CartView.requires_shipping` follows the physical contents of the cart, including when no
//!   carriers are configured. Virtual lines and unavailable lines never require shipping;
//! - per-line `image_url` (main media first), L221-28 flags and Omnibus reference;
//! - category / product breadcrumbs and category pagination (`/resolve?page=N`, 404 past the end).

use std::sync::Arc;

use gelyan_core::{
    CATEGORY_PAGE_SIZE, DEMO_LOOKBOOK_SKU, DEMO_PRODUCT_SKU, DEMO_SHOE_SKU, DEMO_SHOE_SLUG,
    DEMO_SOAP_SKU, ResolvedStorefrontRoute, add_cart_item_with_services,
    get_guest_cart_with_services, install_test_catalog, resolve_storefront_path_page,
};
use gelyan_ext::ShippingCarrier;
use gelyan_shipping_standard::StandardShippingCarrier;
use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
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

async fn product_id(pool: &PgPool, sku: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(sku)
        .fetch_one(pool)
        .await
        .expect("demo product")
}

fn carriers() -> Vec<Arc<dyn ShippingCarrier>> {
    vec![Arc::new(StandardShippingCarrier::with_defaults())]
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn requires_shipping_follows_place_order_rule(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    install_test_catalog(&pool).await.expect("demo install");
    let carriers = carriers();
    let hoodie = product_id(&pool, DEMO_PRODUCT_SKU).await;
    let reference = product_id(&pool, DEMO_LOOKBOOK_SKU).await;
    let book: Uuid = sqlx::query_scalar(
        r#"
        WITH book AS (
            INSERT INTO products (sku, product_type, attribute_set_id, tax_class_id, status)
            SELECT 'VIRTUAL-LOOKBOOK', 'virtual', attribute_set_id, tax_class_id, 'active'
            FROM products WHERE id = $1 RETURNING id
        ),
        channels AS (
            INSERT INTO product_channels (product_id, channel_id)
            SELECT book.id, pc.channel_id FROM book
            CROSS JOIN product_channels pc WHERE pc.product_id = $1
        ),
        translations AS (
            INSERT INTO product_translations (product_id, store_id, name, slug)
            SELECT book.id, pt.store_id, 'Virtual lookbook', 'virtual-lookbook' FROM book
            CROSS JOIN product_translations pt WHERE pt.product_id = $1
        ),
        prices AS (
            INSERT INTO product_prices (product_id, channel_id, currency_code, tax_included, price)
            SELECT book.id, pp.channel_id, pp.currency_code, pp.tax_included, pp.price FROM book
            CROSS JOIN product_prices pp WHERE pp.product_id = $1 AND pp.min_qty = 1
        )
        SELECT id FROM book
        "#,
    )
    .bind(reference)
    .fetch_one(&pool)
    .await
    .expect("virtual lookbook fixture");

    // Virtual only: no shipping required, even with an enabled carrier.
    let cart = add_cart_item_with_services(
        &pool,
        None,
        None,
        book,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .expect("add book");
    let token = cart.cart_token.clone().expect("token");
    assert!(!cart.cart.requires_shipping);
    assert!(!cart.cart.items[0].requires_shipping);

    // + a physical good: required.
    let cart = add_cart_item_with_services(
        &pool,
        Some(&token),
        None,
        hoodie,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .expect("add hoodie");
    assert!(cart.cart.requires_shipping);

    // A physical cart still requires shipping when no enabled carrier can quote a method.
    let without_carrier = get_guest_cart_with_services(&pool, Some(&token), None, &[], &[])
        .await
        .expect("cart without carriers");
    assert!(without_carrier.cart.requires_shipping);
    assert!(
        without_carrier
            .cart
            .items
            .iter()
            .any(|i| i.requires_shipping)
    );

    // The physical line becomes unavailable: only the virtual line counts.
    sqlx::query("UPDATE product_channels SET is_enabled = FALSE WHERE product_id = $1")
        .bind(hoodie)
        .execute(&migrator_pool)
        .await
        .unwrap();
    let cart = get_guest_cart_with_services(&pool, Some(&token), None, &carriers, &[])
        .await
        .expect("cart with unavailable hoodie");
    assert!(cart.cart.has_unavailable_items);
    assert!(!cart.cart.requires_shipping);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn cart_lines_carry_main_image_withdrawal_flags_and_omnibus(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    // Seed historical publication proof as the fixture owner. The cart runs as gelyan_app.
    install_test_catalog(&migrator_pool)
        .await
        .expect("demo install");
    let carriers = carriers();
    let shoe = product_id(&pool, DEMO_SHOE_SKU).await;
    let soap = product_id(&pool, DEMO_SOAP_SKU).await;

    // Gallery image first in position, main image second: the main role wins.
    sqlx::query(
        "INSERT INTO product_media (product_id, storage_key, mime_type, role, position) VALUES
         ($1, 'gallery-first.webp', 'image/webp', 'gallery', 0),
         ($1, 'main.webp', 'image/webp', 'main', 5)",
    )
    .bind(shoe)
    .execute(&migrator_pool)
    .await
    .unwrap();

    let cart = add_cart_item_with_services(
        &pool,
        None,
        None,
        shoe,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .expect("add shoe");
    let token = cart.cart_token.clone().expect("token");
    let cart = add_cart_item_with_services(
        &pool,
        Some(&token),
        None,
        soap,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .expect("add soap");

    let shoe_line = cart
        .cart
        .items
        .iter()
        .find(|i| i.product_id == shoe)
        .unwrap();
    assert_eq!(shoe_line.image_url.as_deref(), Some("/media/main.webp"));
    assert!(!shoe_line.is_withdrawal_excluded);
    let omnibus = shoe_line
        .omnibus
        .as_ref()
        .expect("omnibus on an available line");
    assert!(
        omnibus.show_discount_badge,
        "the demo shoe runs an Omnibus-approved promotion"
    );

    let soap_line = cart
        .cart
        .items
        .iter()
        .find(|i| i.product_id == soap)
        .unwrap();
    assert_eq!(soap_line.image_url, None);
    assert!(soap_line.is_withdrawal_excluded);
    assert!(
        soap_line
            .withdrawal_exclusion_reason
            .as_deref()
            .is_some_and(|r| r.contains("L221-28 5°")),
        "the ground is data, not a hard-coded « personnalisé »"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn breadcrumbs_and_category_pagination(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    install_test_catalog(&pool).await.expect("demo install");

    let product = resolve_storefront_path_page(&pool, DEMO_SHOE_SLUG, None, 1)
        .await
        .expect("shoe");
    let ResolvedStorefrontRoute::Product { product, .. } = product else {
        panic!("expected a product");
    };
    let trail: Vec<&str> = product
        .breadcrumbs
        .iter()
        .map(|b| b.path.as_str())
        .collect();
    assert_eq!(trail, ["vetements", "vetements/chaussures"]);

    let category = resolve_storefront_path_page(&pool, "vetements/chaussures", None, 1)
        .await
        .expect("shoes");
    let ResolvedStorefrontRoute::Category { category, .. } = category else {
        panic!("expected a category");
    };
    let trail: Vec<&str> = category
        .breadcrumbs
        .iter()
        .map(|b| b.path.as_str())
        .collect();
    assert_eq!(
        trail,
        ["vetements"],
        "ancestors only, root category excluded"
    );
    assert_eq!(category.page, 1);
    assert_eq!(category.page_size, CATEGORY_PAGE_SIZE);
    assert_eq!(category.total_products, category.products.len() as i64);
    assert!(category.total_products >= 1);

    // A page past the last one is a real 404, never an empty 200.
    let past = resolve_storefront_path_page(&pool, "vetements/chaussures", None, 2).await;
    assert!(
        matches!(past, Err(GelyanError::NotFound { .. })),
        "{past:?}"
    );
}
