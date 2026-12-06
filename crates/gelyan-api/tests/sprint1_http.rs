//! End-to-end HTTP integration tests for Sprint 1 Storefront & Admin APIs
//! (cookieless SSR transfer-cache headers, guest cart, Bank Transfer checkout,
//! and loopback-only Admin guard).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::dto::{
    AdminOrderDetailDto, AdminOrderListResponseDto, CartResponseDto, PlaceOrderResponseDto,
    ResolveRouteResponseDto, StorefrontBootstrapDto,
};
use gelyan_api::{AppState, CSRF_CLIENT_HEADER, build_admin_router, build_storefront_router};
use gelyan_core::{CreateAdminInput, DEMO_PRODUCT_SLUG, create_admin_user, install_demo_data};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{FulfillmentStatus, OrderStatus, PaymentStatus, ProblemDetails};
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
        .insert(ConnectInfo(SocketAddr::new(ip, 45678)));
    req
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn full_http_vertical_slice_and_ssr_cache_headers_and_isolated_admin_router(pool: PgPool) {
    let report = install_demo_data(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;
    let state = AppState::with_payment_provider(
        app_pool.clone(),
        true,
        Arc::new(BankTransferProvider::demo()),
    );
    let storefront_app = build_storefront_router(state.clone());
    let admin_app = build_admin_router(state);

    // 0. Storefront router MUST NOT mount `/api/admin/v1/*` at all (returns 404 even on loopback!).
    let resp_admin_on_storefront = storefront_app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .uri("/api/admin/v1/orders")
                .body(Body::empty())
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_admin_on_storefront.status(), StatusCode::NOT_FOUND);

    // 1. GET /api/store/v1/bootstrap — MUST be cookieless & public cacheable + include active countries
    let resp_boot = storefront_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/store/v1/bootstrap")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_boot.status(), StatusCode::OK);
    assert!(resp_boot.headers().get(header::SET_COOKIE).is_none());
    let cc_boot = resp_boot
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(!cc_boot.contains("no-store"));
    assert!(!cc_boot.contains("private"));
    let boot_dto: StorefrontBootstrapDto =
        serde_json::from_slice(&to_bytes(resp_boot.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert!(boot_dto.demo_mode);
    assert!(!boot_dto.featured_products.is_empty());
    assert!(
        boot_dto
            .featured_products
            .iter()
            .any(|p| p.slug == DEMO_PRODUCT_SLUG)
    );
    assert!(boot_dto.countries.iter().any(|c| c.code == "FR"));
    assert!(boot_dto.countries.iter().any(|c| c.code == "GP"));

    // 2. GET /api/store/v1/resolve?path=... — MUST be cookieless & public cacheable
    let resp_resolve = storefront_app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/store/v1/resolve?path={DEMO_PRODUCT_SLUG}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_resolve.status(), StatusCode::OK);
    assert!(resp_resolve.headers().get(header::SET_COOKIE).is_none());
    let cc_resolve = resp_resolve
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(!cc_resolve.contains("no-store"));
    assert!(!cc_resolve.contains("private"));
    let resolved: ResolveRouteResponseDto =
        serde_json::from_slice(&to_bytes(resp_resolve.into_body(), 64 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(resolved.kind, "product");
    let product = resolved.product.expect("product payload");
    assert_eq!(product.id, report.demo_product_id);
    assert_eq!(product.price_display, "89,90\u{202F}€");

    // 2b. GET /api/store/v1/cart without X-Cart-Token -> ephemeral empty cart, ZERO DB rows
    let resp_empty_cart = storefront_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/store/v1/cart")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_empty_cart.status(), StatusCode::OK);
    let empty_cart: CartResponseDto = serde_json::from_slice(
        &to_bytes(resp_empty_cart.into_body(), 64 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(empty_cart.cart_token.is_none());
    let cart_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM carts")
        .fetch_one(&app_pool)
        .await
        .unwrap();
    assert_eq!(cart_rows, 0);

    // 3. POST /api/store/v1/cart/items -> creates guest cart & returns full recalculated cart
    let resp_add = storefront_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/store/v1/cart/items")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "product_id": report.demo_product_id,
                        "qty": "1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_add.status(), StatusCode::OK);
    let cart_resp: CartResponseDto =
        serde_json::from_slice(&to_bytes(resp_add.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(cart_resp.cart.grand_total_display, "89,90\u{202F}€");
    assert_eq!(cart_resp.cart.items.len(), 1);
    let cart_token = cart_resp.cart_token.expect("created cart_token");

    // 3b. PATCH /api/store/v1/cart/destination with unknown country ZZ -> 422, GP -> 74,92 €, FR -> 89,90 €
    let resp_zz = storefront_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/store/v1/cart/destination")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-cart-token", &cart_token)
                .body(Body::from(json!({ "country_code": "ZZ" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_zz.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let resp_gp = storefront_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/store/v1/cart/destination")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-cart-token", &cart_token)
                .body(Body::from(
                    json!({ "country_code": "GP", "postcode": "97100" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_gp.status(), StatusCode::OK);
    let gp_cart: CartResponseDto =
        serde_json::from_slice(&to_bytes(resp_gp.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(gp_cart.cart.grand_total_display, "74,92\u{202F}€");

    let resp_fr = storefront_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/store/v1/cart/destination")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-cart-token", &cart_token)
                .body(Body::from(
                    json!({ "country_code": "FR", "postcode": "75001" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_fr.status(), StatusCode::OK);
    let fr_cart: CartResponseDto =
        serde_json::from_slice(&to_bytes(resp_fr.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(fr_cart.cart.grand_total_display, "89,90\u{202F}€");

    // 4. POST /api/store/v1/checkout/place-order -> 201 Created
    let checkout_payload = json!({
        "customer_email": "alice@example.invalid",
        "customer_first_name": "Alice",
        "customer_last_name": "Martin",
        "billing_address": {
            "first_name": "Alice",
            "last_name": "Martin",
            "street_line1": "10 rue de Rivoli",
            "city": "Paris",
            "postcode": "75001",
            "country_code": "FR"
        },
        "shipping_address": {
            "first_name": "Alice",
            "last_name": "Martin",
            "street_line1": "10 rue de Rivoli",
            "city": "Paris",
            "postcode": "75001",
            "country_code": "FR"
        },
        "payment_provider_code": "bank_transfer",
        "terms_accepted": true,
        "terms_version": "v1.0-fr",
        "expected_grand_total": { "amount": "89.90", "currency": "EUR" }
    });
    let resp_order = storefront_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/store/v1/checkout/place-order")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-cart-token", &cart_token)
                .body(Body::from(checkout_payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_order.status(), StatusCode::CREATED);
    let placed: PlaceOrderResponseDto =
        serde_json::from_slice(&to_bytes(resp_order.into_body(), 64 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(placed.order_status, OrderStatus::Pending);
    assert_eq!(placed.payment_status, PaymentStatus::Pending);
    assert_eq!(placed.fulfillment_status, FulfillmentStatus::Unfulfilled);
    assert!(placed.bank_transfer_instructions.is_some());

    // 5. Admin router MUST reject unauthenticated requests (401 Unauthorized)
    let resp_unauth_admin = admin_app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .uri("/api/admin/v1/orders")
                .body(Body::empty())
                .unwrap(),
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10)),
        ))
        .await
        .unwrap();
    assert_eq!(resp_unauth_admin.status(), StatusCode::UNAUTHORIZED);
    let problem: ProblemDetails = serde_json::from_slice(
        &to_bytes(resp_unauth_admin.into_body(), 16 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(problem.problem_type, "urn:gelyan:error:unauthorized");

    // 6. Authenticate Admin via POST /api/admin/v1/auth/login -> list order & confirm Bank Transfer
    let admin_user = create_admin_user(
        &app_pool,
        &CreateAdminInput {
            email: "admin@gelyan.test".to_owned(),
            password: "CorrectHorseBatteryStaple!2026".to_owned(),
            first_name: "Ada".to_owned(),
            last_name: "Lovelace".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create admin");

    let resp_login = admin_app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .body(Body::from(
                    json!({
                        "email": "admin@gelyan.test",
                        "password": "CorrectHorseBatteryStaple!2026"
                    })
                    .to_string(),
                ))
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_login.status(), StatusCode::OK);
    let session_cookie = resp_login
        .headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let resp_list = admin_app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .uri("/api/admin/v1/orders")
                .header(header::COOKIE, &session_cookie)
                .body(Body::empty())
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_list.status(), StatusCode::OK);
    let list: AdminOrderListResponseDto =
        serde_json::from_slice(&to_bytes(resp_list.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert_eq!(list.total, 1);
    assert_eq!(list.items[0].id, placed.order_id);

    let resp_confirm = admin_app
        .clone()
        .oneshot(with_peer(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/admin/v1/orders/{}/confirm-bank-transfer",
                    placed.order_id
                ))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &session_cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .body(Body::from(
                    json!({
                        "received_amount": { "amount": "89.90", "currency": "EUR" },
                        "bank_reference": "VIR-HTTP-001"
                    })
                    .to_string(),
                ))
                .unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap();
    assert_eq!(resp_confirm.status(), StatusCode::OK);
    let confirmed: AdminOrderDetailDto =
        serde_json::from_slice(&to_bytes(resp_confirm.into_body(), 64 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(confirmed.order_status, OrderStatus::Confirmed);
    assert_eq!(confirmed.payment_status, PaymentStatus::Paid);
    assert_eq!(confirmed.fulfillment_status, FulfillmentStatus::Unfulfilled);
    assert!(
        confirmed
            .history
            .iter()
            .any(|h| h.created_by_admin_id == Some(admin_user.id)),
        "order_status_history must record authenticated admin id"
    );
}
