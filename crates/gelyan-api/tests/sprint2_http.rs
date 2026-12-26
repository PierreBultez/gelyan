//! Sprint 2 HTTP integration tests under `gelyan_app` on PostgreSQL 18+:
//! - Full Admin Auth (case-insensitive login, HttpOnly cookie, logout/revocation, 401 unauth,
//!   403 missing CSRF `X-Gelyan-Client`, brute-force lockout `429`)
//! - Trusted-proxy client IP extraction & rate limiting (forged `X-Forwarded-For` ignored from untrusted IP)
//! - Admin Scopes & Declarative Config APIs (`GET /scopes`, `GET /config/schema`, `GET/PUT /config/values` with masked secrets)
//! - `order_status_history.created_by_admin_id` recorded on cancel & bank transfer confirmation
//! - Static `/admin` SPA serving + path-traversal blocking without impacting `/api/*`

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::dto::{
    AdminAuthResponseDto, AdminConfigSchemaResponseDto, AdminConfigValuesResponseDto,
    AdminOrderDetailDto, AdminScopesResponseDto, ConfigValueSourceDto,
};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, TrustedProxies, build_app_router};
use gelyan_core::{
    ConfigService, CreateAdminInput, MasterKey, PlaceOrderInput, add_cart_item, create_admin_user,
    install_test_catalog, place_order,
};
use gelyan_ext::{ConfigResolver, GelyanBuilder, GelyanModule};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_search_meilisearch::{MeilisearchConfig, MeilisearchEngine};
use gelyan_types::{Address, CurrencyCode, Money, OrderStatus, ProblemDetails, Scope, ScopeLevel};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    PgPoolOptions::new()
        .max_connections(16)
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

