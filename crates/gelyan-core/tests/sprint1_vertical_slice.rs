//! Sprint 1 PostgreSQL 18+ integration & concurrency verification suite (`T1`–`T7`).
//!
//! Every business operation runs under the least-privilege runtime role **`gelyan_app`**
//! via a dedicated pool configured with `SET ROLE gelyan_app` on every connection.

use std::str::FromStr;
use std::sync::Arc;

use async_trait::async_trait;
use gelyan_core::{
    ConfirmBankTransferInput, DEMO_PRODUCT_SLUG, ExpireOrderOutcome, OrderAxes, PlaceOrderInput,
    ResolvedStorefrontRoute, StorefrontProductSummary, add_cart_item,
    build_search_document_for_store, cancel_order, confirm_bank_transfer, expire_unpaid_order,
    get_admin_order_detail, get_guest_cart, get_storefront_bootstrap, install_demo_data,
    place_order, remove_cart_item, resolve_storefront_path, seed_baseline, update_cart_destination,
};
use gelyan_ext::{PaymentInitiationContext, PaymentInitiationResult, PaymentProvider};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{
    Address, CurrencyCode, FulfillmentStatus, GelyanError, Money, OrderStatus, PaymentStatus,
    VatCategoryCode,
};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::sync::Barrier;
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    PgPoolOptions::new()
        .max_connections(32)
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

fn sample_address() -> Address {
    Address {
        first_name: "Camille".to_owned(),
        last_name: "Laurent".to_owned(),
        company: Some("Atelier Laurent SAS".to_owned()),
        street_line1: "24 rue des Martyrs".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: Some("Île-de-France".to_owned()),
        postcode: "75009".to_owned(),
        country_code: "FR".to_owned(),
        phone: Some("+33142000000".to_owned()),
    }
}

fn make_checkout_input(cart_token: String, expected_amount: &str) -> PlaceOrderInput {
    PlaceOrderInput {
        pricing_revision: None,
        cart_token,
        customer_email: "camille@example.invalid".to_owned(),
        customer_first_name: "Camille".to_owned(),
        customer_last_name: "Laurent".to_owned(),
        billing_address: sample_address(),
        shipping_address: Some(sample_address()),
        buyer_company_name: Some("Atelier Laurent SAS".to_owned()),
        buyer_siren: Some("123456789".to_owned()),
        buyer_vat_number: Some("FR12123456789".to_owned()),
        payment_provider_code: "bank_transfer".to_owned(),
        terms_accepted: true,
        terms_version: "v1.0-fr".to_owned(),
        expected_grand_total: Money::new(
            Decimal::from_str(expected_amount).unwrap(),
            CurrencyCode::EUR,
        ),
    }
}

async fn insert_test_product(
    pool: &PgPool,
    seeded: &gelyan_core::SeedSummary,
    sku: &str,
    slug: &str,
    price_ttc: &str,
    stock_qty: i64,
) -> Uuid {
    let attribute_set_id = seeded.default_attribute_set_id;
    let channel_id = seeded.channel_id;
    let store_id = seeded.store_id;
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(pool)
            .await
            .expect("product_standard tax class");

    let product_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO products (sku, product_type, attribute_set_id, tax_class_id, status, visibility)
        VALUES ($1, 'simple', $2, $3, 'active', 'catalog_search')
        RETURNING id
        "#,
    )
    .bind(sku)
    .bind(attribute_set_id)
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

    sqlx::query(
        "INSERT INTO product_translations (product_id, store_id, name, slug) VALUES ($1, $2, $3, $4)",
    )
    .bind(product_id)
    .bind(store_id)
    .bind(format!("Product {sku}"))
    .bind(slug)
    .execute(pool)
    .await
    .expect("product_translations");

    let price = Decimal::from_str(price_ttc).unwrap();
    sqlx::query(
        r#"
        INSERT INTO product_prices (product_id, channel_id, min_qty, currency_code, tax_included, price, valid_period)
        VALUES ($1, $2, 1, 'EUR', TRUE, $3, tstzrange(now() - interval '1 hour', NULL, '[)'))
        "#,
    )
    .bind(product_id)
    .bind(channel_id)
    .bind(price)
    .execute(pool)
    .await
    .expect("product_prices");

    sqlx::query(
        r#"
        INSERT INTO inventory_items (product_id, source_code, quantity, reserved_qty, manage_stock, allow_backorder)
        VALUES ($1, 'default', $2, 0, TRUE, FALSE)
        "#,
    )
    .bind(product_id)
    .bind(Decimal::from(stock_qty))
    .execute(pool)
    .await
    .expect("inventory_items");

    sqlx::query(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status) VALUES ($1, $2, 'product', $3, 200)",
    )
    .bind(store_id)
    .bind(slug)
    .bind(product_id)
    .execute(pool)
    .await
    .expect("route_aliases");

    product_id
}

