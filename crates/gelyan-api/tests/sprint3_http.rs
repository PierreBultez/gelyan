use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::{
    ConfigService, CreateAdminInput, LocalMediaStorage, MasterKey, create_admin_user, seed_baseline,
};
use gelyan_ext::{GelyanBuilder, NoopSearchEngine};
use gelyan_types::ProblemDetails;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

/// Build a pool where EVERY connection runs `SET ROLE gelyan_app`, so the catalog services and
/// routers under test run with the real least-privilege production grants (`docs/04-data-model.md`).
/// The migrator pool handed to `#[sqlx::test]` is kept only for explicitly privileged fixtures.
async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    let pool = PgPoolOptions::new()
        .max_connections(16)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("failed to build gelyan_app pool");
    let role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&pool)
        .await
        .expect("current_user");
    assert_eq!(role, "gelyan_app", "runtime pool must run as gelyan_app");
    pool
}

fn synthetic_png() -> Vec<u8> {
    let mut img = RgbImage::new(120, 80);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgb([(x * 2) as u8, (y * 3) as u8, 180]);
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, ImageFormat::Png)
        .expect("png");
    buf.into_inner()
}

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
async fn sprint3_http_operator_option_a_catalog_crud_media_and_search(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let seed = seed_baseline(&pool).await.expect("seed");
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&pool)
            .await
            .expect("tax class");

    create_admin_user(
        &pool,
        &CreateAdminInput {
            email: "admin-s3@gelyan.local".to_owned(),
            password: "SuperSecretPassword!2026".to_owned(),
            first_name: "Admin".to_owned(),
            last_name: "S3".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create super_admin");

    create_admin_user(
        &pool,
        &CreateAdminInput {
            email: "ops-s3@gelyan.local".to_owned(),
            password: "OperatorPassword!2026".to_owned(),
            first_name: "Ops".to_owned(),
            last_name: "S3".to_owned(),
            role_code: "operator".to_owned(),
        },
    )
    .await
    .expect("create operator");

    let media_dir = std::env::temp_dir().join(format!("gelyan-http-media-{}", Uuid::now_v7()));
    let storage = Arc::new(LocalMediaStorage::new(&media_dir));
    let registry = Arc::new(
        GelyanBuilder::new()
            .with_search_engine(Arc::new(NoopSearchEngine))
            .with_media_storage(storage)
            .build()
            .expect("registry"),
    );
    let config_service = Arc::new(ConfigService::from_registry(
        pool.clone(),
        MasterKey::generate(),
        &registry,
    ));
    let state = AppState::new(
        pool.clone(),
        registry,
        config_service,
        AppStateConfig::default(),
    );
    let app = build_app_router(state, &[], None);

    let admin_cookie =
        login_cookie(&app, "admin-s3@gelyan.local", "SuperSecretPassword!2026").await;
    let ops_cookie = login_cookie(&app, "ops-s3@gelyan.local", "OperatorPassword!2026").await;

    // 1. Option A: operator CAN read attributes, CANNOT create attributes (403 insufficient_role).
    let ops_list_attrs = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/admin/v1/attributes")
                .header(header::COOKIE, &ops_cookie)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(ops_list_attrs.status(), StatusCode::OK);

    let ops_create_attr = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/attributes")
                .header(header::COOKIE, &ops_cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "code": "forbidden_attr",
                        "label_i18n": {"fr": "Interdit"},
                        "data_type": "text"
                    })
                    .to_string(),
                ))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(ops_create_attr.status(), StatusCode::FORBIDDEN);
    let body_bytes = to_bytes(ops_create_attr.into_body(), 32 * 1024)
        .await
        .unwrap();
    let problem: ProblemDetails = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(problem.problem_type, "urn:gelyan:error:insufficient_role");

    // 2. super_admin CAN create attribute.
    let admin_create_attr = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/attributes")
                .header(header::COOKIE, &admin_cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "code": "material",
                        "label_i18n": {"fr": "Matière"},
                        "data_type": "text",
                        "is_searchable": true
                    })
                    .to_string(),
                ))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(admin_create_attr.status(), StatusCode::CREATED);

    // 3. Option A: operator CAN create a product and upload lossy WebP media to it.
    let ops_create_prod = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/products")
                .header(header::COOKIE, &ops_cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "sku": "OPS-PROD-001",
                        "attribute_set_id": seed.default_attribute_set_id,
                        "tax_class_id": tax_class_id,
                        "status": "draft",
                        "visibility": "catalog_search",
                        "channels": [{ "channel_id": seed.channel_id, "is_enabled": true }],
                        "translations": [{
                            "store_id": seed.store_id,
                            "name": "Produit Opérateur",
                            "slug": "produit-operateur"
                        }]
                    })
                    .to_string(),
                ))
                .expect("req"),
        )
        .await
        .expect("resp");
    assert_eq!(ops_create_prod.status(), StatusCode::CREATED);
    let prod_bytes = to_bytes(ops_create_prod.into_body(), 64 * 1024)
        .await
        .unwrap();
    let prod_json: serde_json::Value = serde_json::from_slice(&prod_bytes).unwrap();
    let prod_id = prod_json["id"].as_str().expect("product id");

    // Upload multipart PNG -> converted to lossy WebP & served at `/media/...`.
    let boundary = "----GelyanTestBoundary";
    let png = synthetic_png();
    let mut mp_body: Vec<u8> = Vec::new();
    mp_body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"role\"\r\n\r\nmain\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    mp_body.extend_from_slice(&png);
    mp_body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let upload_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/admin/v1/products/{prod_id}/media"))
                .header(header::COOKIE, &ops_cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(mp_body))
                .expect("req"),
        )
        .await
        .expect("upload");
    assert_eq!(upload_resp.status(), StatusCode::CREATED);
    let media_bytes = to_bytes(upload_resp.into_body(), 32 * 1024).await.unwrap();
    let media_json: serde_json::Value = serde_json::from_slice(&media_bytes).unwrap();
    assert_eq!(media_json["mime_type"], "image/webp");
    let media_url = media_json["url"].as_str().expect("media url");

    // Serve public WebP blob with `image/webp` + `nosniff`.
    let serve_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(media_url)
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("serve");
    assert_eq!(serve_resp.status(), StatusCode::OK);
    assert_eq!(
        serve_resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/webp"
    );
    assert_eq!(
        serve_resp
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );

    // 4. Cookieless GET /api/store/v1/search?q=hoodie (public cacheable, zero Set-Cookie).
    let search_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/store/v1/search?q=hoodie")
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("search");
    assert_eq!(search_resp.status(), StatusCode::OK);
    assert!(search_resp.headers().get(header::SET_COOKIE).is_none());
    let cc = search_resp
        .headers()
        .get(header::CACHE_CONTROL)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(!cc.contains("no-store") && !cc.contains("private"));

    let _ = std::fs::remove_dir_all(&media_dir);
}
