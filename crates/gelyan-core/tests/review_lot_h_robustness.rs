//! P0 review Lot H — robustness fixes, every runtime call under `gelyan_app`:
//! - `m6`:  non-empty `custom_options` are rejected and the merged cart line quantity is capped
//!   at `MAX_CART_ITEM_QTY` (sequential and concurrent `ON CONFLICT` merges, `update_cart_item`);
//! - `m7`:  the VAT destination never pairs the billing region with the shipping country;
//! - `m10`: offline providers (bank transfer) cannot open a payment retry;
//! - `m12`: the stale in-flight window is measured with the PostgreSQL clock, the test clock
//!   override still wins;
//! - `m17`: an active physical product requires `weight_grams > 0`; legacy weightless lines fail
//!   closed when quoting shipping;
//! - `m18`: Omnibus converts prices recorded on the opposite tax basis instead of dropping them.

use std::sync::Arc;

use async_trait::async_trait;
use gelyan_core::{
    CreateAdminProductInput, CreatePaymentAttemptInput, IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS,
    MAX_CART_ITEM_QTY, PlaceOrderInput, ProductChannelInput, ProductTranslationInput,
    UpdateAdminProductInput, add_cart_item, compute_lowest_price_30d_display,
    compute_omnibus_reference, create_admin_product, create_order_payment_attempt,
    create_order_payment_attempt_with_clock, install_test_catalog, place_order,
    quote_cart_shipping_rates, update_admin_product, update_cart_item,
};
use gelyan_ext::{
    PaymentInitiationContext, PaymentInitiationResult, PaymentProvider, ShippingCarrier,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_shipping_standard::StandardShippingCarrier;
use gelyan_types::{Address, CurrencyCode, GelyanError, Money};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use time::OffsetDateTime;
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

fn dec(v: &str) -> Decimal {
    v.parse().expect("decimal")
}

fn address(country: &str, region: Option<&str>, postcode: &str) -> Address {
    Address {
        first_name: "Camille".to_owned(),
        last_name: "Laurent".to_owned(),
        company: None,
        street_line1: "24 rue des Martyrs".to_owned(),
        street_line2: None,
        city: "Ville".to_owned(),
        region: region.map(str::to_owned),
        postcode: postcode.to_owned(),
        country_code: country.to_owned(),
        phone: None,
    }
}

fn checkout_input(
    cart_token: String,
    billing: Address,
    shipping: Option<Address>,
    provider_code: &str,
) -> PlaceOrderInput {
    PlaceOrderInput {
        pricing_revision: None,
        cart_token,
        customer_email: "camille@example.invalid".to_owned(),
        customer_first_name: "Camille".to_owned(),
        customer_last_name: "Laurent".to_owned(),
        billing_address: billing,
        shipping_address: shipping,
        buyer_company_name: None,
        buyer_siren: None,
        buyer_vat_number: None,
        payment_provider_code: provider_code.to_owned(),
        terms_accepted: true,
        terms_version: "v1.0-fr".to_owned(),
        expected_grand_total: Money::new(dec("89.90"), CurrencyCode::EUR),
    }
}

fn is_validation(err: &GelyanError, expected_code: &str, field: &str) -> bool {
    matches!(
        err,
        GelyanError::Validation { code, fields, .. }
            if code == expected_code && fields.contains_key(field)
    )
}

async fn line_qty(pool: &PgPool, cart_id: Uuid) -> Decimal {
    sqlx::query_scalar("SELECT COALESCE(SUM(qty), 0) FROM cart_items WHERE cart_id = $1")
        .bind(cart_id)
        .fetch_one(pool)
        .await
        .expect("line qty")
}

// ============================================================================
// m6 — custom_options & cumulative line quantity cap
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m6_rejects_non_empty_custom_options_and_accepts_empty_or_null(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let product = report.demo_product_id;

    let err = add_cart_item(
        &app,
        None,
        None,
        product,
        Decimal::ONE,
        json!({"gift": "hi"}),
    )
    .await
    .expect_err("non-empty custom_options must be rejected");
    assert!(is_validation(&err, "validation_failed", "custom_options"));
    let carts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cart_items")
        .fetch_one(&app)
        .await
        .expect("count");
    assert_eq!(carts, 0, "nothing is persisted for a rejected line");

    let cart = add_cart_item(&app, None, None, product, Decimal::ONE, json!({}))
        .await
        .expect("{} accepted");
    let token = cart.cart_token.expect("token");
    // `null` is normalized to `{}` and merges into the same line.
    add_cart_item(
        &app,
        Some(&token),
        None,
        product,
        Decimal::ONE,
        serde_json::Value::Null,
    )
    .await
    .expect("null accepted");
    let (lines, options): (i64, serde_json::Value) = sqlx::query_as(
        "SELECT COUNT(*), MIN(custom_options::text)::jsonb FROM cart_items WHERE cart_id = $1",
    )
    .bind(cart.cart.id)
    .fetch_one(&app)
    .await
    .expect("lines");
    assert_eq!((lines, options), (1, json!({})));
    assert_eq!(line_qty(&app, cart.cart.id).await, Decimal::from(2));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m6_caps_the_merged_line_quantity_sequentially_concurrently_and_on_update(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let product = report.demo_product_id;
    let max = Decimal::from(MAX_CART_ITEM_QTY);

    // Sequential: 6000 + 5000 > 10000 is rejected and leaves the line untouched.
    let cart = add_cart_item(&app, None, None, product, Decimal::from(6_000), json!({}))
        .await
        .expect("first add");
    let token = cart.cart_token.clone().expect("token");
    let err = add_cart_item(
        &app,
        Some(&token),
        None,
        product,
        Decimal::from(5_000),
        json!({}),
    )
    .await
    .expect_err("cumulative 11000 must be rejected");
    assert!(is_validation(&err, "validation_failed", "qty"));
    assert_eq!(line_qty(&app, cart.cart.id).await, Decimal::from(6_000));

    // Exactly reaching the cap is allowed.
    add_cart_item(
        &app,
        Some(&token),
        None,
        product,
        Decimal::from(4_000),
        json!({}),
    )
    .await
    .expect("6000 + 4000 == cap");
    assert_eq!(line_qty(&app, cart.cart.id).await, max);
    let err = add_cart_item(&app, Some(&token), None, product, Decimal::ONE, json!({}))
        .await
        .expect_err("cap + 1 rejected");
    assert!(is_validation(&err, "validation_failed", "qty"));

    // update_cart_item sets an absolute quantity, bounded by the same cap.
    let item_id: Uuid = sqlx::query_scalar("SELECT id FROM cart_items WHERE cart_id = $1")
        .bind(cart.cart.id)
        .fetch_one(&app)
        .await
        .expect("item");
    let err = update_cart_item(&app, &token, item_id, max + Decimal::ONE)
        .await
        .expect_err("update above cap rejected");
    assert!(is_validation(&err, "validation_failed", "qty"));
    update_cart_item(&app, &token, item_id, Decimal::from(3))
        .await
        .expect("update within cap");

    // Concurrent: two simultaneous 6000-unit adds on the same line — exactly one wins.
    let fresh = add_cart_item(&app, None, None, product, Decimal::ONE, json!({}))
        .await
        .expect("fresh cart");
    let fresh_token = fresh.cart_token.expect("token");
    update_cart_item(
        &app,
        &fresh_token,
        sqlx::query_scalar("SELECT id FROM cart_items WHERE cart_id = $1")
            .bind(fresh.cart.id)
            .fetch_one(&app)
            .await
            .expect("item"),
        Decimal::from(1),
    )
    .await
    .expect("noop update");
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let p = app.clone();
        let tok = fresh_token.clone();
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            add_cart_item(
                &p,
                Some(&tok),
                None,
                product,
                Decimal::from(6_000),
                json!({}),
            )
            .await
        }));
    }
    let mut ok = 0;
    let mut capped = 0;
    for h in handles {
        match h.await.expect("join") {
            Ok(_) => ok += 1,
            Err(err) if is_validation(&err, "validation_failed", "qty") => capped += 1,
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
    assert_eq!((ok, capped), (1, 1));
    assert_eq!(line_qty(&app, fresh.cart.id).await, Decimal::from(6_001));
}

// ============================================================================
// m7 — single-address VAT destination
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m7_shipping_country_never_inherits_the_billing_region(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();

    // Destination taxation for ES (voluntary OSS opt-in) with a standard 21% rule and a decoy
    // region-specific rule that would only match the BILLING region `IDF`.
    sqlx::query(
        "INSERT INTO config_values (scope_type, module_id, path, value_json) \
         VALUES ('global', 'core', 'tax.oss_opted_in', 'true'::jsonb)",
    )
    .execute(&pool)
    .await
    .expect("oss opt-in");
    for (region, rate, priority) in [("", "21.0000", 0), ("IDF", "50.0000", 10)] {
        sqlx::query(
            r#"
            INSERT INTO tax_rules (
                product_tax_class_id, customer_tax_class_id, country_code,
                region_code, postcode_pattern, rate, name, priority, valid_period
            )
            SELECT p.tax_class_id, ctc.id, 'ES', $2, '', $3, 'ES test', $4,
                   tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)')
            FROM products p, tax_classes ctc
            WHERE p.id = $1 AND ctc.code = 'customer_retail'
            "#,
        )
        .bind(report.demo_product_id)
        .bind(region)
        .bind(dec(rate))
        .bind(priority)
        .execute(&pool)
        .await
        .expect("ES tax rule");
    }

    let cart = add_cart_item(
        &app,
        None,
        None,
        report.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("cart");
    let token = cart.cart_token.expect("token");
    let placed = place_order(
        &app,
        &checkout_input(
            token,
            address("FR", Some("IDF"), "75009"),
            Some(address("ES", None, "28001")),
            "bank_transfer",
        ),
        &provider,
    )
    .await
    .expect("place order");

    let (rate, destination): (Decimal, Option<String>) = sqlx::query_as(
        r#"
        SELECT oi.tax_rate, o.vat_destination_country
        FROM order_items oi JOIN orders o ON o.id = oi.order_id
        WHERE o.id = $1
        "#,
    )
    .bind(placed.order_id)
    .fetch_one(&app)
    .await
    .expect("order line");
    assert_eq!(destination.as_deref(), Some("ES"));
    assert_eq!(
        rate,
        dec("21.0000"),
        "(ES, None) must resolve the ES standard rate, never the (ES, IDF) decoy"
    );
}

// ============================================================================
// m10 / m12 — payment retry capability & database clock
// ============================================================================

/// Hosted-session provider used to exercise the retry protocol without Stripe. The first
/// initiation returns no session id, which leaves attempt 1 `pending` with
/// `provider_transaction_id IS NULL` — exactly the "crashed before TX 3" in-flight state.
#[derive(Default)]
struct HostedMock {
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl PaymentProvider for HostedMock {
    fn code(&self) -> &'static str {
        "hosted_mock"
    }
    fn title(&self) -> &str {
        "Hosted mock"
    }
    fn order_expiration_seconds(&self) -> i64 {
        3_600
    }
    fn supports_hosted_session_retry(&self) -> bool {
        true
    }
    async fn initiate_payment(
        &self,
        ctx: &PaymentInitiationContext,
    ) -> Result<PaymentInitiationResult, GelyanError> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(PaymentInitiationResult {
            provider_transaction_id: (call > 0).then(|| format!("sess_{}", ctx.attempt_number)),
            redirect_url: Some("https://psp.example.invalid/pay".to_owned()),
            bank_transfer_instructions: None,
            metadata: json!({}),
        })
    }
}