/// The demo hoodie as a product card: what the category page of the storefront lists.
async fn demo_card(pool: &PgPool, product_id: Uuid) -> StorefrontProductSummary {
    match resolve_storefront_path(pool, "vetements/hauts-hoodies", None)
        .await
        .expect("resolve category")
    {
        ResolvedStorefrontRoute::Category { category, .. } => category
            .products
            .into_iter()
            .find(|p| p.id == product_id)
            .expect("demo hoodie in its category"),
        other => panic!("expected Category route, got {other:?}"),
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn demo_install_and_bootstrap_resolve_vertical_slice_under_gelyan_app(pool: PgPool) {
    let report = install_demo_data(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;

    let bootstrap = get_storefront_bootstrap(&app_pool, None)
        .await
        .expect("bootstrap");
    assert_eq!(bootstrap.currency_code.as_str(), "EUR");
    let demo_card = demo_card(&app_pool, report.demo_product_id).await;
    assert_eq!(demo_card.price_display, "89,90\u{202F}€");

    let resolved = resolve_storefront_path(&app_pool, DEMO_PRODUCT_SLUG, None)
        .await
        .expect("resolve demo product");
    match resolved {
        gelyan_core::ResolvedStorefrontRoute::Product { product, .. } => {
            assert_eq!(product.id, report.demo_product_id);
            assert_eq!(product.price_display, "89,90\u{202F}€");
            assert!(product.in_stock);
        }
        other => panic!("expected Product route, got {other:?}"),
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn standalone_stock_reindexes_only_on_search_availability_changes(pool: PgPool) {
    let seed = seed_baseline(&pool).await.expect("seed");
    let product =
        insert_test_product(&pool, &seed, "STOCK-SEARCH", "stock-search", "10.00", 2).await;
    let app = connect_as_gelyan_app(&pool).await;
    let bank = BankTransferProvider::demo();
    let count = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM async_jobs WHERE job_type = 'search.upsert_product' AND payload->>'product_id' = $1",
        )
        .bind(product.to_string())
        .fetch_one(&app)
        .await
        .expect("count product search jobs")
    };
    let availability = || async {
        build_search_document_for_store(&app, seed.store_id, product)
            .await
            .expect("project stock")
            .expect("searchable product")
            .in_stock
    };

    let baseline = count().await;
    let mut placed = Vec::new();
    for (offset, in_stock) in [(0, true), (1, false)] {
        let cart = add_cart_item(&app, None, None, product, Decimal::ONE, json!({}))
            .await
            .expect("reserve one unit");
        let input = make_checkout_input(cart.cart_token.expect("cart token"), "10.00");
        placed.push(place_order(&app, &input, &bank).await.expect("place order"));
        assert_eq!(count().await, baseline + offset);
        assert_eq!(availability().await, in_stock);
    }

    for order in placed {
        cancel_order(&app, order.order_id, Some("Test release"), None)
            .await
            .expect("release reservation");
        assert_eq!(count().await, baseline + 2);
        assert!(availability().await);
    }
}

/// T1: Last-Unit Stock Contention (20 parallel PlaceOrder tasks on quantity = 1 -> 1 win, 19 out_of_stock).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t1_last_unit_stock_contention_zero_overselling(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");
    let product_id =
        insert_test_product(&pool, &seeded, "LAST-UNIT-1", "last-unit-1", "49.90", 1).await;

    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = Arc::new(BankTransferProvider::demo());

    let n = 20;
    let mut tokens = Vec::with_capacity(n);
    for _ in 0..n {
        let cart = add_cart_item(&app_pool, None, None, product_id, Decimal::ONE, json!({}))
            .await
            .expect("add to cart");
        tokens.push(cart.cart_token.expect("cart_token"));
    }

    let barrier = Arc::new(Barrier::new(n));
    let mut handles = Vec::with_capacity(n);
    for token in tokens {
        let p = app_pool.clone();
        let prov = Arc::clone(&provider);
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            let input = make_checkout_input(token, "49.90");
            place_order(&p, &input, prov.as_ref()).await
        }));
    }

    let mut wins = 0;
    let mut out_of_stock = 0;
    for h in handles {
        match h.await.expect("join") {
            Ok(_) => wins += 1,
            Err(GelyanError::ConflictDetail { code, .. }) if code == "out_of_stock" => {
                out_of_stock += 1;
            }
            Err(other) => panic!("unexpected error during T1 contention: {other:?}"),
        }
    }

    assert_eq!(wins, 1, "exactly 1 order must win the last unit");
    assert_eq!(out_of_stock, n - 1, "all 19 losers must get out_of_stock");

    let (qty, reserved): (Decimal, Decimal) = sqlx::query_as(
        "SELECT quantity, reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app_pool)
    .await
    .expect("fetch stock");
    assert_eq!(qty, Decimal::ONE);
    assert_eq!(reserved, Decimal::ONE);

    let ledger_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM inventory_reservations WHERE product_id = $1 AND reason = 'order_placed'",
    )
    .bind(product_id)
    .fetch_one(&app_pool)
    .await
    .expect("ledger count");
    assert_eq!(ledger_count, 1);
}

