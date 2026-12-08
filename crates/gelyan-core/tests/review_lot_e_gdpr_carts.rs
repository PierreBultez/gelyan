//! P0 review Lot E — `M6` (GDPR Tier 1 on carts), every runtime call under `gelyan_app`:
//! - `place_order` leaves NO personal data on the converted cart (columns, extension data, lines)
//!   while `orders` / `order_items` keep the full contractual snapshot;
//! - a replayed checkout on the same `cart_token` still answers `409 cart_already_converted`;
//! - `chk_carts_converted_no_pii` refuses writing PII back onto a converted cart;
//! - `purge_housekeeping` deletes aged converted / abandoned carts and long-expired active carts,
//!   keeps recent ones, and detaches `orders.cart_id` (pending, completed AND anonymized orders)
//!   without tripping `trg_orders_retention_guard` nor `gelyan_app` privileges.

use std::time::Duration;

use gelyan_core::{
    PlaceOrderInput, add_cart_item, install_demo_data, place_order, purge_housekeeping,
    update_cart_destination,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, CurrencyCode, GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    PgPoolOptions::new()
        .max_connections(8)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("gelyan_app pool")
}

fn checkout_input(cart_token: String) -> PlaceOrderInput {
    let addr = Address {
        first_name: "Camille".to_owned(),
        last_name: "Laurent".to_owned(),
        company: None,
        street_line1: "24 rue des Martyrs".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75009".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    };
    PlaceOrderInput {
        cart_token,
        customer_email: "camille@example.invalid".to_owned(),
        customer_first_name: "Camille".to_owned(),
        customer_last_name: "Laurent".to_owned(),
        billing_address: addr.clone(),
        shipping_address: Some(addr),
        buyer_company_name: None,
        buyer_siren: None,
        buyer_vat_number: None,
        payment_provider_code: "bank_transfer".to_owned(),
        terms_accepted: true,
        terms_version: "v1.0-fr".to_owned(),
        expected_grand_total: Money::new(Decimal::new(8990, 2), CurrencyCode::EUR),
    }
}

/// A guest cart holding one demo product line; returns `(cart_token, cart_id)`.
async fn new_cart(
    app_pool: &PgPool,
    product_id: Uuid,
    options: serde_json::Value,
) -> (String, Uuid) {
    let cart = add_cart_item(app_pool, None, None, product_id, Decimal::ONE, options)
        .await
        .expect("add cart item");
    (cart.cart_token.expect("cart token"), cart.cart.id)
}

/// Places an order on a fresh cart; returns `(cart_token, cart_id, order_id)`.
async fn checkout(
    app_pool: &PgPool,
    product_id: Uuid,
    provider: &BankTransferProvider,
) -> (String, Uuid, Uuid) {
    let (token, cart_id) = new_cart(app_pool, product_id, json!({})).await;
    let placed = place_order(app_pool, &checkout_input(token.clone()), provider)
        .await
        .expect("place order");
    (token, cart_id, placed.order_id)
}

async fn cart_exists(pool: &PgPool, cart_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM carts WHERE id = $1)")
        .bind(cart_id)
        .fetch_one(pool)
        .await
        .expect("cart exists")
}

