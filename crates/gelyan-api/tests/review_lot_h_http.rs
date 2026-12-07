//! P0 review Lot H — HTTP contract of the robustness fixes (`gelyan_app` pool):
//! - `m6`:  `POST /api/store/v1/cart/items` answers `422 validation_failed` for non-empty
//!   `custom_options` and accepts `{}` / `null`;
//! - `m10`: `POST /api/store/v1/orders/{id}/payment-attempts` answers
//!   `422 payment_provider_not_retryable` for a bank-transfer order (Stripe retries are covered
//!   end-to-end by `gelyan-payment-stripe/tests/stripe_t8_t9_t10.rs`).

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::dto::{CartResponseDto, PlaceOrderResponseDto};
use gelyan_api::{AppState, build_storefront_router};
use gelyan_core::install_demo_data;
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::ProblemDetails;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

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

async fn post(
    app: &Router,
    uri: &str,
    cart_token: Option<&str>,
    body: Value,
) -> (StatusCode, Vec<u8>) {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = cart_token {
        req = req.header("x-cart-token", token);
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    (
        status,
        to_bytes(resp.into_body(), 256 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
}

fn problem(bytes: &[u8]) -> ProblemDetails {
    serde_json::from_slice(bytes).expect("RFC 9457 problem details")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m6_and_m10_http_contract(pool: PgPool) {
    let report = install_demo_data(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;
    let app = build_storefront_router(AppState::with_payment_provider(
        app_pool,
        true,
        Arc::new(BankTransferProvider::demo()),
    ));

    // m6: non-empty custom options are rejected before any cart is created.
    let (status, body) = post(
        &app,
        "/api/store/v1/cart/items",
        None,
        json!({ "product_id": report.demo_product_id, "qty": "1", "custom_options": { "gift": "hi" } }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem(&body).problem_type,
        "urn:gelyan:error:validation_failed"
    );

    for options in [json!({}), Value::Null] {
        let (status, _) = post(
            &app,
            "/api/store/v1/cart/items",
            None,
            json!({ "product_id": report.demo_product_id, "qty": "1", "custom_options": options }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "custom_options {options} accepted");
    }

    // m6: the cumulative line quantity is capped at 10 000.
    let (status, body) = post(
        &app,
        "/api/store/v1/cart/items",
        None,
        json!({ "product_id": report.demo_product_id, "qty": "6000" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cart: CartResponseDto = serde_json::from_slice(&body).unwrap();
    let token = cart.cart_token.expect("cart token");
    let (status, body) = post(
        &app,
        "/api/store/v1/cart/items",
        Some(&token),
        json!({ "product_id": report.demo_product_id, "qty": "5000" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem(&body).problem_type,
        "urn:gelyan:error:validation_failed"
    );

    // m10: a bank-transfer order cannot open a payment retry.
    let (status, body) = post(
        &app,
        "/api/store/v1/cart/items",
        None,
        json!({ "product_id": report.demo_product_id, "qty": "1" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let cart: CartResponseDto = serde_json::from_slice(&body).unwrap();
    let token = cart.cart_token.expect("cart token");
    let address = json!({
        "first_name": "Alice",
        "last_name": "Martin",
        "street_line1": "10 rue de Rivoli",
        "city": "Paris",
        "postcode": "75001",
        "country_code": "FR"
    });
    let (status, body) = post(
        &app,
        "/api/store/v1/checkout/place-order",
        Some(&token),
        json!({
            "customer_email": "alice@example.invalid",
            "customer_first_name": "Alice",
            "customer_last_name": "Martin",
            "billing_address": address,
            "shipping_address": address,
            "payment_provider_code": "bank_transfer",
            "terms_accepted": true,
            "terms_version": "v1.0-fr",
            "expected_grand_total": { "amount": "89.90", "currency": "EUR" }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let placed: PlaceOrderResponseDto = serde_json::from_slice(&body).unwrap();

    let (status, body) = post(
        &app,
        &format!("/api/store/v1/orders/{}/payment-attempts", placed.order_id),
        None,
        json!({
            "tracking_token": placed.tracking_token,
            "payment_provider_code": "bank_transfer"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem(&body).problem_type,
        "urn:gelyan:error:payment_provider_not_retryable"
    );
}