/// T2: Crossed Multi-Product Orders (25 [A, B] + 25 [B, A] concurrent -> 0 deadlocks, 50 orders).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t2_crossed_multi_product_orders_zero_deadlocks(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");
    let prod_a = insert_test_product(&pool, &seeded, "CROSS-A", "cross-a", "20.00", 100).await;
    let prod_b = insert_test_product(&pool, &seeded, "CROSS-B", "cross-b", "30.00", 100).await;

    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = Arc::new(BankTransferProvider::demo());

    let n = 50;
    let mut tokens = Vec::with_capacity(n);
    for i in 0..n {
        let (first, second) = if i % 2 == 0 {
            (prod_a, prod_b)
        } else {
            (prod_b, prod_a)
        };
        let c1 = add_cart_item(&app_pool, None, None, first, Decimal::ONE, json!({}))
            .await
            .expect("add first");
        let c1_tok = c1.cart_token.expect("cart_token 1");
        let c2 = add_cart_item(
            &app_pool,
            Some(&c1_tok),
            None,
            second,
            Decimal::ONE,
            json!({}),
        )
        .await
        .expect("add second");
        tokens.push(c2.cart_token.expect("cart_token 2"));
    }

    let barrier = Arc::new(Barrier::new(n));
    let mut handles = Vec::with_capacity(n);
    for token in tokens {
        let p = app_pool.clone();
        let prov = Arc::clone(&provider);
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            let input = make_checkout_input(token, "50.00");
            place_order(&p, &input, prov.as_ref()).await
        }));
    }

    for h in handles {
        h.await
            .expect("join")
            .expect("every crossed multi-product order must succeed with 0 deadlocks");
    }

    for pid in [prod_a, prod_b] {
        let reserved: Decimal = sqlx::query_scalar(
            "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
        )
        .bind(pid)
        .fetch_one(&app_pool)
        .await
        .expect("reserved");
        assert_eq!(reserved, Decimal::from(50));
    }
}

/// T3: Double-click cart add & double-click checkout.
///
/// P0 rejects non-empty `custom_options` (`m6`), so the concurrent merge is exercised with the
/// canonical `{}` options; the SHA-256 hash trigger on > 4 KB payloads stays covered directly in
/// `sprint0_schema.rs` for P1 product options.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t3_double_click_cart_add_and_double_click_checkout(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");
    let product_id =
        insert_test_product(&pool, &seeded, "DBL-CLICK-1", "dbl-click-1", "25.00", 10).await;

    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = Arc::new(BankTransferProvider::demo());

    let initial = gelyan_core::create_guest_cart(&app_pool, None)
        .await
        .expect("create cart");
    let initial_token = initial.cart_token.expect("initial cart token");
    let empty_opts = json!({});

    // (a) Concurrent double-click add_cart_item with identical (empty) custom_options
    let b_add = Arc::new(Barrier::new(2));
    let mut add_handles = Vec::new();
    for _ in 0..2 {
        let p = app_pool.clone();
        let tok = initial_token.clone();
        let opts = empty_opts.clone();
        let b = Arc::clone(&b_add);
        add_handles.push(tokio::spawn(async move {
            b.wait().await;
            add_cart_item(&p, Some(&tok), None, product_id, Decimal::ONE, opts).await
        }));
    }
    for h in add_handles {
        h.await.expect("join").expect("add_cart_item must succeed");
    }

    let (item_count, total_qty): (i64, Decimal) =
        sqlx::query_as("SELECT COUNT(*), COALESCE(SUM(qty), 0) FROM cart_items WHERE cart_id = $1")
            .bind(initial.cart.id)
            .fetch_one(&app_pool)
            .await
            .expect("cart_items count");
    assert_eq!(item_count, 1, "must deduplicate into 1 cart_items row");
    assert_eq!(total_qty, Decimal::from(2));

    // (b) Concurrent double-click checkout on the exact same cart_token
    let b_order = Arc::new(Barrier::new(2));
    let mut order_handles = Vec::new();
    for _ in 0..2 {
        let p = app_pool.clone();
        let prov = Arc::clone(&provider);
        let tok = initial_token.clone();
        let b = Arc::clone(&b_order);
        order_handles.push(tokio::spawn(async move {
            b.wait().await;
            let input = make_checkout_input(tok, "50.00");
            place_order(&p, &input, prov.as_ref()).await
        }));
    }

    let mut wins = 0;
    let mut already_converted = 0;
    for h in order_handles {
        match h.await.expect("join") {
            Ok(_) => wins += 1,
            Err(GelyanError::Conflict { code, .. }) if code == "cart_already_converted" => {
                already_converted += 1;
            }
            Err(other) => panic!("unexpected checkout error: {other:?}"),
        }
    }
    assert_eq!(wins, 1);
    assert_eq!(already_converted, 1);

    let reserved: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app_pool)
    .await
    .expect("reserved");
    assert_eq!(reserved, Decimal::from(2));
}

