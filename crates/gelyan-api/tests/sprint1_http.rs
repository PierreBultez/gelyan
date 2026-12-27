//! End-to-end HTTP integration tests for Sprint 1 Storefront & Admin APIs
//! (cookieless SSR transfer-cache headers, guest cart, Bank Transfer checkout,
//! and loopback-only Admin guard).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

mod shipping_fixture;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use gelyan_api::dto::{
    AdminOrderDetailDto, AdminOrderListResponseDto, CartResponseDto, PlaceOrderResponseDto,
    ResolveRouteResponseDto, StorefrontBootstrapDto,
};
use gelyan_api::{AppState, CSRF_CLIENT_HEADER, build_admin_router, build_storefront_router};
use gelyan_core::accounting::facturx::recover_unsealed_documents;
use gelyan_core::{
    AsyncWorker, CreateAdminInput, CreateCreditMemoInput, CreditMemoItemInput, DEMO_PRODUCT_SLUG,
    LocalMediaStorage, RefundMode, WorkerConfig, WorkerStepOutcome, create_admin_user,
    create_credit_memo, install_test_catalog, list_order_invoices,
};
use gelyan_ext::{GelyanBuilder, MediaStorage};
use gelyan_types::{FulfillmentStatus, OrderStatus, PaymentStatus, ProblemDetails};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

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
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;
    let state = shipping_fixture::checkout_state(app_pool.clone());
    let storefront_app = build_storefront_router(state.clone());
    let admin_app = build_admin_router(state.clone());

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
    let boot_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(resp_boot.into_body(), 64 * 1024).await.unwrap()).unwrap();
    assert!(boot_json.get("featured_products").is_none());
    let boot_dto: StorefrontBootstrapDto = serde_json::from_value(boot_json).unwrap();
    assert!(boot_dto.demo_mode);
    let clothes = &boot_dto.main_menu[0];
    assert_eq!(
        (clothes.label.as_str(), clothes.path.as_str()),
        ("Vêtements", "vetements")
    );
    assert_eq!(clothes.children[0].path, "vetements/hauts-hoodies");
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
        "shipping_carrier_code": "test_shipping",
        "shipping_method_code": "standard",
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

    assert_facturx_downloads(&pool, state, placed.order_id, &session_cookie).await;
}

async fn get_pdf(router: &axum::Router, uri: &str, cookie: Option<&str>) -> Response {
    let mut request = Request::builder().uri(uri);
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    router
        .clone()
        .oneshot(with_peer(
            request.body(Body::empty()).unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        ))
        .await
        .unwrap()
}

