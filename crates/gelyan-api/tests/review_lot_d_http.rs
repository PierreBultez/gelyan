//! P0 review Lot D over HTTP: payment alerts endpoints (`m11`) and the manual refund rule (`m3`),
//! exercised through the real router on a `gelyan_app` pool.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::{
    ConfigService, CreateAdminInput, MasterKey, PlaceOrderInput, add_cart_item, create_admin_user,
    install_test_catalog, place_order, record_payment_alert,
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
    let demo = install_test_catalog(&pool).await.expect("demo");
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

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn invoicing_authentication_roles_csrf_and_openapi(owner: PgPool) {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .expect("runtime pool");
    let demo = install_test_catalog(&owner).await.expect("demo fixtures");
    let registry = Arc::new(GelyanBuilder::new().build().expect("registry"));
    let config = Arc::new(ConfigService::from_registry(
        owner.clone(),
        MasterKey::generate(),
        &registry,
    ));
    let app = build_app_router(
        AppState::new(
            pool.clone(),
            registry,
            config,
            AppStateConfig {
                cookie_secure: false,
                ..AppStateConfig::default()
            },
        ),
        &[],
        None,
    );
    let mut sessions = Vec::new();
    for role in ["operator", "admin", "super_admin"] {
        let email = format!("{role}-invoicing@example.test");
        let password = "InvoicingRoleTest!2026";
        create_admin_user(
            &owner,
            &CreateAdminInput {
                email: email.clone(),
                password: password.to_owned(),
                first_name: "Test".to_owned(),
                last_name: "Invoicing".to_owned(),
                role_code: role.to_owned(),
            },
        )
        .await
        .expect("create user");
        sessions.push((role, login_cookie(&app, &email, password).await));
    }

    let absent = Uuid::now_v7();
    let openapi: Value =
        serde_json::from_str(&gelyan_api::openapi_json().expect("OpenAPI")).expect("OpenAPI JSON");
    let operations = [
        (Method::GET, "/orders/{order_id}/shipments", None, false),
        (
            Method::POST,
            "/orders/{order_id}/shipments",
            Some(json!({})),
            false,
        ),
        (
            Method::POST,
            "/shipments/{id}/transition",
            Some(json!({"status": "delivered"})),
            false,
        ),
        (
            Method::POST,
            "/shipments/{id}/tracks",
            Some(json!({"carrier_code": "postal", "tracking_number": "TEST"})),
            false,
        ),
        (
            Method::DELETE,
            "/shipments/{id}/tracks/{track_id}",
            None,
            false,
        ),
        (Method::GET, "/invoices", None, false),
        (Method::GET, "/orders/{order_id}/invoices", None, false),
        (
            Method::POST,
            "/orders/{order_id}/invoices",
            Some(json!({})),
            true,
        ),
        (Method::GET, "/invoices/{id}", None, false),
        (Method::GET, "/credit-memos", None, false),
        (Method::GET, "/orders/{order_id}/credit-memos", None, false),
        (
            Method::POST,
            "/orders/{order_id}/credit-memos",
            Some(json!({"invoice_id": absent, "refund_mode": "offline"})),
            true,
        ),
        (Method::GET, "/credit-memos/{id}", None, false),
        (
            Method::POST,
            "/payment-refunds/{id}/confirm",
            Some(json!({})),
            true,
        ),
        (Method::POST, "/payment-refunds/{id}/retry", None, true),
        (
            Method::POST,
            "/orders/{order_id}/cancel-items",
            Some(json!({"items": [{"order_item_id": absent, "qty": "1"}]})),
            true,
        ),
    ];
    for (method, path, body, financial) in operations {
        let openapi_path = format!("/api/admin/v1{path}");
        let mut uri = openapi_path.clone();
        for path_param in ["{id}", "{order_id}", "{track_id}"] {
            uri = uri.replace(path_param, &absent.to_string());
        }
        let schema = &openapi["paths"][&openapi_path][method.as_str().to_lowercase()];
        let mutation = method != Method::GET;
        let csrf_required = schema["parameters"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| entry["name"] == "X-Gelyan-Client" && entry["required"] == true);
        assert!(
            schema["security"][0]["adminSession"].is_array(),
            "{method} {path}"
        );
        assert_eq!(csrf_required, mutation, "{method} {path}");
        if mutation {
            let denied = schema["responses"]["403"]["description"]
                .as_str()
                .expect("403");
            assert!(denied.contains("csrf_header_missing"), "{method} {path}");
            assert_eq!(
                denied.contains("insufficient_role"),
                financial,
                "{method} {path}"
            );
        }
        let send = |cookie: Option<&str>, csrf: bool| {
            let mut request = Request::builder().method(method.clone()).uri(&uri);
            if let Some(cookie) = cookie {
                request = request.header(header::COOKIE, cookie);
            }
            if csrf {
                request = request.header(CSRF_CLIENT_HEADER, "invoicing-matrix-test");
            }
            let request = match &body {
                Some(body) => request
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string())),
                None => request.body(Body::empty()),
            }
            .expect("request");
            let app = app.clone();
            async move {
                let response = app.oneshot(request).await.expect("response");
                assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
                let status = response.status();
                let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
                let payload: Value = serde_json::from_slice(&bytes).expect("JSON payload");
                (status, payload)
            }
        };
        let (anonymous, _) = send(None, mutation).await;
        assert_eq!(anonymous, StatusCode::UNAUTHORIZED, "{method} {path}");
        for (role, session) in &sessions {
            if mutation {
                let (status, payload) = send(Some(session), false).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{role} {method} {path}");
                assert_eq!(payload["type"], "urn:gelyan:error:csrf_header_missing");
            }
            let (status, payload) = send(Some(session), mutation).await;
            if financial && *role == "operator" {
                assert_eq!(status, StatusCode::FORBIDDEN, "{role} {method} {path}");
                assert_eq!(payload["type"], "urn:gelyan:error:insufficient_role");
            } else if matches!(path, "/invoices" | "/credit-memos") {
                assert_eq!(status, StatusCode::OK, "{role} {method} {path}");
            } else {
                assert_eq!(
                    status,
                    StatusCode::NOT_FOUND,
                    "{role} {method} {path}: {payload}"
                );
            }
        }
    }

    // Exercise the new amendment entry point and verify monetary data from successful writes.
    sqlx::query(
        "INSERT INTO config_values (scope_type, module_id, path, value_json)
        VALUES ('global', 'core_sales_invoicing', 'auto_invoice_on_payment', 'false'::jsonb)",
    )
    .execute(&pool)
    .await
    .expect("manual invoicing");
    let product = add_cart_item(
        &pool,
        None,
        None,
        demo.demo_product_id,
        Decimal::TWO,
        json!({}),
    )
    .await
    .expect("cart");
    let address = Address {
        first_name: "Claire".to_owned(),
        last_name: "Dupont".to_owned(),
        company: None,
        street_line1: "12 Rue de la Paix".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75002".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    };
    let placed = place_order(
        &pool,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: product.cart_token.expect("token"),
            customer_email: "buyer@example.test".to_owned(),
            customer_first_name: "Claire".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: address.clone(),
            shipping_address: Some(address),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: product.cart.grand_total,
        },
        &BankTransferProvider::demo(),
    )
    .await
    .expect("checkout");
    let confirmed = gelyan_core::confirm_bank_transfer(
        &pool,
        placed.order_id,
        &gelyan_core::ConfirmBankTransferInput {
            received_amount: placed.grand_total,
            bank_reference: None,
            received_at: None,
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect("capture");
    let admin = &sessions[1].1;
    let post = async |suffix: &str, body: Value, status: StatusCode| {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/api/admin/v1/orders/{}/{suffix}", confirmed.id))
                    .header(header::COOKIE, admin)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(CSRF_CLIENT_HEADER, "review-retest")
                    .body(Body::from(body.to_string()))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let actual = response.status();
        let body = to_bytes(response.into_body(), 1 << 20).await.expect("body");
        assert_eq!(
            actual,
            status,
            "response: {}",
            String::from_utf8_lossy(&body)
        );
        if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).expect("JSON payload")
        }
    };
    let item_id = confirmed.items[0].id;
    post(
        "cancel-items",
        json!({"items": [{"order_item_id": item_id, "qty": "1"}]}),
        StatusCode::NO_CONTENT,
    )
    .await;
    let invoice = post("invoices", json!({}), StatusCode::CREATED).await;
    assert_eq!(invoice["items"][0]["qty"], "1");
    assert!(invoice["grand_total"].is_string());
    assert!(invoice["grand_total_display"].is_string());
    let credit = post("credit-memos", json!({
        "invoice_id": invoice["id"], "refund_mode": "offline", "items": [{"order_item_id": item_id, "qty": "1"}]
    }), StatusCode::CREATED).await;
    assert!(credit["grand_total"].is_string());
    assert!(credit["grand_total_display"].is_string());
    assert!(credit["refund"]["amount"].is_string());
    assert!(credit["refund"]["amount_display"].is_string());
}