fn with_peer(mut req: Request<Body>, ip: IpAddr) -> Request<Body> {
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(ip, 44321)));
    req
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn admin_auth_csrf_config_scopes_audit_and_static_admin_end_to_end(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;

    let admin = create_admin_user(
        &app_pool,
        &CreateAdminInput {
            email: "Owner@Gelyan.Example".to_owned(),
            password: "VeryStrongPassword!2026".to_owned(),
            first_name: "Pierre".to_owned(),
            last_name: "Admin".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create admin");

    let bt_base = BankTransferProvider::demo();
    let meili = Arc::new(MeilisearchEngine::new(MeilisearchConfig {
        base_url: "http://127.0.0.1:7700".to_owned(),
        api_key: None,
    }));

    let mut schemas = Vec::new();
    schemas.extend(bt_base.config_sections());
    schemas.extend(meili.config_sections());

    let config_service = Arc::new(
        ConfigService::new(app_pool.clone(), MasterKey::generate(), schemas)
            .expect("config service"),
    );
    let bt = Arc::new(bt_base.with_config_resolver(config_service.clone()));

    let registry = Arc::new(
        GelyanBuilder::new()
            .register_module(bt.clone())
            .register_payment_provider(bt)
            .register_module(meili.clone())
            .with_search_engine(meili)
            .build()
            .expect("registry"),
    );

    // Prepare a temp static admin directory to verify `/admin` SPA serving & path-traversal guard.
    let tmp_dir =
        std::env::temp_dir().join(format!("gelyan-admin-static-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&tmp_dir).expect("mkdir tmp static");
    std::fs::write(
        tmp_dir.join("index.html"),
        "<!doctype html><html><body>Gelyan Admin SPA</body></html>",
    )
    .expect("write index.html");
    std::fs::write(tmp_dir.join("app.js"), "console.log('gelyan-admin');").expect("write app.js");

    let state = AppState::new(
        app_pool.clone(),
        registry,
        config_service.clone(),
        AppStateConfig {
            demo_mode: true,
            trusted_proxies: TrustedProxies::parse("127.0.0.1/32,::1/128").unwrap(),
            cookie_secure: false,
            admin_login_max_per_min: 100,
            api_max_per_min: 500,
            ..AppStateConfig::default()
        },
    );
    let app = build_app_router(state, &[], Some(tmp_dir.clone()));

    // 1. Unauthenticated read -> 401
    let resp_401 = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .uri("/api/admin/v1/auth/me")
                .body(Body::empty())
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_401.status(), StatusCode::UNAUTHORIZED);

    // 2. Login without X-Gelyan-Client -> 403 csrf_header_missing
    let resp_csrf = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "email": "owner@gelyan.example",
                        "password": "VeryStrongPassword!2026"
                    })
                    .to_string(),
                ))
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_csrf.status(), StatusCode::FORBIDDEN);
    let csrf_problem: ProblemDetails =
        serde_json::from_slice(&to_bytes(resp_csrf.into_body(), 16 * 1024).await.unwrap()).unwrap();
    assert_eq!(
        csrf_problem.problem_type,
        "urn:gelyan:error:csrf_header_missing"
    );

    // 3. Case-insensitive login WITH X-Gelyan-Client -> 200 + HttpOnly SameSite=Lax cookie
    let resp_login = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .body(Body::from(
                    json!({
                        "email": "OWNER@gelyan.example",
                        "password": "VeryStrongPassword!2026"
                    })
                    .to_string(),
                ))
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_login.status(), StatusCode::OK);
    let set_cookie = resp_login
        .headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie")
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    let cookie_pair = set_cookie.split(';').next().unwrap().to_owned();

    let auth_dto: AdminAuthResponseDto =
        serde_json::from_slice(&to_bytes(resp_login.into_body(), 32 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(auth_dto.admin.id, admin.id);

    // 4. GET /api/admin/v1/auth/me -> 200
    let resp_me = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .uri("/api/admin/v1/auth/me")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_me.status(), StatusCode::OK);

    // 5. GET /api/admin/v1/scopes -> returns seeded channel + store
    let resp_scopes = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .uri("/api/admin/v1/scopes")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_scopes.status(), StatusCode::OK);
    let scopes: AdminScopesResponseDto =
        serde_json::from_slice(&to_bytes(resp_scopes.into_body(), 32 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(scopes.channels.len(), 1);
    assert_eq!(scopes.channels[0].stores.len(), 1);
    let channel_id = scopes.channels[0].id;

    // 6. GET /api/admin/v1/config/schema -> includes both bank_transfer and search_meilisearch
    let resp_schema = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .uri("/api/admin/v1/config/schema")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_schema.status(), StatusCode::OK);
    let schema_dto: AdminConfigSchemaResponseDto =
        serde_json::from_slice(&to_bytes(resp_schema.into_body(), 64 * 1024).await.unwrap())
            .unwrap();
    assert!(
        schema_dto
            .sections
            .iter()
            .any(|s| s.module_id == "bank_transfer")
    );
    assert!(
        schema_dto
            .sections
            .iter()
            .any(|s| s.module_id == "search_meilisearch")
    );

    // 7. PUT /api/admin/v1/config/values (Global secret + Channel bank_transfer override)
    let resp_put_secret = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/admin/v1/config/values")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie_pair)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .body(Body::from(
                    json!({
                        "scope_type": "global",
                        "updates": [
                            {
                                "module_id": "search_meilisearch",
                                "path": "api_key",
                                "value": "meili_master_secret_xyz"
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_put_secret.status(), StatusCode::OK);
    let raw_secret_resp = to_bytes(resp_put_secret.into_body(), 64 * 1024)
        .await
        .unwrap();
    let raw_text = String::from_utf8(raw_secret_resp.to_vec()).unwrap();
    assert!(
        !raw_text.contains("meili_master_secret_xyz"),
        "API MUST NEVER echo secret plaintext in response"
    );
    let values_dto: AdminConfigValuesResponseDto = serde_json::from_str(&raw_text).unwrap();
    let api_key_entry = values_dto
        .values
        .iter()
        .find(|v| v.module_id == "search_meilisearch" && v.path == "api_key")
        .unwrap();
    assert!(api_key_entry.is_secret);
    assert!(api_key_entry.secret_configured);
    assert!(api_key_entry.value.is_none());
    assert_eq!(api_key_entry.source, ConfigValueSourceDto::Global);

    assert_eq!(
        config_service
            .get_secret(Scope::Global, "search_meilisearch", "api_key")
            .await
            .unwrap()
            .as_deref(),
        Some("meili_master_secret_xyz")
    );

    // Channel scope update for bank_transfer expiration_days
    let resp_put_ch = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/admin/v1/config/values")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie_pair)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .body(Body::from(
                    json!({
                        "scope_type": "channel",
                        "scope_id": channel_id,
                        "updates": [
                            {
                                "module_id": "bank_transfer",
                                "path": "expiration_days",
                                "value": 12
                            }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_put_ch.status(), StatusCode::OK);
    let ch_values: AdminConfigValuesResponseDto =
        serde_json::from_slice(&to_bytes(resp_put_ch.into_body(), 64 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(ch_values.scope_type, ScopeLevel::Channel);
    let exp_entry = ch_values
        .values
        .iter()
        .find(|v| v.module_id == "bank_transfer" && v.path == "expiration_days")
        .unwrap();
    assert_eq!(exp_entry.value, Some(json!(12)));
    assert_eq!(exp_entry.source, ConfigValueSourceDto::Channel);
    assert!(!exp_entry.is_inherited);

    // 8. Canceling an order via authenticated Admin API records created_by_admin_id!
    let cart = add_cart_item(
        &app_pool,
        None,
        None,
        report.demo_product_id,
        Decimal::ONE,
        json!({}),
    )
    .await
    .unwrap();
    let addr = Address {
        first_name: "Bob".to_owned(),
        last_name: "Buyer".to_owned(),
        company: None,
        street_line1: "5 avenue Foch".to_owned(),
        street_line2: None,
        city: "Lyon".to_owned(),
        region: None,
        postcode: "69006".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    };
    let order = place_order(
        &app_pool,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: cart.cart_token.unwrap(),
            customer_email: "bob@example.invalid".to_owned(),
            customer_first_name: "Bob".to_owned(),
            customer_last_name: "Buyer".to_owned(),
            billing_address: addr.clone(),
            shipping_address: Some(addr),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0".to_owned(),
            expected_grand_total: Money::new(Decimal::new(8990, 2), CurrencyCode::EUR),
        },
        &BankTransferProvider::demo(),
    )
    .await
    .unwrap();

    let resp_cancel = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/admin/v1/orders/{}/cancel", order.order_id))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie_pair)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .body(Body::from(
                    json!({ "reason": "Customer requested" }).to_string(),
                ))
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_cancel.status(), StatusCode::OK);
    let canceled: AdminOrderDetailDto =
        serde_json::from_slice(&to_bytes(resp_cancel.into_body(), 64 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(canceled.order_status, OrderStatus::Canceled);
    assert!(canceled.history.iter().any(
        |h| h.order_status == OrderStatus::Canceled && h.created_by_admin_id == Some(admin.id)
    ));

    // 9. Logout revokes session -> subsequent /auth/me fails with 401!
    let resp_logout = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/auth/logout")
                .header(header::COOKIE, &cookie_pair)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .body(Body::empty())
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_logout.status(), StatusCode::NO_CONTENT);

    let resp_after_logout = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .uri("/api/admin/v1/auth/me")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_after_logout.status(), StatusCode::UNAUTHORIZED);

    // 10. Static `/admin` serving + SPA fallback + path traversal rejection
    let resp_admin_spa = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/admin/settings")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_admin_spa.status(), StatusCode::OK);
    let spa_html = String::from_utf8(
        to_bytes(resp_admin_spa.into_body(), 16 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(spa_html.contains("Gelyan Admin SPA"));

    let resp_admin_asset = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/admin/app.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_admin_asset.status(), StatusCode::OK);

    let resp_traversal = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/admin/..%2f..%2fetc%2fpasswd")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_traversal.status(), StatusCode::FORBIDDEN);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn trusted_proxy_rate_limiter_ignores_forged_xff_from_untrusted_peer(pool: PgPool) {
    let app_pool = connect_as_gelyan_app(&pool).await;
    let registry = Arc::new(GelyanBuilder::new().build().unwrap());
    let cfg_svc = Arc::new(ConfigService::from_registry(
        app_pool.clone(),
        MasterKey::generate(),
        &registry,
    ));

    let state = AppState::new(
        app_pool,
        registry,
        cfg_svc,
        AppStateConfig {
            trusted_proxies: TrustedProxies::parse("127.0.0.1/32").unwrap(),
            admin_login_max_per_min: 2,
            api_max_per_min: 100,
            ..AppStateConfig::default()
        },
    );
    let app = build_app_router(state, &[], None);

    // Remote untrusted attacker sends different forged X-Forwarded-For values on each request.
    // Because peer IP (203.0.113.77) is NOT trusted, XFF is ignored and the 3rd request MUST hit 429!
    let attacker_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 77));
    for i in 1..=3 {
        let resp = app
            .clone()
            .oneshot(with_peer(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/admin/v1/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                    .header("x-forwarded-for", format!("198.51.100.{i}"))
                    .body(Body::from(
                        json!({ "email": "nobody@example.invalid", "password": "wrong" })
                            .to_string(),
                    ))
                    .unwrap(),
                attacker_ip,
            ))
            .await
            .unwrap();
        if i <= 2 {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        } else {
            assert_eq!(
                resp.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "forged X-Forwarded-For from untrusted peer MUST NOT bypass rate limit"
            );
            assert!(resp.headers().get(header::RETRY_AFTER).is_some());
        }
    }

    // Trusted loopback proxy (127.0.0.1) forwarding distinct real shopper IPs MUST NOT throttle 127.0.0.1!
    let trusted_proxy = IpAddr::V4(Ipv4Addr::LOCALHOST);
    for i in 10..=12 {
        let resp = app
            .clone()
            .oneshot(with_peer(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/admin/v1/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                    .header("x-forwarded-for", format!("198.51.100.{i}"))
                    .body(Body::from(
                        json!({ "email": "nobody@example.invalid", "password": "wrong" })
                            .to_string(),
                    ))
                    .unwrap(),
                trusted_proxy,
            ))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "trusted proxy forwarding distinct client IPs must track quotas per client IP"
        );
    }
}

/// Review regression: `operator` can read configuration but MUST NOT change it (e.g. the IBAN),
/// and the Admin static bundle is served with anti-clickjacking headers.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn operator_role_is_read_only_on_configuration(pool: PgPool) {
    install_test_catalog(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;

    create_admin_user(
        &app_pool,
        &CreateAdminInput {
            email: "ops@gelyan.example".to_owned(),
            password: "OperatorPassword!2026".to_owned(),
            first_name: "Ops".to_owned(),
            last_name: "Desk".to_owned(),
            role_code: "operator".to_owned(),
        },
    )
    .await
    .expect("create operator");

    let bt_base = BankTransferProvider::demo();
    let schemas = bt_base.config_sections();
    let config_service = Arc::new(
        ConfigService::new(app_pool.clone(), MasterKey::generate(), schemas)
            .expect("config service"),
    );
    let bt = Arc::new(bt_base.with_config_resolver(config_service.clone()));
    let registry = Arc::new(
        GelyanBuilder::new()
            .register_module(bt.clone())
            .register_payment_provider(bt)
            .build()
            .expect("registry"),
    );

    let tmp_dir =
        std::env::temp_dir().join(format!("gelyan-admin-static-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&tmp_dir).expect("mkdir tmp static");
    std::fs::write(tmp_dir.join("index.html"), "<!doctype html><html></html>")
        .expect("write index.html");

    let state = AppState::new(
        app_pool.clone(),
        registry,
        config_service,
        AppStateConfig {
            demo_mode: true,
            trusted_proxies: TrustedProxies::parse("127.0.0.1/32,::1/128").unwrap(),
            ..AppStateConfig::default()
        },
    );
    let app = build_app_router(state, &[], Some(tmp_dir.clone()));
    let local = IpAddr::V4(Ipv4Addr::LOCALHOST);

    let resp_login = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .body(Body::from(
                    json!({ "email": "ops@gelyan.example", "password": "OperatorPassword!2026" })
                        .to_string(),
                ))
                .unwrap(),
            local,
        ))
        .await
        .unwrap();
    assert_eq!(resp_login.status(), StatusCode::OK);
    let set_cookie_raw = resp_login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    // M3: AppStateConfig::default() enables Secure cookies by default!
    assert!(
        set_cookie_raw.contains("; Secure"),
        "default AppStateConfig must emit Secure on Admin session cookie (got: {set_cookie_raw})"
    );
    let cookie_pair = set_cookie_raw.split(';').next().unwrap().to_owned();

    // Reading configuration is allowed.
    let resp_get = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .uri("/api/admin/v1/config/values?scope_type=global")
                .header(header::COOKIE, &cookie_pair)
                .body(Body::empty())
                .unwrap(),
            local,
        ))
        .await
        .unwrap();
    assert_eq!(resp_get.status(), StatusCode::OK);

    // Changing the IBAN is forbidden for operators.
    let resp_put = app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/admin/v1/config/values")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie_pair)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .body(Body::from(
                    json!({
                        "scope_type": "global",
                        "updates": [
                            { "module_id": "bank_transfer", "path": "iban", "value": "FR7630001007941234567890185" }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
            local,
        ))
        .await
        .unwrap();
    assert_eq!(resp_put.status(), StatusCode::FORBIDDEN);
    let problem: ProblemDetails =
        serde_json::from_slice(&to_bytes(resp_put.into_body(), 16 * 1024).await.unwrap()).unwrap();
    assert_eq!(problem.problem_type, "urn:gelyan:error:insufficient_role");

    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM config_values")
        .fetch_one(&app_pool)
        .await
        .unwrap();
    assert_eq!(
        stored, 0,
        "no configuration row may be written by an operator"
    );

    // `M11` & `S2`: operators can neither confirm bank transfers, record late wire refunds,
    // nor settle payment refunds (`PAYMENT_WRITE_ROLES` = super_admin / admin).
    let some_id = uuid::Uuid::now_v7();
    for (uri, body) in [
        (
            format!("/api/admin/v1/orders/{some_id}/confirm-bank-transfer"),
            json!({
                "received_amount": { "amount": "10.00", "currency": "EUR" },
                "bank_reference": "VIR-OPS-CONFIRM-1"
            }),
        ),
        (
            format!("/api/admin/v1/orders/{some_id}/late-wire-refund"),
            json!({
                "received_amount": { "amount": "10.00", "currency": "EUR" },
                "bank_reference": "VIR-OPS-1"
            }),
        ),
        (
            format!("/api/admin/v1/payment-refunds/{some_id}/mark-succeeded"),
            json!({ "comment": "operator attempt" }),
        ),
    ] {
        let resp = app
            .clone()
            .oneshot(with_peer(
                Request::builder()
                    .method(Method::POST)
                    .uri(&uri)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, &cookie_pair)
                    .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
                local,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{uri}");
        let problem: ProblemDetails =
            serde_json::from_slice(&to_bytes(resp.into_body(), 16 * 1024).await.unwrap()).unwrap();
        assert_eq!(problem.problem_type, "urn:gelyan:error:insufficient_role");
    }

    // S8: API responses carry baseline security headers (nosniff, DENY, no-referrer, strict API CSP).
    for (uri, expected_status) in [
        ("/health", StatusCode::OK),
        ("/api/admin/v1/auth/me", StatusCode::OK),
        ("/api/does-not-exist", StatusCode::NOT_FOUND),
    ] {
        let resp = app
            .clone()
            .oneshot(with_peer(
                Request::builder()
                    .uri(uri)
                    .header(header::COOKIE, &cookie_pair)
                    .body(Body::empty())
                    .unwrap(),
                local,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), expected_status, "{uri}");
        assert_eq!(
            resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
            "nosniff",
            "{uri}"
        );
        assert_eq!(
            resp.headers().get(header::X_FRAME_OPTIONS).unwrap(),
            "DENY",
            "{uri}"
        );
        assert_eq!(
            resp.headers().get(header::REFERRER_POLICY).unwrap(),
            "no-referrer",
            "{uri}"
        );
        assert_eq!(
            resp.headers().get(header::CONTENT_SECURITY_POLICY).unwrap(),
            gelyan_api::security::API_DEFAULT_CSP,
            "{uri}"
        );
    }

    // S8: Admin SPA HTML carries hardened CSP (`script-src 'self'`, `frame-ancestors 'none'`, etc.).
    let resp_html = app
        .oneshot(with_peer(
            Request::builder()
                .uri("/admin/")
                .body(Body::empty())
                .unwrap(),
            local,
        ))
        .await
        .unwrap();
    assert_eq!(resp_html.status(), StatusCode::OK);
    assert_eq!(
        resp_html.headers().get(header::X_FRAME_OPTIONS).unwrap(),
        "DENY"
    );
    assert_eq!(
        resp_html
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
    assert_eq!(
        resp_html.headers().get(header::REFERRER_POLICY).unwrap(),
        "same-origin"
    );
    assert_eq!(
        resp_html
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap(),
        gelyan_api::static_admin::ADMIN_SPA_CSP
    );

    std::fs::remove_dir_all(&tmp_dir).ok();
}