async fn assert_facturx_downloads(
    migrator: &PgPool,
    mut state: AppState,
    order_id: Uuid,
    cookie: &str,
) {
    let root = std::env::temp_dir().join(format!("gelyan-facturx-http-{}", Uuid::new_v4()));
    let storage = Arc::new(LocalMediaStorage::new(&root));
    state.registry = Arc::new(
        GelyanBuilder::new()
            .with_media_storage(storage.clone())
            .build()
            .unwrap(),
    );
    let admin = build_admin_router(state.clone());
    let storefront = build_storefront_router(state.clone());
    let pool = &state.db;
    let invoices = list_order_invoices(pool, order_id).await.unwrap();
    let invoice = &invoices[0];
    let credit = create_credit_memo(
        pool,
        &state.registry,
        order_id,
        &CreateCreditMemoInput {
            invoice_id: invoice.id,
            items: vec![CreditMemoItemInput {
                order_item_id: invoice.items[0].order_item_id,
                qty: Decimal::ONE,
                return_to_stock: false,
            }],
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: None,
            refund_mode: RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: Some("Retour partiel".to_owned()),
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .unwrap();
    let documents = [
        ("invoices", invoice.id, invoice.invoice_number.as_str()),
        (
            "credit-memos",
            credit.id,
            credit.credit_memo_number.as_str(),
        ),
    ];
    for (segment, id, _) in documents {
        let uri = format!("/api/admin/v1/{segment}/{id}/pdf");
        assert_eq!(
            get_pdf(&admin, &uri, None).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let pending = get_pdf(&admin, &uri, Some(cookie)).await;
        assert_eq!(pending.status(), StatusCode::CONFLICT);
        assert_eq!(pending.headers()[header::CACHE_CONTROL], "no-store");
        let body = to_bytes(pending.into_body(), 4096).await.unwrap();
        let problem: ProblemDetails = serde_json::from_slice(&body).unwrap();
        assert_eq!(problem.problem_type, "urn:gelyan:error:pdf_not_ready");
    }

    // Reconstruct work even when the completed P1.2a placeholder jobs have been purged.
    sqlx::query("DELETE FROM async_jobs")
        .execute(migrator)
        .await
        .unwrap();
    assert_eq!(recover_unsealed_documents(pool).await.unwrap(), 2);
    assert_eq!(recover_unsealed_documents(pool).await.unwrap(), 0);
    let worker = AsyncWorker::new(pool.clone(), WorkerConfig::default(), &state.registry);
    for _ in 0..2 {
        assert!(matches!(
            worker.process_one().await.unwrap(),
            WorkerStepOutcome::Completed { .. }
        ));
    }
    assert_eq!(recover_unsealed_documents(pool).await.unwrap(), 0);
    // Sealing the recovered invoice consumed its durable notification marker: the invoice
    // e-mail is queued even though the original render job was purged (P1.3a review).
    let invoice_mail_jobs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM email_outbox WHERE template_id = 'invoice'")
            .fetch_one(migrator)
            .await
            .unwrap();
    assert_eq!(invoice_mail_jobs, 1);
    // This scenario exercises the Factur-X archive only: park the mail delivery job.
    sqlx::query("DELETE FROM async_jobs WHERE job_type = 'email.deliver'")
        .execute(migrator)
        .await
        .unwrap();

    for (segment, id, number) in documents {
        let (key, sha): (String, String) = if segment == "invoices" {
            sqlx::query_as("SELECT pdf_storage_key, pdf_sha256 FROM invoices WHERE id = $1")
                .bind(id)
                .fetch_one(pool)
                .await
                .unwrap()
        } else {
            sqlx::query_as("SELECT pdf_storage_key, pdf_sha256 FROM credit_memos WHERE id = $1")
                .bind(id)
                .fetch_one(pool)
                .await
                .unwrap()
        };
        assert!(key.starts_with(&format!(
            "accounting/{}/{segment}/",
            invoice.legal_entity_id
        )));
        assert!(key.ends_with(&format!("/{number}.pdf")));
        let uri = format!("/api/admin/v1/{segment}/{id}/pdf");
        let download = get_pdf(&admin, &uri, Some(cookie)).await;
        assert_eq!(download.status(), StatusCode::OK);
        assert_eq!(download.headers()[header::CONTENT_TYPE], "application/pdf");
        assert_eq!(download.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(download.headers()[header::ETAG], format!("\"{sha}\""));
        assert_eq!(
            download.headers()[header::CONTENT_DISPOSITION],
            format!("attachment; filename=\"{number}.pdf\"")
        );
        let bytes = to_bytes(download.into_body(), 1024 * 1024).await.unwrap();
        assert!(bytes.starts_with(b"%PDF-"));

        let public_uri = format!("/media/{key}");
        assert_eq!(
            get_pdf(&storefront, &public_uri, None).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get_pdf(
                &storefront,
                &public_uri.replacen("accounting", "%61ccounting", 1),
                None
            )
            .await
            .status(),
            StatusCode::NOT_FOUND
        );

        // A repeated job acknowledges the existing seal even if its file became unreadable.
        storage
            .put(&key, b"tampered".to_vec(), "application/pdf")
            .await
            .unwrap();
        let document_kind = if segment == "invoices" {
            "invoice"
        } else {
            "credit_memo"
        };
        sqlx::query("INSERT INTO async_jobs (queue, job_type, payload) VALUES ('default', 'accounting.render_facturx_pdf', $1)")
            .bind(json!({"document_type": document_kind, "document_id": id}))
            .execute(pool).await.unwrap();
        assert!(matches!(
            worker.process_one().await.unwrap(),
            WorkerStepOutcome::Completed { .. }
        ));
        assert_eq!(storage.get(&key).await.unwrap().unwrap(), b"tampered");
        assert_eq!(
            get_pdf(&admin, &uri, Some(cookie)).await.status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );

        if segment == "invoices" {
            // Age the fixture as migrator and use the runtime role for the real scrub.
            sqlx::query("ALTER TABLE invoices DISABLE TRIGGER trg_invoices_immutable")
                .execute(migrator)
                .await
                .unwrap();
            sqlx::query("UPDATE invoices SET issued_at = now() - interval '12 years', retention_until = now() - interval '1 day' WHERE id = $1")
                .bind(id).execute(migrator).await.unwrap();
            sqlx::query("ALTER TABLE invoices ENABLE TRIGGER trg_invoices_immutable")
                .execute(migrator)
                .await
                .unwrap();
            let mut disposal = migrator.begin().await.unwrap();
            sqlx::query("SET LOCAL ROLE gelyan_privacy")
                .execute(&mut *disposal)
                .await
                .unwrap();
            let removed: bool =
                sqlx::query_scalar("SELECT privacy_anonymize_document('invoice', $1)")
                    .bind(id)
                    .fetch_one(&mut *disposal)
                    .await
                    .unwrap();
            assert!(removed);
            disposal.commit().await.unwrap();
            assert_eq!(
                get_pdf(&admin, &uri, Some(cookie)).await.status(),
                StatusCode::NOT_FOUND
            );
            assert!(matches!(
                worker.process_one().await.unwrap(),
                WorkerStepOutcome::Completed { .. }
            ));
            assert!(storage.get(&key).await.unwrap().is_none());
        }
    }
    tokio::fs::remove_dir_all(root).await.unwrap();
}
