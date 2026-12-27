//! P1.3a review over HTTP: the mail queue endpoints are restricted by role, a search term
//! only travels in a request body, retries are reserved atomically and the delivery health
//! indicator is exposed — exercised through the real router on a `gelyan_app` pool.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::{
    ConfigService, CreateAdminInput, MasterKey, PlaceOrderInput, add_cart_item, create_admin_user,
    install_test_catalog, place_order,
};
use gelyan_ext::{GelyanBuilder, NoopSearchEngine};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::Address;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    csrf: bool,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if csrf {
        builder = builder.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    }
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
    .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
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
async fn mail_queue_is_role_restricted_and_searches_privately(owner: PgPool) {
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
    let demo = install_test_catalog(&pool).await.expect("demo");
    for (email, password, role) in [
        (
            "admin-mail@gelyan.local",
            "SuperSecretPassword!2026",
            "admin",
        ),
        (
            "root-mail@gelyan.local",
            "RootSecretPassword!2026",
            "super_admin",
        ),
        ("ops-mail@gelyan.local", "OperatorPassword!2026", "operator"),
    ] {
        create_admin_user(
            &pool,
            &CreateAdminInput {
                email: email.to_owned(),
                password: password.to_owned(),
                first_name: "Test".to_owned(),
                last_name: role.to_owned(),
                role_code: role.to_owned(),
            },
        )
        .await
        .expect("admin user");
    }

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
            pricing_revision: None,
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

    let registry = Arc::new(
        GelyanBuilder::new()
            .register_module(bank.clone())
            .register_payment_provider(bank)
            .with_search_engine(Arc::new(NoopSearchEngine))
            .build()
            .expect("registry"),
    );
    // Same wiring as `gelyan-server`: core sections (incl. `core_mail`) + module sections.
    let mut schemas = gelyan_core::core_config_sections_with_metadata();
    schemas.extend_from_slice(registry.config_sections_with_metadata());
    let config = Arc::new(
        ConfigService::new_with_metadata(pool.clone(), MasterKey::generate(), schemas)
            .expect("config service")
            .with_validators(registry.modules().to_vec()),
    );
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
    let admin = login_cookie(&app, "admin-mail@gelyan.local", "SuperSecretPassword!2026").await;
    let root = login_cookie(&app, "root-mail@gelyan.local", "RootSecretPassword!2026").await;
    let ops = login_cookie(&app, "ops-mail@gelyan.local", "OperatorPassword!2026").await;

    let (status, _) = send(
        &app,
        Method::GET,
        "/api/admin/v1/mail/outbox",
        None,
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Every mail queue operation is refused to the operator role.
    let (status, list) = send(
        &app,
        Method::GET,
        "/api/admin/v1/mail/outbox",
        Some(&admin),
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["total"], 1);
    let id = list["items"][0]["id"].as_str().expect("id").to_owned();
    assert_eq!(list["items"][0]["recipient_email"], "claire@example.test");
    assert_eq!(list["items"][0]["context"]["kind"], "order");
    assert_eq!(
        list["items"][0]["context"]["reference"],
        json!(placed.order_number)
    );
    for (method, uri, csrf, body) in [
        (
            Method::GET,
            "/api/admin/v1/mail/outbox".to_owned(),
            false,
            None,
        ),
        (
            Method::POST,
            "/api/admin/v1/mail/outbox/search".to_owned(),
            true,
            Some(json!({ "q": "claire" })),
        ),
        (
            Method::GET,
            "/api/admin/v1/mail/health".to_owned(),
            false,
            None,
        ),
        (
            Method::GET,
            format!("/api/admin/v1/mail/outbox/{id}"),
            false,
            None,
        ),
        (
            Method::POST,
            format!("/api/admin/v1/mail/outbox/{id}/retry"),
            true,
            Some(json!({ "accept_relay_change": false })),
        ),
    ] {
        let (status, problem) = send(&app, method, &uri, Some(&ops), csrf, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(
            problem["type"], "urn:gelyan:error:insufficient_role",
            "{uri}"
        );
    }

    // No search term in a URL: unknown query parameters are refused.
    let (status, _) = send(
        &app,
        Method::GET,
        "/api/admin/v1/mail/outbox?q=claire%40example.test",
        Some(&admin),
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, found) = send(
        &app,
        Method::POST,
        "/api/admin/v1/mail/outbox/search",
        Some(&root),
        true,
        Some(json!({ "q": placed.order_number, "limit": 10 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found["total"], 1);
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/admin/v1/mail/outbox/search",
        Some(&admin),
        true,
        Some(json!({ "q": "a".repeat(101) })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = send(
        &app,
        Method::POST,
        "/api/admin/v1/mail/outbox/search",
        Some(&admin),
        false,
        Some(json!({ "q": "claire" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a POST without the anti-CSRF header is refused"
    );

    let (status, detail) = send(
        &app,
        Method::GET,
        &format!("/api/admin/v1/mail/outbox/{id}"),
        Some(&admin),
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(detail["idempotency_key"].as_str().is_some());
    assert!(
        detail.get("payload").is_none(),
        "no internal payload is exposed"
    );
    let (status, _) = send(
        &app,
        Method::GET,
        "/api/admin/v1/mail/outbox/not-a-uuid",
        Some(&admin),
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(
        &app,
        Method::POST,
        &format!("/api/admin/v1/mail/outbox/{id}/retry"),
        Some(&admin),
        true,
        Some(json!({ "force": true })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown retry option"
    );

    // A pending intent is not retryable.
    let (status, problem) = send(
        &app,
        Method::POST,
        &format!("/api/admin/v1/mail/outbox/{id}/retry"),
        Some(&admin),
        true,
        Some(json!({ "accept_relay_change": false })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["type"], "urn:gelyan:error:not_retryable");

    // Unsafe mail settings are refused at save time, field by field, and nothing is stored.
    let (status, problem) = send(
        &app,
        Method::PUT,
        "/api/admin/v1/config/values",
        Some(&admin),
        true,
        Some(json!({
            "scope_type": "global",
            "updates": [
                { "module_id": "core_mail", "path": "smtp_security", "value": "none" },
                { "module_id": "core_mail", "path": "smtp_host", "value": "localhost.attacker.example" },
                { "module_id": "core_mail", "path": "links_base_url", "value": "https://boutique.example/chemin?x=1" }
            ]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["type"], "urn:gelyan:error:invalid_mail_config");
    let stored: i64 =
        sqlx::query_scalar("SELECT count(*) FROM config_values WHERE module_id = 'core_mail'")
            .fetch_one(&owner)
            .await
            .expect("count");
    assert_eq!(stored, 0, "the whole update was rolled back");

    let (status, health) = send(
        &app,
        Method::GET,
        "/api/admin/v1/mail/health",
        Some(&admin),
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["status"], "ok");
    assert_eq!(health["due_count"], 1);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn withdrawal_intake_has_private_idempotent_http_contract(owner: PgPool) {
    use uuid::Uuid;

    gelyan_core::seed_baseline(&owner).await.unwrap();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .unwrap();
    let bank = Arc::new(BankTransferProvider::demo());
    let app = build_app_router(
        AppState::with_payment_provider(pool, true, bank).with_native_withdrawal(true),
        &[],
        None,
    );
    let path = "/api/store/v1/withdrawals";
    let key = Uuid::new_v4().to_string();
    let statement = json!({
        "given_name": "Léa",
        "family_name": "Martin",
        "submitted_order_reference": "Référence inconnue",
        "receipt_email": "lea@example.invalid"
    });
    let send = |key: &str, body: &Value| {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header("Idempotency-Key", key)
            .body(Body::from(body.to_string()))
            .unwrap();
        app.clone().oneshot(request)
    };
    let first = send(&key, &statement).await.unwrap();
    assert_eq!(first.status(), StatusCode::CREATED);
    assert!(
        first.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    let first = to_bytes(first.into_body(), 64 * 1024).await.unwrap();
    let replay = send(&key, &statement).await.unwrap();
    assert_eq!(replay.status(), StatusCode::CREATED);
    assert_eq!(
        to_bytes(replay.into_body(), 64 * 1024).await.unwrap(),
        first
    );
    let first: Value = serde_json::from_slice(&first).unwrap();
    assert!(first.get("order_id").is_none());
    assert!(first.get("match_status").is_none());
    assert_eq!(first["declaration"]["receipt_email"], "lea@example.invalid");

    let mut changed = statement.clone();
    changed["receipt_email"] = json!("autre@example.invalid");
    assert_eq!(
        send(&key, &changed).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        send("nope", &statement).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut long = statement;
    long["reason"] = json!("é".repeat(2001));
    assert_eq!(
        send(&Uuid::new_v4().to_string(), &long)
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (status, _) = send_get_case(&app, &first["case_reference"]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn send_get_case(app: &axum::Router, id: &Value) -> (StatusCode, Value) {
    let path = format!("/api/store/v1/withdrawals/{}", id.as_str().unwrap());
    send(app, Method::GET, &path, None, false, None).await
}