/// T4: Price Drift Rejection (`409 urn:gelyan:error:price_changed`, 0 stock locked, 0 sequence consumed).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t4_price_drift_rejected_without_touching_stock_or_sequences(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");
    let product_id = insert_test_product(
        &pool,
        &seeded,
        "PRICE-DRIFT-1",
        "price-drift-1",
        "19.99",
        10,
    )
    .await;

    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();

    let cart = add_cart_item(&app_pool, None, None, product_id, Decimal::ONE, json!({}))
        .await
        .expect("add to cart");
    assert_eq!(cart.cart.grand_total_display, "19,99\u{202F}€");

    // Admin updates catalog price to 24.99 EUR before shopper submits checkout.
    sqlx::query(
        "UPDATE product_prices SET price = 24.99, updated_at = now() WHERE product_id = $1",
    )
    .bind(product_id)
    .execute(&pool)
    .await
    .expect("update price");

    let input = make_checkout_input(cart.cart_token.expect("cart_token"), "19.99");
    let err = place_order(&app_pool, &input, &provider)
        .await
        .expect_err("price drift must return 409 price_changed");

    match err {
        GelyanError::ConflictDetail {
            code, extensions, ..
        } => {
            assert_eq!(code, "price_changed");
            assert_eq!(
                extensions.get("expected_grand_total"),
                Some(&json!("19.99"))
            );
            assert_eq!(
                extensions.get("recalculated_grand_total"),
                Some(&json!("24.99"))
            );
        }
        other => panic!("expected ConflictDetail(price_changed), got {other:?}"),
    }

    let order_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(&app_pool)
        .await
        .expect("order count");
    assert_eq!(order_count, 0);

    let reserved: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app_pool)
    .await
    .expect("reserved");
    assert_eq!(reserved, Decimal::ZERO);

    let seq_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sequences")
        .fetch_one(&app_pool)
        .await
        .expect("seq count");
    assert_eq!(seq_count, 0, "0 sequence values must be consumed");
}