async fn order_cart_id(pool: &PgPool, order_id: Uuid) -> Option<Uuid> {
    sqlx::query_scalar("SELECT cart_id FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .expect("order cart_id")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn place_order_leaves_no_personal_data_on_the_converted_cart(pool: PgPool) {
    let report = install_demo_data(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();

    let (token, cart_id) = new_cart(&app_pool, report.demo_product_id, json!({})).await;
    // P0 rejects non-empty `custom_options` at the API (`m6`); a personalised (P1-style) line is
    // injected directly so the conversion purge of line-level PII stays covered.
    sqlx::query("UPDATE cart_items SET custom_options = $2 WHERE cart_id = $1")
        .bind(cart_id)
        .bind(json!({"engraving": "Pour Camille Laurent"}))
        .execute(&pool)
        .await
        .expect("inject personalised line options");
    // The destination step writes a partial shipping address on the cart before checkout.
    update_cart_destination(&app_pool, Some(token.as_str()), None, "FR", Some("75009"))
        .await
        .expect("cart destination");
    let shipping_before: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT shipping_address FROM carts WHERE id = $1")
            .bind(cart_id)
            .fetch_one(&app_pool)
            .await
            .expect("cart before checkout");
    assert!(
        shipping_before.is_some(),
        "fixture: destination stored on the active cart"
    );

    let placed = place_order(&app_pool, &checkout_input(token.clone()), &provider)
        .await
        .expect("place order");

    #[allow(clippy::type_complexity)]
    let (status, email, billing, shipping, pickup, extension, token_hash): (
        String,
        Option<String>,
        Option<serde_json::Value>,
        Option<serde_json::Value>,
        Option<serde_json::Value>,
        serde_json::Value,
        Option<Vec<u8>>,
    ) = sqlx::query_as(
        r#"
        SELECT status, customer_email, billing_address, shipping_address,
               pickup_point_snapshot, extension_data, guest_token_hash
        FROM carts WHERE id = $1
        "#,
    )
    .bind(cart_id)
    .fetch_one(&app_pool)
    .await
    .expect("converted cart");
    assert_eq!(status, "converted");
    assert_eq!(email, None);
    assert_eq!(billing, None);
    assert_eq!(shipping, None);
    assert_eq!(pickup, None);
    assert_eq!(extension, json!({}));
    assert!(
        token_hash.is_some(),
        "the token hash is kept until purge so a replay is still detected"
    );

    let cart_lines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cart_items WHERE cart_id = $1")
        .bind(cart_id)
        .fetch_one(&app_pool)
        .await
        .expect("cart lines");
    assert_eq!(
        cart_lines, 0,
        "personalised cart lines are dropped at conversion"
    );

    // `orders` keeps the full contractual snapshot.
    let (order_email, order_billing, order_shipping, order_cart): (
        String,
        serde_json::Value,
        Option<serde_json::Value>,
        Option<Uuid>,
    ) = sqlx::query_as(
        r#"
        SELECT customer_email, billing_address_snapshot, shipping_address_snapshot, cart_id
        FROM orders WHERE id = $1
        "#,
    )
    .bind(placed.order_id)
    .fetch_one(&app_pool)
    .await
    .expect("order snapshot");
    assert_eq!(order_email, "camille@example.invalid");
    assert_eq!(order_billing["street_line1"], json!("24 rue des Martyrs"));
    assert_eq!(
        order_shipping.expect("shipping snapshot")["postcode"],
        json!("75009")
    );
    assert_eq!(order_cart, Some(cart_id));
    let item_snapshot: serde_json::Value =
        sqlx::query_scalar("SELECT attributes_snapshot FROM order_items WHERE order_id = $1")
            .bind(placed.order_id)
            .fetch_one(&app_pool)
            .await
            .expect("order item snapshot");
    assert_eq!(item_snapshot, json!({"engraving": "Pour Camille Laurent"}));

    // Idempotence: the same cart token cannot be checked out twice.
    let replay = place_order(&app_pool, &checkout_input(token), &provider).await;
    match replay {
        Err(GelyanError::Conflict { code, .. }) => assert_eq!(code, "cart_already_converted"),
        other => panic!("replayed checkout must answer cart_already_converted, got {other:?}"),
    }

    // Database invariant: PII cannot be written back onto a converted cart.
    let write_back =
        sqlx::query("UPDATE carts SET customer_email = 'x@example.invalid' WHERE id = $1")
            .bind(cart_id)
            .execute(&app_pool)
            .await;
    let err = write_back.expect_err("chk_carts_converted_no_pii must reject PII");
    assert!(
        err.to_string().contains("chk_carts_converted_no_pii"),
        "unexpected error: {err}"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn housekeeping_purges_aged_carts_and_detaches_orders(pool: PgPool) {
    let report = install_demo_data(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();
    let product = report.demo_product_id;

    // Converted carts aged past the window, linked to a pending, a completed and an anonymized order.
    let (pending_token, pending_cart, pending_order) =
        checkout(&app_pool, product, &provider).await;
    let (_, completed_cart, completed_order) = checkout(&app_pool, product, &provider).await;
    let (_, anonymized_cart, anonymized_order) = checkout(&app_pool, product, &provider).await;
    // A recently converted cart (kept).
    let (_, recent_cart, recent_order) = checkout(&app_pool, product, &provider).await;
    // Active carts: valid (kept), expired within the grace window (kept), long expired (purged).
    let (_, active_cart) = new_cart(&app_pool, product, json!({})).await;
    let (_, grace_cart) = new_cart(&app_pool, product, json!({})).await;
    let (_, stale_active_cart) = new_cart(&app_pool, product, json!({})).await;
    // An abandoned cart aged past the window (purged).
    let (_, abandoned_cart) = new_cart(&app_pool, product, json!({})).await;

    // Fixtures written by the owner (the runtime never back-dates rows).
    sqlx::query("UPDATE carts SET updated_at = now() - interval '30 days' WHERE id = ANY($1)")
        .bind(vec![pending_cart, completed_cart, anonymized_cart])
        .execute(&pool)
        .await
        .expect("age converted carts");
    sqlx::query(
        "UPDATE carts SET status = 'abandoned', updated_at = now() - interval '30 days' WHERE id = $1",
    )
    .bind(abandoned_cart)
    .execute(&pool)
    .await
    .expect("abandon cart");
    sqlx::query("UPDATE carts SET expires_at = now() - interval '30 days' WHERE id = $1")
        .bind(stale_active_cart)
        .execute(&pool)
        .await
        .expect("expire active cart");
    sqlx::query("UPDATE carts SET expires_at = now() - interval '1 hour' WHERE id = $1")
        .bind(grace_cart)
        .execute(&pool)
        .await
        .expect("recently expired cart");

    sqlx::query(
        r#"
        UPDATE orders
        SET order_status = 'completed', payment_status = 'paid', fulfillment_status = 'delivered',
            total_paid = grand_total, payment_settled_at = now(), updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(completed_order)
    .execute(&pool)
    .await
    .expect("complete order");

    // Anonymized order: the owner back-dates it past its statutory retention (guard lifted for
    // the fixture only), then the runtime role anonymizes it the regular way.
    let mut fixture = pool.begin().await.expect("fixture tx");
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER trg_orders_retention_guard")
        .execute(&mut *fixture)
        .await
        .expect("lift guard");
    sqlx::query(
        r#"
        UPDATE orders
        SET created_at = '2014-06-01T10:00:00Z'::timestamptz,
            retention_until = '2025-01-01T00:00:00Z'::timestamptz
        WHERE id = $1
        "#,
    )
    .bind(anonymized_order)
    .execute(&mut *fixture)
    .await
    .expect("back-date order");
    sqlx::query("ALTER TABLE orders ENABLE TRIGGER trg_orders_retention_guard")
        .execute(&mut *fixture)
        .await
        .expect("restore guard");
    sqlx::query("ALTER TABLE order_items DISABLE TRIGGER trg_order_items_immutability")
        .execute(&mut *fixture)
        .await
        .expect("lift snapshot guard for fixture");
    sqlx::query("UPDATE order_items SET attributes_snapshot = $2 WHERE order_id = $1")
        .bind(anonymized_order)
        .bind(json!({"selected_options": [{"option_label": "Private engraving"}]}))
        .execute(&mut *fixture)
        .await
        .expect("seed historical snapshot");
    sqlx::query("ALTER TABLE order_items ENABLE TRIGGER trg_order_items_immutability")
        .execute(&mut *fixture)
        .await
        .expect("restore snapshot guard");
    fixture.commit().await.expect("commit fixture");
    sqlx::query(
        r#"
        UPDATE orders
        SET anonymized_at = now(),
            contract_snapshot = '{"anonymized": true}'::jsonb,
            customer_email = 'anonymized@invalid',
            customer_first_name = 'ANONYMIZED',
            customer_last_name = 'ANONYMIZED',
            billing_address_snapshot = '{"anonymized": true}'::jsonb,
            shipping_address_snapshot = '{"anonymized": true}'::jsonb,
            pickup_point_snapshot = NULL,
            buyer_company_name = NULL,
            buyer_siren = NULL,
            buyer_vat_number = NULL,
            tracking_token_hash = NULL,
            extension_data = '{}'::jsonb
        WHERE id = $1
        "#,
    )
    .bind(anonymized_order)
    .execute(&app_pool)
    .await
    .expect("anonymize order as gelyan_app");
    let scrubbed: serde_json::Value =
        sqlx::query_scalar("SELECT attributes_snapshot FROM order_items WHERE order_id = $1")
            .bind(anonymized_order)
            .fetch_one(&app_pool)
            .await
            .expect("scrubbed snapshot");
    assert_eq!(scrubbed, json!({}));

    let housekeeping = purge_housekeeping(&app_pool, Duration::from_secs(7 * 86_400))
        .await
        .expect("housekeeping as gelyan_app");
    assert_eq!(housekeeping.purged_carts, 5);

    for purged in [
        pending_cart,
        completed_cart,
        anonymized_cart,
        stale_active_cart,
        abandoned_cart,
    ] {
        assert!(
            !cart_exists(&app_pool, purged).await,
            "cart {purged} must be purged"
        );
    }
    for kept in [recent_cart, active_cart, grace_cart] {
        assert!(
            cart_exists(&app_pool, kept).await,
            "cart {kept} must be kept"
        );
    }

    let orphan_lines: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cart_items WHERE cart_id = ANY($1)")
            .bind(vec![stale_active_cart, abandoned_cart])
            .fetch_one(&app_pool)
            .await
            .expect("cascaded lines");
    assert_eq!(orphan_lines, 0, "cart_items follow ON DELETE CASCADE");

    for detached in [pending_order, completed_order, anonymized_order] {
        assert_eq!(order_cart_id(&app_pool, detached).await, None);
    }
    assert_eq!(
        order_cart_id(&app_pool, recent_order).await,
        Some(recent_cart)
    );

    let (anonymized_at, email): (Option<time::OffsetDateTime>, String) =
        sqlx::query_as("SELECT anonymized_at, customer_email FROM orders WHERE id = $1")
            .bind(anonymized_order)
            .fetch_one(&app_pool)
            .await
            .expect("anonymized order");
    assert!(anonymized_at.is_some());
    assert_eq!(email, "anonymized@invalid");
    let orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(&app_pool)
        .await
        .expect("order count");
    assert_eq!(orders, 4, "orders are never deleted by the cart purge");

    // Once purged, the token is simply unknown.
    let replay = place_order(&app_pool, &checkout_input(pending_token), &provider).await;
    assert!(
        matches!(replay, Err(GelyanError::NotFound { ref resource }) if resource == "cart"),
        "purged cart token must be unknown, got {replay:?}"
    );

    // A second pass is a no-op.
    let again = purge_housekeeping(&app_pool, Duration::from_secs(7 * 86_400))
        .await
        .expect("second housekeeping");
    assert_eq!(again.purged_carts, 0);
}