fn retry_input(
    order_id: Uuid,
    tracking_token: &str,
    provider_code: &str,
) -> CreatePaymentAttemptInput {
    CreatePaymentAttemptInput {
        order_id,
        tracking_token: tracking_token.to_owned(),
        payment_provider_code: provider_code.to_owned(),
        success_url: None,
        cancel_url: None,
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m10_bank_transfer_orders_cannot_open_a_payment_retry(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let provider = BankTransferProvider::demo();

    let cart = add_cart_item(
        &app,
        None,
        None,
        report.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("cart");
    let fr = address("FR", None, "75009");
    let placed = place_order(
        &app,
        &checkout_input(
            cart.cart_token.expect("token"),
            fr.clone(),
            Some(fr),
            "bank_transfer",
        ),
        &provider,
    )
    .await
    .expect("place order");

    let err = create_order_payment_attempt(
        &app,
        &retry_input(placed.order_id, &placed.tracking_token, "bank_transfer"),
        &provider,
    )
    .await
    .expect_err("bank transfer has no hosted session to retry");
    assert!(is_validation(
        &err,
        "payment_provider_not_retryable",
        "payment_provider_code"
    ));
    let attempts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM order_payments WHERE order_id = $1")
            .bind(placed.order_id)
            .fetch_one(&app)
            .await
            .expect("attempts");
    assert_eq!(attempts, 1, "no new attempt is allocated");
}

/// A second hosted provider, to keep the cross-provider (`M3`) guard covered now that offline
/// providers are refused upfront (`m10`).
struct OtherHostedMock;

#[async_trait]
impl PaymentProvider for OtherHostedMock {
    fn code(&self) -> &'static str {
        "other_hosted_mock"
    }
    fn title(&self) -> &str {
        "Other hosted mock"
    }
    fn order_expiration_seconds(&self) -> i64 {
        3_600
    }
    fn supports_hosted_session_retry(&self) -> bool {
        true
    }
    async fn initiate_payment(
        &self,
        _ctx: &PaymentInitiationContext,
    ) -> Result<PaymentInitiationResult, GelyanError> {
        panic!("a refused cross-provider retry must never reach the PSP");
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m10_hosted_retry_still_refuses_cross_provider_attempts(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let provider = HostedMock::default();
    let cart = add_cart_item(
        &app,
        None,
        None,
        report.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("cart");
    let fr = address("FR", None, "75009");
    let placed = place_order(
        &app,
        &checkout_input(
            cart.cart_token.expect("token"),
            fr.clone(),
            Some(fr),
            "hosted_mock",
        ),
        &provider,
    )
    .await
    .expect("place order");

    let err = create_order_payment_attempt(
        &app,
        &retry_input(placed.order_id, &placed.tracking_token, "other_hosted_mock"),
        &OtherHostedMock,
    )
    .await
    .expect_err("cross-provider retry");
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "payment_provider_mismatch"),
        "{err:?}"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m12_in_flight_window_uses_the_database_clock_and_overrides_still_win(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let provider = HostedMock::default();

    let cart = add_cart_item(
        &app,
        None,
        None,
        report.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("cart");
    let fr = address("FR", None, "75009");
    let placed = place_order(
        &app,
        &checkout_input(
            cart.cart_token.expect("token"),
            fr.clone(),
            Some(fr),
            "hosted_mock",
        ),
        &provider,
    )
    .await
    .expect("place order");
    let input = retry_input(placed.order_id, &placed.tracking_token, "hosted_mock");

    // Attempt 1 is in flight (no session id persisted), last touched 30 s ago BY POSTGRESQL.
    sqlx::query(
        "UPDATE order_payments SET updated_at = now() - interval '30 seconds' WHERE order_id = $1",
    )
    .bind(placed.order_id)
    .execute(&pool)
    .await
    .expect("in-flight fixture");
    let err = create_order_payment_attempt(&app, &input, &provider)
        .await
        .expect_err("30 s < stale threshold: still in flight");
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "payment_attempt_in_progress"),
        "{err:?}"
    );

    // Past the threshold on the SQL clock: the SAME attempt is replayed.
    sqlx::query(
        "UPDATE order_payments SET updated_at = now() - $2::bigint * interval '1 second' \
         WHERE order_id = $1",
    )
    .bind(placed.order_id)
    .bind(IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS * 2)
    .execute(&pool)
    .await
    .expect("stale fixture");
    let replayed = create_order_payment_attempt(&app, &input, &provider)
        .await
        .expect("stale attempt replayed");
    assert_eq!(replayed.attempt_number, 1);
    assert_eq!(replayed.provider_transaction_id.as_deref(), Some("sess_1"));
    let (count, db_lag_secs): (i64, Decimal) = sqlx::query_as(
        "SELECT COUNT(*), EXTRACT(EPOCH FROM now() - MAX(updated_at)) \
         FROM order_payments WHERE order_id = $1",
    )
    .bind(placed.order_id)
    .fetch_one(&app)
    .await
    .expect("attempts");
    assert_eq!(count, 1, "no new attempt row");
    assert!(
        db_lag_secs >= Decimal::ZERO && db_lag_secs < Decimal::from(5),
        "recovery claim stamped with the database clock, lag {db_lag_secs}s"
    );

    // The deterministic test clock override still drives every comparison.
    let expires_at: OffsetDateTime =
        sqlx::query_scalar("SELECT expires_at FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&app)
            .await
            .expect("expires_at");
    let err = create_order_payment_attempt_with_clock(
        &app,
        &input,
        &provider,
        Some(expires_at + time::Duration::seconds(1)),
        IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS,
    )
    .await
    .expect_err("override past expires_at");
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "order_expired"),
        "{err:?}"
    );
}

// ============================================================================
// m17 — weight required for active physical products
// ============================================================================

fn product_input(
    sku: &str,
    status: &str,
    weight_grams: Option<i32>,
    scope: (Uuid, Uuid, Uuid, Uuid),
) -> CreateAdminProductInput {
    let (channel_id, store_id, tax_class_id, attribute_set_id) = scope;
    CreateAdminProductInput {
        rapidly_perishable: false,
        product_type: None,
        sku: sku.to_owned(),
        attribute_set_id,
        tax_class_id,
        status: status.to_owned(),
        visibility: "catalog_search".to_owned(),
        weight_grams,
        unit_measure: None,
        unit_quantity: None,
        is_withdrawal_excluded: false,
        withdrawal_exclusion_reason: None,
        gpsr_manufacturer: None,
        gpsr_eu_responsible: None,
        gpsr_safety_warnings_i18n: None,
        attributes: json!({}),
        channels: vec![ProductChannelInput {
            channel_id,
            is_enabled: true,
        }],
        translations: vec![ProductTranslationInput {
            store_id,
            name: format!("Produit {sku}"),
            slug: sku.to_ascii_lowercase(),
            short_description: None,
            description: None,
            meta_title: None,
            meta_description: None,
            attributes_i18n: json!({}),
        }],
        category_ids: vec![],
        inventory: None,
        initial_price: None,
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m17_active_physical_products_require_a_positive_weight(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&app)
            .await
            .expect("tax class");
    let scope = (
        report.baseline.channel_id,
        report.baseline.store_id,
        tax_class_id,
        report.baseline.default_attribute_set_id,
    );

    for weight in [None, Some(0), Some(-5)] {
        let err = create_admin_product(&app, &product_input("M17-ACTIVE", "active", weight, scope))
            .await
            .expect_err("active physical product without positive weight");
        assert!(
            is_validation(&err, "validation_failed", "weight_grams"),
            "{err:?}"
        );
    }

    // Drafts may omit the weight, but cannot be published without one.
    let draft = create_admin_product(&app, &product_input("M17-DRAFT", "draft", None, scope))
        .await
        .expect("weightless draft accepted");
    let err = update_admin_product(
        &app,
        draft.id,
        &UpdateAdminProductInput {
            status: Some("active".to_owned()),
            ..UpdateAdminProductInput::default()
        },
    )
    .await
    .expect_err("activation without weight");
    assert!(is_validation(&err, "validation_failed", "weight_grams"));
    let active = update_admin_product(
        &app,
        draft.id,
        &UpdateAdminProductInput {
            status: Some("active".to_owned()),
            weight_grams: Some(Some(350)),
            ..UpdateAdminProductInput::default()
        },
    )
    .await
    .expect("activation with weight");
    assert_eq!(
        (active.status.as_str(), active.weight_grams),
        ("active", Some(350))
    );
    let err = update_admin_product(
        &app,
        draft.id,
        &UpdateAdminProductInput {
            weight_grams: Some(None),
            ..UpdateAdminProductInput::default()
        },
    )
    .await
    .expect_err("clearing the weight of an active product");
    assert!(is_validation(&err, "validation_failed", "weight_grams"));

    // A virtual product needs no weight to be active.
    let virtual_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO products (sku, product_type, attribute_set_id, tax_class_id, status, visibility)
        VALUES ('M17-VIRTUAL', 'virtual', $1, $2, 'draft', 'catalog_search')
        RETURNING id
        "#,
    )
    .bind(report.baseline.default_attribute_set_id)
    .bind(tax_class_id)
    .fetch_one(&pool)
    .await
    .expect("virtual draft");
    let virtual_active = update_admin_product(
        &app,
        virtual_id,
        &UpdateAdminProductInput {
            status: Some("active".to_owned()),
            ..UpdateAdminProductInput::default()
        },
    )
    .await
    .expect("virtual product active without weight");
    assert_eq!(virtual_active.weight_grams, None);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m17_legacy_weightless_physical_line_fails_closed_when_quoting_shipping(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let carriers: Vec<Arc<dyn ShippingCarrier>> =
        vec![Arc::new(StandardShippingCarrier::with_defaults())];

    let cart = add_cart_item(
        &app,
        None,
        None,
        report.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("cart");
    let token = cart.cart_token.expect("token");
    assert!(
        !quote_cart_shipping_rates(&app, &token, &carriers)
            .await
            .expect("quote with weight")
            .is_empty()
    );

    // Legacy row written before `m17`: an active physical product without weight.
    sqlx::query("UPDATE products SET weight_grams = NULL WHERE id = $1")
        .bind(report.demo_product_id)
        .execute(&pool)
        .await
        .expect("legacy weightless product");
    let err = quote_cart_shipping_rates(&app, &token, &carriers)
        .await
        .expect_err("never quoted as 0 g");
    assert!(
        matches!(&err, GelyanError::Conflict { code, .. } if code == "product_weight_missing"),
        "{err:?}"
    );
}

// ============================================================================
// m18 — Omnibus converts opposite tax basis rows
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m18_omnibus_converts_ht_and_ttc_rows_into_the_channel_basis(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let product = report.demo_product_id;
    let channel = report.baseline.channel_id;

    let (base_price, channel_ttc): (Decimal, bool) = sqlx::query_as(
        r#"
        SELECT pp.price, ch.default_tax_included
        FROM product_prices pp JOIN channels ch ON ch.id = pp.channel_id
        WHERE pp.product_id = $1 AND pp.channel_id = $2 AND pp.valid_period @> now()
          AND pp.tax_included = ch.default_tax_included
        "#,
    )
    .bind(product)
    .bind(channel)
    .fetch_one(&app)
    .await
    .expect("demo base price");
    assert!(channel_ttc, "fixture: the demo channel sells TTC");
    assert_eq!(base_price, dec("89.90"));

    // 10 days ago the product sold at 50.00 € HT (= 60.00 € TTC at 20%), recorded in HT.
    sqlx::query(
        "INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, \
         effective_price, recorded_at) VALUES ($1, $2, 'EUR', FALSE, 50.00, now() - interval '10 days')",
    )
    .bind(product)
    .bind(channel)
    .execute(&pool)
    .await
    .expect("HT history");
    // A running TTC promotion at 70.00 € — NOT a genuine reduction against the 60.00 € TTC low.
    sqlx::query(
        "INSERT INTO product_promotions (product_id, channel_id, currency_code, tax_included, \
         promotional_price, valid_period) VALUES ($1, $2, 'EUR', TRUE, 70.00, \
         tstzrange(now() - interval '1 hour', now() + interval '5 days', '[)'))",
    )
    .bind(product)
    .bind(channel)
    .execute(&pool)
    .await
    .expect("TTC promotion");

    let now = OffsetDateTime::now_utc();
    let lowest = compute_lowest_price_30d_display(&app, product, channel, CurrencyCode::EUR, now)
        .await
        .expect("lowest 30d")
        .expect("has a price");
    assert!(
        lowest.starts_with("60,00"),
        "HT 50.00 → TTC 60.00, got {lowest}"
    );

    let omnibus = compute_omnibus_reference(&app, product, channel, CurrencyCode::EUR, now)
        .await
        .expect("omnibus")
        .expect("priced");
    assert!(omnibus.is_on_sale);
    assert_eq!(
        omnibus.reference_price.map(|m| m.amount),
        Some(dec("60.00")),
        "the HT low is converted, never ignored"
    );
    assert!(
        !omnibus.show_discount_badge,
        "70.00 € is not lower than the converted 60.00 € 30-day low"
    );

    // The merchant switches the channel to HT: TTC rows are converted the other way.
    sqlx::query("UPDATE channels SET default_tax_included = FALSE WHERE id = $1")
        .bind(channel)
        .execute(&pool)
        .await
        .expect("switch channel to HT");
    let omnibus = compute_omnibus_reference(&app, product, channel, CurrencyCode::EUR, now)
        .await
        .expect("omnibus HT")
        .expect("TTC base converted, not dropped");
    // 70.00 TTC / 1.20 = 58.333… → 58.33 HT; base 89.90 / 1.20 = 74.916… → 74.92 HT.
    assert_eq!(omnibus.current_price.amount, dec("58.33"));
    assert_eq!(
        omnibus.reference_price.map(|m| m.amount),
        Some(dec("50.00"))
    );
    let lowest = compute_lowest_price_30d_display(&app, product, channel, CurrencyCode::EUR, now)
        .await
        .expect("lowest 30d HT")
        .expect("has a price");
    assert!(lowest.starts_with("50,00"), "got {lowest}");
}