/// T6: Concurrent Cancel + Expiration Worker releases `reserved_qty` EXACTLY ONCE.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t6_concurrent_cancel_and_expiry_releases_stock_exactly_once(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");
    let product_id =
        insert_test_product(&pool, &seeded, "CANCEL-EXP-1", "cancel-exp-1", "10.00", 10).await;

    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();

    let cart = add_cart_item(
        &app_pool,
        None,
        None,
        product_id,
        Decimal::from(3),
        json!({}),
    )
    .await
    .expect("add 3 units");
    let placed = place_order(
        &app_pool,
        &make_checkout_input(cart.cart_token.expect("cart_token"), "30.00"),
        &provider,
    )
    .await
    .expect("place order");

    // Simulate elapsed expiry timestamp so both cancel_order and expire_unpaid_order are eligible.
    sqlx::query("UPDATE orders SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(placed.order_id)
        .execute(&app_pool)
        .await
        .expect("backdate expires_at");

    let barrier = Arc::new(Barrier::new(2));
    let p_cancel = app_pool.clone();
    let p_expire = app_pool.clone();
    let b1 = Arc::clone(&barrier);
    let b2 = Arc::clone(&barrier);
    let oid = placed.order_id;

    let h_cancel = tokio::spawn(async move {
        b1.wait().await;
        cancel_order(&p_cancel, oid, Some("Admin cancel race"), None).await
    });
    let h_expire = tokio::spawn(async move {
        b2.wait().await;
        expire_unpaid_order(&p_expire, oid).await
    });

    let res_cancel = h_cancel.await.expect("join cancel");
    let res_expire = h_expire.await.expect("join expire");

    let cancel_won = res_cancel.is_ok();
    let expire_won = matches!(res_expire, Ok(ExpireOrderOutcome::Expired));
    assert_ne!(
        cancel_won, expire_won,
        "exactly ONE of cancel_order or expire_unpaid_order must win (cancel={cancel_won}, expire={expire_won})"
    );

    if !cancel_won {
        assert!(matches!(
            res_cancel,
            Err(GelyanError::Conflict { ref code, .. }) if code == "order_not_cancelable"
        ));
    }

    let detail = get_admin_order_detail(&app_pool, oid)
        .await
        .expect("detail");
    assert_eq!(detail.order_status, OrderStatus::Canceled);

    let reserved: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&app_pool)
    .await
    .expect("reserved");
    assert_eq!(
        reserved,
        Decimal::ZERO,
        "reserved_qty must return cleanly to 0 (released exactly once)"
    );

    let neg_rows: Vec<Decimal> = sqlx::query_scalar(
        "SELECT qty_delta FROM inventory_reservations WHERE order_id = $1 AND qty_delta < 0",
    )
    .bind(oid)
    .fetch_all(&app_pool)
    .await
    .expect("neg reservations");
    assert_eq!(neg_rows, vec![Decimal::from(-3)]);
}

