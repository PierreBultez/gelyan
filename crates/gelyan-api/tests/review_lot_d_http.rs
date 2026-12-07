//! P0 review Lot D over HTTP: payment alerts endpoints (`m11`) and the manual refund rule (`m3`),
//! exercised through the real router on a `gelyan_app` pool.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::{
    ConfigService, CreateAdminInput, MasterKey, PlaceOrderInput, add_cart_item, create_admin_user,
    install_demo_data, place_order, record_payment_alert,
};
use gelyan_ext::{GelyanBuilder, NoopSearchEngine};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::Address;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    csrf: bool,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if csrf {
        builder = builder.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::empty()).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, body)
}

async fn login_cookie(app: &axum::Router, email: &str, password: &str) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .body(Body::from(
                    json!({ "email": email, "password": password }).to_string(),
                ))
                .expect("login request"),
        )
        .await
        .expect("login");
    assert_eq!(response.status(), StatusCode::OK);
    response.headers()[header::SET_COOKIE]
        .to_str()
        .expect("cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned()
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn payment_alerts_and_manual_refund_rule_over_http(owner: PgPool) {
    let options = (*owner.connect_options()).clone();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .expect("runtime role pool");
    let demo = install_demo_data(&pool).await.expect("demo");
    create_admin_user(
        &pool,
        &CreateAdminInput {
            email: "admin-lotd@gelyan.local".to_owned(),
            password: "SuperSecretPassword!2026".to_owned(),
            first_name: "Inès".to_owned(),
            last_name: "Garnier".to_owned(),
            role_code: "admin".to_owned(),
        },
    )
    .await
    .expect("admin");
    create_admin_user(
        &pool,
        &CreateAdminInput {
            email: "ops-lotd@gelyan.local".to_owned(),
            password: "OperatorPassword!2026".to_owned(),
            first_name: "Léo".to_owned(),
            last_name: "Opérateur".to_owned(),
            role_code: "operator".to_owned(),
        },
    )
    .await
    .expect("operator");

    let bank = Arc::new(BankTransferProvider::demo());
    let cart = add_cart_item(
        &pool,
        None,
        None,
        demo.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .expect("cart");
    let address = Address {
        first_name: "Claire".to_owned(),
        last_name: "Moreau".to_owned(),
        company: None,
        street_line1: "8 Place Bellecour".to_owned(),
        street_line2: None,
        city: "Lyon".to_owned(),
        region: None,
        postcode: "69002".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    };
    let placed = place_order(
        &pool,
        &PlaceOrderInput {
            cart_token: cart.cart_token.expect("token"),
            customer_email: "claire@example.test".to_owned(),
            customer_first_name: "Claire".to_owned(),
            customer_last_name: "Moreau".to_owned(),
            billing_address: address.clone(),
            shipping_address: Some(address),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        bank.as_ref(),
    )
    .await
    .expect("order");

    // A Stripe refund still being executed by the worker (owner fixture).
    let payment_id: Uuid = sqlx::query_scalar(
        "INSERT INTO order_payments (order_id, attempt_number, provider_code, method_title, provider_transaction_id, currency_code, amount_captured, status) VALUES ($1, 2, 'stripe', 'Carte bancaire', 'cs_test_lotd', 'EUR', 10.00, 'captured') RETURNING id",
    )
    .bind(placed.order_id)
    .fetch_one(&owner)
    .await
    .expect("stripe attempt");
    let refund_id: Uuid = sqlx::query_scalar(
        "INSERT INTO payment_refunds (order_payment_id, provider_code, currency_code, amount, status) VALUES ($1, 'stripe', 'EUR', 10.00, 'pending') RETURNING id",
    )
    .bind(payment_id)
    .fetch_one(&owner)
    .await
    .expect("refund");
    record_payment_alert(
        &pool,
        Uuid::now_v7(),
        &json!({
            "reason": "overpayment",
            "order_id": placed.order_id,
            "payment_refund_id": refund_id,
        }),
    )
    .await
    .expect("alert");

    let registry = Arc::new(
        GelyanBuilder::new()
            .register_module(bank.clone())
            .register_payment_provider(bank)
            .with_search_engine(Arc::new(NoopSearchEngine))
            .build()
            .expect("registry"),
    );
    let config = Arc::new(ConfigService::from_registry(
        pool.clone(),
        MasterKey::generate(),
        &registry,
    ));
    let state = AppState::new(
        pool.clone(),
        registry,
        config,
        AppStateConfig {
            demo_mode: true,
            cookie_secure: false,
            ..AppStateConfig::default()
        },
    );
    let app = build_app_router(state, &[], None);
    let admin = login_cookie(&app, "admin-lotd@gelyan.local", "SuperSecretPassword!2026").await;
    let ops = login_cookie(&app, "ops-lotd@gelyan.local", "OperatorPassword!2026").await;

    // Anonymous access is refused.
    let (status, _) = send(
        &app,
        Method::GET,
        "/api/admin/v1/payment-alerts",
        None,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Operators read alerts; the order detail exposes the server-side refund flag.
    let (status, list) = send(
        &app,
        Method::GET,
        "/api/admin/v1/payment-alerts",
        Some(&ops),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["open_total"], 1);
    assert_eq!(list["items"][0]["reason"], "overpayment");
    assert_eq!(list["items"][0]["amount_display"], "10,00\u{202F}€");
    let alert_id = list["items"][0]["id"]
        .as_str()
        .expect("alert id")
        .to_owned();

    let (status, detail) = send(
        &app,
        Method::GET,
        &format!("/api/admin/v1/orders/{}", placed.order_id),
        Some(&admin),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["refunds"][0]["can_mark_succeeded"], false);

    // m3: settling the in-flight Stripe refund by hand is a 409 problem.
    let (status, problem) = send(
        &app,
        Method::POST,
        &format!("/api/admin/v1/payment-refunds/{refund_id}/mark-succeeded"),
        Some(&admin),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        problem["type"],
        "urn:gelyan:error:refund_in_progress_at_provider"
    );

    // m11: acknowledging needs the anti-CSRF header, then works for any signed-in role.
    let ack_uri = format!("/api/admin/v1/payment-alerts/{alert_id}/acknowledge");
    let (status, _) = send(&app, Method::POST, &ack_uri, Some(&ops), false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, acked) = send(&app, Method::POST, &ack_uri, Some(&ops), true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(acked["acknowledged_by_display"], "Léo Opérateur");
    let (_, list) = send(
        &app,
        Method::GET,
        "/api/admin/v1/payment-alerts",
        Some(&ops),
        false,
    )
    .await;
    assert_eq!(list["open_total"], 0);
    let (_, all) = send(
        &app,
        Method::GET,
        "/api/admin/v1/payment-alerts?status=all",
        Some(&ops),
        false,
    )
    .await;
    assert_eq!(all["items"].as_array().map(Vec::len), Some(1));

    let (status, problem) = send(
        &app,
        Method::POST,
        &format!(
            "/api/admin/v1/payment-alerts/{}/acknowledge",
            Uuid::now_v7()
        ),
        Some(&ops),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(problem["status"], 404);
    let (status, _) = send(
        &app,
        Method::GET,
        "/api/admin/v1/payment-alerts?status=bogus",
        Some(&ops),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
