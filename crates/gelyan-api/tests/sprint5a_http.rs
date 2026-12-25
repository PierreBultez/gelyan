use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::{
    ConfigService, CreateAdminInput, MasterKey, PlaceOrderInput, WorkerHeartbeat, add_cart_item,
    create_admin_user, install_test_catalog, place_order,
};
use gelyan_ext::{GelyanBuilder, NoopSearchEngine};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::Address;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

async fn login_cookie(app: &axum::Router, email: &str, password: &str) -> String {
    let resp = app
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
                .expect("req"),
        )
        .await
        .expect("login");
    assert_eq!(resp.status(), StatusCode::OK);
    resp.headers()
        .get(header::SET_COOKIE)
        .expect("set-cookie")
        .to_str()
        .expect("cookie str")
        .split(';')
        .next()
        .expect("cookie kv")
        .to_owned()
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn sprint5a_http_dashboard_orders_csv_products_tax_and_schema(pool: PgPool) {
    let options = (*pool.connect_options()).clone();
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
    let demo = install_test_catalog(&pool).await.expect("install demo");

    create_admin_user(
        &pool,
        &CreateAdminInput {
            email: "admin-s5@gelyan.local".to_owned(),
            password: "SuperSecretPassword!2026".to_owned(),
            first_name: "Claire".to_owned(),
            last_name: "Admin".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create super_admin");

    create_admin_user(
        &pool,
        &CreateAdminInput {
            email: "ops-s5@gelyan.local".to_owned(),
            password: "OperatorPassword!2026".to_owned(),
            first_name: "Léo".to_owned(),
            last_name: "Opérateur".to_owned(),
            role_code: "operator".to_owned(),
        },
    )
    .await
    .expect("create operator");

    // Place a bank-transfer order whose company name starts with `=SUM(A1:A2)` to verify CSV formula guard!
    let cart = add_cart_item(
        &pool,
        None,
        None,
        demo.demo_product_id,
        Decimal::from(2),
        json!({}),
    )
    .await
    .expect("add cart item");
    let bank_provider = Arc::new(BankTransferProvider::demo());
    let billing = Address {
        first_name: "Jean".to_owned(),
        last_name: "Formule".to_owned(),
        company: Some("=CMD|' /C calc'!A0".to_owned()),
        street_line1: "1 Rue Rivoli".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75001".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    };
    let placed = place_order(
        &pool,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: cart.cart_token.expect("token"),
            customer_email: "csv.guard@example.test".to_owned(),
            customer_first_name: "Jean".to_owned(),
            customer_last_name: "Formule".to_owned(),
            billing_address: billing.clone(),
            shipping_address: Some(billing),
            buyer_company_name: Some("=CMD|' /C calc'!A0".to_owned()),
            buyer_siren: Some("892345678".to_owned()),
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        bank_provider.as_ref(),
    )
    .await
    .expect("place order");

    let registry = Arc::new(
        GelyanBuilder::new()
            .register_module(bank_provider.clone())
            .register_payment_provider(bank_provider)
            .with_search_engine(Arc::new(NoopSearchEngine))
            .build()
            .expect("registry"),
    );
    let config_service = Arc::new(ConfigService::from_registry(
        pool.clone(),
        MasterKey::generate(),
        &registry,
    ));
    let heartbeat = WorkerHeartbeat::new();
    heartbeat.beat();
    let state = AppState::new(
        pool.clone(),
        registry,
        config_service,
        AppStateConfig {
            demo_mode: true,
            cookie_secure: false,
            ..AppStateConfig::default()
        },
    )
    .with_worker_heartbeat(heartbeat);
    let app = build_app_router(state, &[], None);

    let admin_cookie =
        login_cookie(&app, "admin-s5@gelyan.local", "SuperSecretPassword!2026").await;
    let ops_cookie = login_cookie(&app, "ops-s5@gelyan.local", "OperatorPassword!2026").await;

    for path in [
        "/api/admin/v1/dashboard",
        "/api/admin/v1/orders/view-counts",
        "/api/admin/v1/orders/export.csv",
        "/api/admin/v1/products/view-counts",
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }

    let invalid_view = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/admin/v1/orders?view=unknown")
                .header(header::COOKIE, &ops_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_view.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid_view.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );

    // 1. GET /api/admin/v1/dashboard
    let dash_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/admin/v1/dashboard")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dash_resp.status(), StatusCode::OK);
    assert_eq!(dash_resp.headers()[header::CACHE_CONTROL], "no-store");
    let dash: Value =
        serde_json::from_slice(&to_bytes(dash_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert_eq!(dash["demo_mode"], true);
    assert_eq!(dash["activity_7d"]["by_currency"], json!([]));
    assert_eq!(dash["activity_7d"]["orders_count"], 0);
    assert_eq!(dash["todo_total"], 1);
    assert_eq!(dash["todo"][0]["next_action"], "confirm_bank_transfer");
    assert_eq!(dash["todo"][0]["order_number"], placed.order_number);
    assert_eq!(dash["services"]["worker"]["status"], "ok");
    assert_eq!(dash["services"]["search"]["status"], "ok");

    // 2. GET /api/admin/v1/orders/view-counts matches dashboard todo_total
    let vc_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/admin/v1/orders/view-counts")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(vc_resp.status(), StatusCode::OK);
    let vc: Value =
        serde_json::from_slice(&to_bytes(vc_resp.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(vc["needs_action"], dash["todo_total"]);
    assert_eq!(vc["all"], 1);

    // 3. GET /api/admin/v1/orders/export.csv streams UTF-8 BOM + `;` + formula injection guard
    let csv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!(
                    "/api/admin/v1/orders/export.csv?view=needs_action&ids={}",
                    placed.order_id
                ))
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csv_resp.status(), StatusCode::OK);
    assert_eq!(
        csv_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap(),
        "text/csv; charset=utf-8"
    );
    let csv_bytes = to_bytes(csv_resp.into_body(), usize::MAX).await.unwrap();
    assert!(
        csv_bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
        "missing UTF-8 BOM"
    );
    let csv_text = std::str::from_utf8(&csv_bytes[3..]).unwrap();
    assert!(csv_text.contains("Numéro;Date;Client;"));
    assert!(
        csv_text.contains("'=CMD|' /C calc'!A0"),
        "CSV injection cell must be prefixed with apostrophe: {csv_text}"
    );
    assert!(csv_text.contains(&placed.order_number));
    assert!(csv_text.contains(&placed.grand_total_display));

    let empty_csv = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/admin/v1/orders/export.csv?ids=")
                .header(header::COOKIE, &ops_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let empty_bytes = to_bytes(empty_csv.into_body(), usize::MAX).await.unwrap();
    let empty_text = std::str::from_utf8(&empty_bytes).unwrap();
    assert_eq!(empty_text.lines().count(), 1);
    assert!(!empty_text.contains(&placed.order_number));

    // Invalid q (>100 chars) on CSV returns 422 before streaming
    let bad_csv = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!(
                    "/api/admin/v1/orders/export.csv?q={}",
                    "x".repeat(101)
                ))
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_csv.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 4. GET /api/admin/v1/products/view-counts
    let pvc_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/admin/v1/products/view-counts")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pvc_resp.status(), StatusCode::OK);
    let pvc: Value =
        serde_json::from_slice(&to_bytes(pvc_resp.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert!(pvc["all"].as_i64().unwrap() >= 1);

    // 5. GET /api/admin/v1/scopes exposes base_url
    let scopes_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/admin/v1/scopes")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(scopes_resp.status(), StatusCode::OK);
    let scopes: Value =
        serde_json::from_slice(&to_bytes(scopes_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    assert!(
        scopes["channels"][0]["stores"][0]["base_url"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    // 6. GET /api/admin/v1/config/schema exposes category, order, unit, and fr-FR i18n
    let schema_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/admin/v1/config/schema")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(schema_resp.status(), StatusCode::OK);
    let schema: Value =
        serde_json::from_slice(&to_bytes(schema_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    let sections = schema["sections"].as_array().unwrap();
    let bank_sec = sections
        .iter()
        .find(|s| s["module_id"] == "bank_transfer")
        .expect("bank transfer schema");
    assert_eq!(bank_sec["category"], "payments");
    assert_eq!(bank_sec["i18n"]["fr-FR"]["label"], "Virement bancaire");

    // 7. POST /api/admin/v1/tax-rules/{id}/schedule-rate-change (403 for operator, 201 for super_admin)
    let rules_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/admin/v1/tax-rules?country_code=FR")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let rules: Value =
        serde_json::from_slice(&to_bytes(rules_resp.into_body(), usize::MAX).await.unwrap())
            .unwrap();
    let fr_rule = rules["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["product_tax_class_code"] == "product_reduced_5_5")
        .unwrap();
    assert_eq!(fr_rule["rate_display"], "5,5\u{202F}%");
    let rule_id = fr_rule["id"].as_str().unwrap();

    // Operator forbidden -> 403
    let ops_sched = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/admin/v1/tax-rules/{rule_id}/schedule-rate-change"
                ))
                .header(header::COOKIE, &ops_cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .body(Body::from(
                    json!({ "new_rate": "7.0000", "effective_from": format!("{}-01-01", time::OffsetDateTime::now_utc().year() + 2) }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ops_sched.status(), StatusCode::FORBIDDEN);

    let date = format!("{}-01-01", time::OffsetDateTime::now_utc().year() + 2);
    let no_csrf = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/admin/v1/tax-rules/{rule_id}/schedule-rate-change"
                ))
                .header(header::COOKIE, &admin_cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "new_rate": "7", "effective_from": date }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
    let problem: Value =
        serde_json::from_slice(&to_bytes(no_csrf.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(problem["type"], "urn:gelyan:error:csrf_header_missing");

    // Super admin succeeds -> 201 Created
    let ok_sched = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/admin/v1/tax-rules/{rule_id}/schedule-rate-change"
                ))
                .header(header::COOKIE, &admin_cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .body(Body::from(
                    json!({ "new_rate": "7.0000", "effective_from": format!("{}-01-01", time::OffsetDateTime::now_utc().year() + 2) }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_sched.status(), StatusCode::CREATED);
    let sched_body: Value =
        serde_json::from_slice(&to_bytes(ok_sched.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(
        sched_body["closed_rule"]["valid_to"],
        sched_body["scheduled_rule"]["valid_from"]
    );
    assert_eq!(sched_body["scheduled_rule"]["rate_display"], "7\u{202F}%");

    // 8. DELETE /api/admin/v1/tax-rules/{scheduled_id} must refuse with 409 tax_rule_continuity_gap
    let scheduled_id = sched_body["scheduled_rule"]["id"].as_str().unwrap();
    let delete_successor = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/admin/v1/tax-rules/{scheduled_id}"))
                .header(header::COOKIE, &admin_cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(delete_successor.status(), StatusCode::CONFLICT);
    let gap_problem: Value =
        serde_json::from_slice(&to_bytes(delete_successor.into_body(), 4096).await.unwrap())
            .unwrap();
    assert_eq!(
        gap_problem["type"],
        "urn:gelyan:error:tax_rule_continuity_gap"
    );

    // Re-read FR rules and verify both contiguous rules are still present and unchanged
    let after_rules_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/admin/v1/tax-rules?country_code=FR")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let after_rules: Value = serde_json::from_slice(
        &to_bytes(after_rules_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let items = after_rules["items"].as_array().unwrap();
    let closed_after = items.iter().find(|r| r["id"] == rule_id).unwrap();
    let sched_after = items.iter().find(|r| r["id"] == scheduled_id).unwrap();
    assert_eq!(closed_after["valid_to"], sched_after["valid_from"]);

    // 9. An independent future tax rule (no contiguous predecessor) can still be deleted -> 204
    let create_independent = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/tax-rules")
                .header(header::COOKIE, &admin_cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .body(Body::from(
                    json!({
                        "product_tax_class_id": fr_rule["product_tax_class_id"],
                        "customer_tax_class_id": fr_rule["customer_tax_class_id"],
                        "country_code": "FR",
                        "region_code": "20",
                        "postcode_pattern": "20*",
                        "rate": "2.1000",
                        "name": "FR Corse future",
                        "priority": 10,
                        "valid_from": sched_body["scheduled_rule"]["valid_from"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_independent.status(), StatusCode::CREATED);
    let independent_body: Value = serde_json::from_slice(
        &to_bytes(create_independent.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let independent_id = independent_body["id"].as_str().unwrap();

    let delete_independent = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/admin/v1/tax-rules/{independent_id}"))
                .header(header::COOKIE, &admin_cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(delete_independent.status(), StatusCode::NO_CONTENT);
}