/// T7: Bank Transfer confirmation (rejects mismatched amount & rejects late wire on canceled order with 409).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t7_bank_transfer_confirmation_and_canceled_order_rejection(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");
    let product_id =
        insert_test_product(&pool, &seeded, "WIRE-SKU-1", "wire-sku-1", "89.90", 10).await;

    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();

    // (a) Happy path + mismatch guard
    let cart1 = add_cart_item(&app_pool, None, None, product_id, Decimal::ONE, json!({}))
        .await
        .expect("cart 1");
    let order1 = place_order(
        &app_pool,
        &make_checkout_input(cart1.cart_token.expect("cart_token"), "89.90"),
        &provider,
    )
    .await
    .expect("place order 1");

    assert_eq!(order1.order_status, OrderStatus::Pending);
    assert_eq!(order1.payment_status, PaymentStatus::Pending);
    assert_eq!(order1.fulfillment_status, FulfillmentStatus::Unfulfilled);
    assert!(order1.expires_at.is_some());
    assert!(order1.bank_transfer_instructions.is_some());

    // Unpaid pending order must NOT be shippable.
    let axes = OrderAxes {
        order_status: order1.order_status,
        payment_status: order1.payment_status,
        fulfillment_status: order1.fulfillment_status,
    };
    assert!(!axes.can_create_shipment());

    // Mismatched wire amount -> 422 amount_mismatch
    let bad_confirm = confirm_bank_transfer(
        &app_pool,
        order1.order_id,
        &ConfirmBankTransferInput {
            received_amount: Money::new(Decimal::from_str("80.00").unwrap(), CurrencyCode::EUR),
            bank_reference: Some("VIR-PARTIAL".to_owned()),
            received_at: None,
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect_err("mismatched wire amount must be rejected");
    assert!(matches!(
        bad_confirm,
        GelyanError::Validation { ref code, .. } if code == "amount_mismatch"
    ));

    // Sub-cent drift (89.899 for 89.90) MUST ALSO be rejected strictly (no pre-rounding!).
    let subcent_confirm = confirm_bank_transfer(
        &app_pool,
        order1.order_id,
        &ConfirmBankTransferInput {
            received_amount: Money::new(Decimal::from_str("89.899").unwrap(), CurrencyCode::EUR),
            bank_reference: Some("VIR-SUBCENT".to_owned()),
            received_at: None,
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect_err("sub-cent mismatch 89.899 must be rejected");
    assert!(matches!(
        subcent_confirm,
        GelyanError::Validation { ref code, .. } if code == "amount_mismatch"
    ));

    // Exact wire amount -> confirmed / paid / unfulfilled, expires_at cleared, RFC 3339 metadata
    let confirmed = confirm_bank_transfer(
        &app_pool,
        order1.order_id,
        &ConfirmBankTransferInput {
            received_amount: Money::new(Decimal::from_str("89.90").unwrap(), CurrencyCode::EUR),
            bank_reference: Some("SEPA-2026-00042".to_owned()),
            received_at: None,
            comment: Some("Wire matched on bank statement".to_owned()),
            admin_id: None,
        },
    )
    .await
    .expect("exact wire confirmation must succeed");

    assert_eq!(confirmed.order_status, OrderStatus::Confirmed);
    assert_eq!(confirmed.payment_status, PaymentStatus::Paid);
    assert_eq!(confirmed.fulfillment_status, FulfillmentStatus::Unfulfilled);
    assert!(confirmed.expires_at.is_none());
    assert_eq!(confirmed.total_paid.display(), "89.90");
    // 1: placed, 2: wire confirmed, 3: automatic invoice issued (auto_invoice_on_payment = true)
    assert_eq!(confirmed.history.len(), 3);

    let payment_meta: serde_json::Value = sqlx::query_scalar(
        "SELECT metadata FROM order_payments WHERE order_id = $1 AND attempt_number = 1",
    )
    .bind(order1.order_id)
    .fetch_one(&app_pool)
    .await
    .expect("payment metadata");
    let confirmed_at_str = payment_meta["confirmed_at"]
        .as_str()
        .expect("confirmed_at RFC 3339 string");
    let received_at_str = payment_meta["received_at"]
        .as_str()
        .expect("received_at RFC 3339 string");
    OffsetDateTime::parse(confirmed_at_str, &Rfc3339).expect("valid RFC 3339 confirmed_at");
    OffsetDateTime::parse(received_at_str, &Rfc3339).expect("valid RFC 3339 received_at");

    // (b) Late wire on an already-canceled order -> strictly 409 order_already_canceled
    let cart2 = add_cart_item(&app_pool, None, None, product_id, Decimal::ONE, json!({}))
        .await
        .expect("cart 2");
    let order2 = place_order(
        &app_pool,
        &make_checkout_input(cart2.cart_token.expect("cart_token 2"), "89.90"),
        &provider,
    )
    .await
    .expect("place order 2");

    cancel_order(&app_pool, order2.order_id, Some("Expired"), None)
        .await
        .expect("cancel order 2");

    let late_err = confirm_bank_transfer(
        &app_pool,
        order2.order_id,
        &ConfirmBankTransferInput {
            received_amount: Money::new(Decimal::from_str("89.90").unwrap(), CurrencyCode::EUR),
            bank_reference: Some("SEPA-DAY8-LATE".to_owned()),
            received_at: None,
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect_err("confirming a canceled order must fail with 409 order_already_canceled");

    assert!(matches!(
        late_err,
        GelyanError::Conflict { ref code, .. } if code == "order_already_canceled"
    ));

    let still_canceled = get_admin_order_detail(&app_pool, order2.order_id)
        .await
        .expect("detail 2");
    assert_eq!(still_canceled.order_status, OrderStatus::Canceled);
    assert_eq!(still_canceled.payment_status, PaymentStatus::Pending);
}

/// Review regression: DOM (`GP`) destination recalculates cart to export VAT 0% (`G`) so
/// `place_order` succeeds with 0 `409 price_changed`, and unknown country `ZZ` is rejected `422`.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn review_dom_destination_updates_cart_and_rejects_unknown_country_zz(pool: PgPool) {
    let report = install_demo_data(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();

    let added = add_cart_item(
        &app_pool,
        None,
        None,
        report.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("add demo hoodie");
    let token = added.cart_token.expect("cart_token");
    assert_eq!(added.cart.grand_total_display, "89,90\u{202F}€");
    assert_eq!(added.cart.destination_country, "FR");

    // Unknown country ZZ MUST fail with 422 invalid_country (never silently become 0% export!).
    let zz_err = update_cart_destination(&app_pool, Some(&token), None, "ZZ", None)
        .await
        .expect_err("unknown country ZZ must be rejected");
    assert!(matches!(
        zz_err,
        GelyanError::Validation { ref code, .. } if code == "invalid_country"
    ));

    // DOM Guadeloupe (`GP`) strips French 20% VAT: 89.90 / 1.20 = 74.92 EUR (category G).
    let gp_cart = update_cart_destination(&app_pool, Some(&token), None, "GP", Some("97100"))
        .await
        .expect("update destination to GP");
    assert_eq!(gp_cart.cart.destination_country, "GP");
    assert_eq!(gp_cart.cart.destination_postcode.as_deref(), Some("97100"));
    assert_eq!(gp_cart.cart.grand_total_display, "74,92\u{202F}€");
    assert_eq!(gp_cart.cart.tax_amount.display(), "0.00");
    assert_eq!(
        gp_cart.cart.tax_breakdown[0].vat_category_code,
        VatCategoryCode::G
    );

    // Place order to GP using recalculated 74.92 EUR -> succeeds cleanly (no 409 loop!).
    let mut gp_addr = sample_address();
    gp_addr.city = "Pointe-à-Pitre".to_owned();
    gp_addr.postcode = "97110".to_owned();
    gp_addr.country_code = "GP".to_owned();

    let mut checkout = make_checkout_input(token, "74.92");
    checkout.shipping_address = Some(gp_addr);

    let placed = place_order(&app_pool, &checkout, &provider)
        .await
        .expect("DOM GP checkout must succeed without 409 price_changed");
    assert_eq!(placed.grand_total_display, "74,92\u{202F}€");
}

/// Review regression: active `product_promotions` are applied consistently across
/// `/bootstrap`, `/resolve`, and `cart`.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn review_active_promotion_matches_between_bootstrap_resolve_and_cart(pool: PgPool) {
    let report = install_demo_data(&pool).await.expect("demo install");
    let channel_id: Uuid =
        sqlx::query_scalar("SELECT channel_id FROM stores WHERE is_default = TRUE")
            .fetch_one(&pool)
            .await
            .expect("default channel");

    sqlx::query(
        r#"
        INSERT INTO product_promotions (product_id, channel_id, currency_code, tax_included, promotional_price, valid_period)
        VALUES ($1, $2, 'EUR', TRUE, 69.90, tstzrange(now() - interval '1 hour', now() + interval '1 day', '[)'))
        "#,
    )
    .bind(report.demo_product_id)
    .bind(channel_id)
    .execute(&pool)
    .await
    .expect("insert promo");

    let app_pool = connect_as_gelyan_app(&pool).await;

    let card = demo_card(&app_pool, report.demo_product_id).await;
    assert_eq!(card.price_display, "69,90\u{202F}€");

    let resolved = resolve_storefront_path(&app_pool, DEMO_PRODUCT_SLUG, None)
        .await
        .expect("resolve");
    match resolved {
        gelyan_core::ResolvedStorefrontRoute::Product { product, .. } => {
            assert_eq!(product.price_display, "69,90\u{202F}€");
        }
        other => panic!("expected Product, got {other:?}"),
    }

    let cart = add_cart_item(
        &app_pool,
        None,
        None,
        report.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("cart with promo");
    assert_eq!(cart.cart.grand_total_display, "69,90\u{202F}€");
}

/// Review regression: archiving or disabling a product already in a cart keeps the cart readable
/// (`is_available = false`, excluded from totals) so the shopper can remove it, while `place_order`
/// strictly blocks checkout with `409 product_unavailable` until the line is removed.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn review_disabled_product_remains_removable_from_cart_and_blocks_checkout(pool: PgPool) {
    let seeded = seed_baseline(&pool).await.expect("seed");
    let prod_a = insert_test_product(&pool, &seeded, "AVAIL-A", "avail-a", "89.90", 10).await;
    let prod_b = insert_test_product(&pool, &seeded, "AVAIL-B", "avail-b", "25.00", 10).await;

    let app_pool = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();

    let cart1 = add_cart_item(&app_pool, None, None, prod_a, Decimal::ONE, json!({}))
        .await
        .expect("add product A");
    let token = cart1.cart_token.expect("token");
    let cart2 = add_cart_item(
        &app_pool,
        Some(&token),
        None,
        prod_b,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("add product B");
    assert_eq!(cart2.cart.grand_total_display, "114,90\u{202F}€");
    assert!(!cart2.cart.has_unavailable_items);

    // Archive product A after it was added to the cart.
    sqlx::query("UPDATE products SET status = 'archived' WHERE id = $1")
        .bind(prod_a)
        .execute(&pool)
        .await
        .expect("archive product A");

    // 1. GET /cart MUST stay readable (200), exposing item.id + is_available=false excluded from totals!
    let readable = get_guest_cart(&app_pool, Some(&token), None)
        .await
        .expect("cart with archived product must stay readable so shopper can remove it");
    assert!(readable.cart.has_unavailable_items);
    assert_eq!(readable.cart.items.len(), 2);
    let item_a = readable
        .cart
        .items
        .iter()
        .find(|i| i.product_id == prod_a)
        .expect("item A present");
    let item_b = readable
        .cart
        .items
        .iter()
        .find(|i| i.product_id == prod_b)
        .expect("item B present");
    assert!(!item_a.is_available);
    assert_eq!(item_a.row_total_incl_tax.display(), "0.00");
    assert!(item_b.is_available);
    assert_eq!(
        readable.cart.grand_total_display, "25,00\u{202F}€",
        "unavailable item must be excluded from totals"
    );

    // 2. PlaceOrder MUST still strictly fail with 409 product_unavailable while item A is in cart.
    let order_err = place_order(
        &app_pool,
        &make_checkout_input(token.clone(), "25.00"),
        &provider,
    )
    .await
    .expect_err("place_order must reject archived product");
    assert!(matches!(
        order_err,
        GelyanError::ConflictDetail { ref code, .. } if code == "product_unavailable"
    ));

    // 3. Removing item A via DELETE /cart/items/{id} unblocks the cart and checkout succeeds for B!
    let cleaned = remove_cart_item(&app_pool, &token, item_a.id)
        .await
        .expect("remove unavailable item");
    assert!(!cleaned.cart.has_unavailable_items);
    assert_eq!(cleaned.cart.items.len(), 1);
    assert_eq!(cleaned.cart.grand_total_display, "25,00\u{202F}€");

    let placed = place_order(&app_pool, &make_checkout_input(token, "25.00"), &provider)
        .await
        .expect("checkout must succeed once unavailable item is removed");
    assert_eq!(placed.grand_total_display, "25,00\u{202F}€");
}

struct FailingPhase2Provider;

#[async_trait]
impl PaymentProvider for FailingPhase2Provider {
    fn code(&self) -> &'static str {
        "bank_transfer"
    }
    fn title(&self) -> &str {
        "Bank Transfer (Simulated Failure)"
    }
    fn is_enabled(&self) -> bool {
        true
    }
    fn order_expiration_seconds(&self) -> i64 {
        7 * 86_400
    }
    async fn initiate_payment(
        &self,
        _ctx: &PaymentInitiationContext,
    ) -> Result<PaymentInitiationResult, GelyanError> {
        Err(GelyanError::ServiceUnavailable {
            message: "simulated upstream PSP timeout".to_owned(),
        })
    }
}

/// Review regression: Phase 2 payment initiation failure after COMMIT returns structured 503
/// with `order_id`, `order_number`, `tracking_token`, and `retryable: true` so nothing is lost.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn review_phase2_failure_returns_retryable_503_preserving_order_credentials(pool: PgPool) {
    let report = install_demo_data(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;

    let cart = add_cart_item(
        &app_pool,
        None,
        None,
        report.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("add product");
    let token = cart.cart_token.expect("token");

    let err = place_order(
        &app_pool,
        &make_checkout_input(token, "89.90"),
        &FailingPhase2Provider,
    )
    .await
    .expect_err("Phase 2 provider failure must return PaymentInitiationRetryable");

    match err {
        GelyanError::PaymentInitiationRetryable {
            code, extensions, ..
        } => {
            assert_eq!(code, "payment_initiation_failed");
            assert_eq!(extensions.get("retryable"), Some(&json!(true)));
            assert!(
                extensions
                    .get("order_id")
                    .and_then(|v| v.as_str())
                    .is_some()
            );
            assert!(
                extensions
                    .get("order_number")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.starts_with("ORD-"))
            );
            assert!(
                extensions
                    .get("tracking_token")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.is_empty())
            );
        }
        other => panic!("expected PaymentInitiationRetryable, got {other:?}"),
    }
}

/// Review regression: `GET /cart` without token creates ZERO rows in `carts`.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn review_get_guest_cart_without_token_inserts_zero_rows(pool: PgPool) {
    let _ = install_demo_data(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;

    for _ in 0..5 {
        let resp = get_guest_cart(&app_pool, None, None)
            .await
            .expect("ephemeral empty cart");
        assert!(resp.cart_token.is_none());
        assert!(resp.cart.items.is_empty());
        assert_eq!(resp.cart.grand_total_display, "0,00\u{202F}€");
    }

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM carts")
        .fetch_one(&app_pool)
        .await
        .expect("cart count");
    assert_eq!(
        count, 0,
        "GET /cart without token must never insert into carts"
    );
}
