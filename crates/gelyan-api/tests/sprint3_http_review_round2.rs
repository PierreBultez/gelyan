//! HTTP regression tests for the second Sprint 3 review of PR #11:
//! - Real-world photos (> 2 MB, Axum's default `Multipart` limit) upload fine; > 10 MiB is a
//!   clean `422 media_too_large`.
//! - `POST /products/{id}/promotions|prices` reject a start in the past on a published product
//!   (`422 period_starts_in_past`), and a promotion without `valid_from` starts now.
//! - `/resolve` redirects carry `redirect_target_type` so storefronts pick `/p/` vs `/c/`.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::{
    ConfigService, CreateAdminInput, CreateAdminProductInput, CreateProductPriceInput,
    LocalMediaStorage, MasterKey, ProductChannelInput, ProductTranslationInput, SeedSummary,
    create_admin_product, create_admin_user, seed_baseline,
};
use gelyan_ext::{GelyanBuilder, NoopSearchEngine};
use gelyan_types::{CurrencyCode, ProblemDetails};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};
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

struct TestApp {
    app: axum::Router,
    cookie: String,
    seed: SeedSummary,
}

async fn setup(pool: &PgPool) -> TestApp {
    setup_with_role(pool, "operator").await
}

async fn setup_with_role(pool: &PgPool, role: &str) -> TestApp {
    let seed = seed_baseline(pool).await.expect("seed");
    let email = format!("{role}-r2@gelyan.local");
    create_admin_user(
        pool,
        &CreateAdminInput {
            email: email.clone(),
            password: "OperatorPassword!2026".to_owned(),
            first_name: "Ops".to_owned(),
            last_name: "R2".to_owned(),
            role_code: role.to_owned(),
        },
    )
    .await
    .expect("operator");

    let media_dir = std::env::temp_dir().join(format!("gelyan-http-r2-{}", Uuid::now_v7()));
    let registry = Arc::new(
        GelyanBuilder::new()
            .with_search_engine(Arc::new(NoopSearchEngine))
            .with_media_storage(Arc::new(LocalMediaStorage::new(&media_dir)))
            .build()
            .expect("registry"),
    );
    let config_service = Arc::new(ConfigService::from_registry(
        pool.clone(),
        MasterKey::generate(),
        &registry,
    ));
    let app = build_app_router(
        AppState::new(
            pool.clone(),
            registry,
            config_service,
            AppStateConfig::default(),
        ),
        &[],
        None,
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/admin/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .body(Body::from(
                    json!({ "email": email, "password": "OperatorPassword!2026" }).to_string(),
                ))
                .expect("req"),
        )
        .await
        .expect("login");
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .expect("cookie")
        .to_str()
        .expect("str")
        .split(';')
        .next()
        .expect("kv")
        .to_owned();

    TestApp { app, cookie, seed }
}

async fn active_product(pool: &PgPool, seed: &SeedSummary, sku: &str, slug: &str) -> Uuid {
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(pool)
            .await
            .expect("tax class");
    create_admin_product(
        pool,
        &CreateAdminProductInput {
            rapidly_perishable: false,
            sku: sku.to_owned(),
            product_type: None,
            attribute_set_id: seed.default_attribute_set_id,
            tax_class_id,
            status: "active".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: Some(400),
            unit_measure: None,
            unit_quantity: None,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: None,
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({}),
            channels: vec![ProductChannelInput {
                channel_id: seed.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: seed.store_id,
                name: format!("Produit {sku}"),
                slug: slug.to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({}),
            }],
            category_ids: vec![],
            inventory: None,
            initial_price: Some(CreateProductPriceInput {
                channel_id: seed.channel_id,
                customer_group_id: None,
                min_qty: Decimal::ONE,
                currency_code: CurrencyCode::parse("EUR").expect("EUR"),
                tax_included: true,
                price: Decimal::from(100),
                valid_from: OffsetDateTime::now_utc(),
                valid_to: None,
                close_overlapping_open: true,
            }),
        },
    )
    .await
    .expect("product")
    .id
}

/// Incompressible pseudo-random RGB PNG (a "real photo" for the upload size limits).
fn noisy_png(width: u32, height: u32) -> Vec<u8> {
    let mut state: u32 = 0x1234_5678;
    let mut img = RgbImage::new(width, height);
    for px in img.pixels_mut() {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let [a, b, c, _] = state.to_le_bytes();
        *px = Rgb([a, b, c]);
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, ImageFormat::Png)
        .expect("png");
    buf.into_inner()
}

fn multipart_body(boundary: &str, file: &[u8]) -> Vec<u8> {
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"role\"\r\n\r\ngallery\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"photo.png\"\r\nContent-Type: image/png\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(file);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

async fn upload(t: &TestApp, product_id: Uuid, file: &[u8]) -> axum::response::Response {
    let boundary = "----GelyanR2Boundary";
    t.app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/admin/v1/products/{product_id}/media"))
                .header(header::COOKIE, &t.cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(multipart_body(boundary, file)))
                .expect("req"),
        )
        .await
        .expect("upload")
}

async fn problem(resp: axum::response::Response) -> ProblemDetails {
    let bytes = to_bytes(resp.into_body(), 64 * 1024).await.expect("body");
    serde_json::from_slice(&bytes).expect("problem json")
}

async fn json_body(resp: axum::response::Response) -> serde_json::Value {
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.expect("body");
    serde_json::from_slice(&bytes).expect("json")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn photos_above_axum_default_2mb_limit_upload_and_oversized_files_get_422(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let t = setup(&pool).await;
    let product_id = active_product(&pool, &t.seed, "SKU-BIG-PHOTO", "grosse-photo").await;

    // ~3.6 MB incompressible PNG: rejected by Axum's 2 MB default before the fix.
    let photo = noisy_png(1100, 1100);
    assert!(
        photo.len() > 3 * 1024 * 1024,
        "fixture must exceed 2 MB, got {}",
        photo.len()
    );
    let resp = upload(&t, product_id, &photo).await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let media = json_body(resp).await;
    assert_eq!(media["mime_type"], "image/webp");

    // > 10 MiB: clean RFC 9457 `media_too_large` instead of an opaque multipart error.
    let oversized = vec![0_u8; 12 * 1024 * 1024];
    let resp = upload(&t, product_id, &oversized).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem(resp).await.problem_type,
        "urn:gelyan:error:media_too_large"
    );
}

async fn post_json(t: &TestApp, uri: &str, body: serde_json::Value) -> axum::response::Response {
    t.app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header::COOKIE, &t.cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .expect("req"),
        )
        .await
        .expect("request")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn published_product_rejects_backdated_periods_over_http(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let t = setup(&pool).await;
    let product_id = active_product(&pool, &t.seed, "SKU-HTTP-BACKDATE", "antidate").await;
    let two_days_ago = (OffsetDateTime::now_utc() - Duration::days(2))
        .format(&Rfc3339)
        .expect("rfc3339");

    let resp = post_json(
        &t,
        &format!("/api/admin/v1/products/{product_id}/promotions"),
        json!({
            "channel_id": t.seed.channel_id,
            "currency_code": "EUR",
            "promotional_price": "70.00",
            "valid_from": two_days_ago,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem(resp).await.problem_type,
        "urn:gelyan:error:period_starts_in_past"
    );

    let resp = post_json(
        &t,
        &format!("/api/admin/v1/products/{product_id}/prices"),
        json!({
            "channel_id": t.seed.channel_id,
            "currency_code": "EUR",
            "price": "120.00",
            "valid_from": two_days_ago,
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem(resp).await.problem_type,
        "urn:gelyan:error:period_starts_in_past"
    );

    // `valid_from` is optional for promotions: omitted = starts now.
    let resp = post_json(
        &t,
        &format!("/api/admin/v1/products/{product_id}/promotions"),
        json!({
            "channel_id": t.seed.channel_id,
            "currency_code": "EUR",
            "promotional_price": "80.00",
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn resolve_redirect_exposes_target_type(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let t = setup(&pool).await;
    let product_id = active_product(&pool, &t.seed, "SKU-HTTP-RENAME", "ancien-nom").await;

    let resp = t
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/admin/v1/products/{product_id}"))
                .header(header::COOKIE, &t.cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "translations": [{
                            "store_id": t.seed.store_id,
                            "name": "Nouveau nom",
                            "slug": "nouveau-nom",
                        }]
                    })
                    .to_string(),
                ))
                .expect("req"),
        )
        .await
        .expect("rename");
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = t
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/store/v1/resolve?path=ancien-nom")
                .body(Body::empty())
                .expect("req"),
        )
        .await
        .expect("resolve");
    assert_eq!(resp.status(), StatusCode::OK);
    let body = json_body(resp).await;
    assert_eq!(body["kind"], "redirect");
    assert_eq!(body["http_status"], 301);
    assert_eq!(body["redirect_to"], "nouveau-nom");
    assert_eq!(body["redirect_target_type"], "product");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn configurable_admin_routes_and_public_cache_use_their_http_contracts(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let TestApp { app, cookie, seed } = setup_with_role(&pool, "super_admin").await;
    let product = post_json(&TestApp { app: app.clone(), cookie: cookie.clone(), seed: seed.clone() },
        "/api/admin/v1/products", json!({
            "sku": "HTTP-CFG", "product_type": "configurable",
            "attribute_set_id": seed.default_attribute_set_id,
            "tax_class_id": sqlx::query_scalar::<_, Uuid>("SELECT id FROM tax_classes WHERE code = 'product_standard'")
                .fetch_one(&pool).await.expect("tax class"),
        })).await;
    assert_eq!(product.status(), StatusCode::CREATED);
    let id = json_body(product).await["id"]
        .as_str()
        .expect("id")
        .to_owned();
    let client = |method: Method, path: String, csrf: bool, body: Option<serde_json::Value>| {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, &cookie);
        if csrf {
            builder = builder.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
        }
        if body.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        app.clone().oneshot(
            builder
                .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
                .expect("request"),
        )
    };

    let axes = format!("/api/admin/v1/products/{id}/variant-axes");
    let forbidden = client(Method::PUT, axes.clone(), false, Some(json!({"axes":[]})))
        .await
        .expect("CSRF response");
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let invalid = client(Method::PUT, axes, true, Some(json!({"axes":[]})))
        .await
        .expect("axes response");
    assert_eq!(invalid.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(invalid.headers()[header::CACHE_CONTROL], "no-store");
    let invalid_problem = problem(invalid).await;
    assert_eq!(invalid_problem.status, 422);

    for suffix in ["variants", "attachable-candidates"] {
        let listed = client(
            Method::GET,
            format!("/api/admin/v1/products/{id}/{suffix}"),
            false,
            None,
        )
        .await
        .expect("list response");
        assert_eq!(listed.status(), StatusCode::OK);
        assert!(
            json_body(listed).await["items"]
                .as_array()
                .expect("items")
                .is_empty()
        );
    }
    let generated = client(
        Method::POST,
        format!("/api/admin/v1/products/{id}/variants/generate"),
        true,
        Some(json!({"axes":[]})),
    )
    .await
    .expect("generate response");
    assert_eq!(generated.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let attached = client(
        Method::POST,
        format!("/api/admin/v1/products/{id}/variants/attach"),
        true,
        Some(json!({"product_ids":[]})),
    )
    .await
    .expect("attach response");
    assert_eq!(attached.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let detached = client(
        Method::DELETE,
        format!("/api/admin/v1/products/{id}/variants/{}", Uuid::now_v7()),
        true,
        None,
    )
    .await
    .expect("detach response");
    assert_eq!(detached.status(), StatusCode::NOT_FOUND);

    let invalid_path = client(
        Method::GET,
        "/api/admin/v1/products/bad-id/variants".to_owned(),
        false,
        None,
    )
    .await
    .expect("path response");
    assert_eq!(invalid_path.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid_path.headers()[header::CONTENT_TYPE],
        ProblemDetails::CONTENT_TYPE
    );

    for path in [
        "/api/store/v1/bootstrap",
        "/api/store/v1/search?q=configurable",
    ] {
        let first = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("public response");
        assert_eq!(first.status(), StatusCode::OK);
        let expected_cache = if path == "/api/store/v1/bootstrap" {
            "no-cache"
        } else {
            "public, max-age=60"
        };
        assert_eq!(
            first.headers()[header::CACHE_CONTROL],
            expected_cache,
            "{path}"
        );
        assert!(first.headers().get(header::SET_COOKIE).is_none());
        let tag = first.headers()[header::ETAG].clone();
        let repeated = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(header::IF_NONE_MATCH, tag)
                    .body(Body::empty())
                    .expect("conditional request"),
            )
            .await
            .expect("304 response");
        assert_eq!(repeated.status(), StatusCode::NOT_MODIFIED);
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn configurable_and_swatch_writes_enforce_their_role_and_http_contract(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let admin = setup_with_role(&pool, "admin").await;
    let operator = setup(&pool).await;

    let response = post_json(
        &admin,
        "/api/admin/v1/attributes",
        json!({
            "code": "http_color", "data_type": "select", "is_variant_axis": true,
            "display_mode": "visual_swatch", "label_i18n": {"fr-FR":"Couleur"}
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let attr = json_body(response).await["id"]
        .as_str()
        .expect("attribute id")
        .parse::<Uuid>()
        .expect("uuid");
    let response = post_json(
        &admin,
        &format!("/api/admin/v1/attributes/{attr}/options"),
        json!({
            "code": "black", "swatch_type": "color", "swatch_value": "#111111",
            "label_i18n": {"fr-FR": "Noir"}
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let option = json_body(response).await["id"]
        .as_str()
        .expect("option id")
        .to_owned();
    let swatch = format!("/api/admin/v1/attributes/{attr}/options/{option}/swatch-image");

    for (account, status) in [(&operator, StatusCode::FORBIDDEN), (&admin, StatusCode::OK)] {
        let boundary = "----GelyanSwatchTest";
        let upload = account
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(&swatch)
                    .header(header::COOKIE, &account.cookie)
                    .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(multipart_body(boundary, &noisy_png(144, 128))))
                    .expect("upload"),
            )
            .await
            .expect("upload response");
        assert_eq!(upload.status(), status);
        if status == StatusCode::OK {
            assert_eq!(
                json_body(upload).await["swatch_image_variants"]
                    .as_array()
                    .expect("variants")
                    .len(),
                4
            );
        } else {
            assert_eq!(
                upload.headers()[header::CONTENT_TYPE],
                ProblemDetails::CONTENT_TYPE
            );
        }
        let delete = account
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(&swatch)
                    .header(header::COOKIE, &account.cookie)
                    .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                    .body(Body::empty())
                    .expect("delete"),
            )
            .await
            .expect("delete response");
        assert_eq!(delete.status(), status);
        if status == StatusCode::OK {
            assert_eq!(json_body(delete).await["swatch_image_variants"], json!([]));
        }
    }

    sqlx::query("INSERT INTO attribute_set_items (attribute_set_id, attribute_id) VALUES ($1, $2)")
        .bind(admin.seed.default_attribute_set_id)
        .bind(attr)
        .execute(&pool)
        .await
        .expect("axis membership");
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&pool)
            .await
            .expect("tax class");
    let response = post_json(
        &operator,
        "/api/admin/v1/products",
        json!({
            "sku": "HTTP-OP-CFG", "product_type": "configurable",
            "attribute_set_id": admin.seed.default_attribute_set_id, "tax_class_id": tax_class_id
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let parent = json_body(response).await["id"]
        .as_str()
        .expect("parent id")
        .to_owned();
    let base = format!("/api/admin/v1/products/{parent}");
    let axes = operator
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("{base}/variant-axes"))
                .header(header::COOKIE, &operator.cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"axes": [{"attribute_id": attr, "position": 0}]}).to_string(),
                ))
                .expect("axes"),
        )
        .await
        .expect("axes response");
    assert_eq!(axes.status(), StatusCode::OK);
    let generated = post_json(
        &operator,
        &format!("{base}/variants/generate"),
        json!({
            "axes": [{"attribute_id": attr, "position": 0, "option_codes": ["black"]}]
        }),
    )
    .await;
    assert_eq!(generated.status(), StatusCode::CREATED);
    let child = json_body(generated).await["created_variants"][0]["id"]
        .as_str()
        .expect("child")
        .to_owned();
    let detached = operator
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("{base}/variants/{child}"))
                .header(header::COOKIE, &operator.cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .body(Body::empty())
                .expect("detach"),
        )
        .await
        .expect("detach response");
    assert_eq!(detached.status(), StatusCode::NO_CONTENT);
    let attached = post_json(
        &operator,
        &format!("{base}/variants/attach"),
        json!({"product_ids":[child]}),
    )
    .await;
    assert_eq!(attached.status(), StatusCode::OK);
    assert_eq!(json_body(attached).await["items"][0]["id"], child);

    sqlx::query("INSERT INTO attribute_options (attribute_id, code, label_i18n)
                 SELECT $1, format('option-%s', value), '{}'::jsonb FROM generate_series(1, 199) value")
        .bind(attr).execute(&pool).await.expect("200 valid axis options");
    let mut codes = vec!["black".to_owned()];
    codes.extend((1..=199).map(|value| format!("option-{value}")));
    let generate = format!("{base}/variants/generate");
    let boundary = post_json(
        &operator,
        &generate,
        json!({
            "axes": [{"attribute_id": attr, "position": 0, "option_codes": codes}]
        }),
    )
    .await;
    assert_eq!(boundary.status(), StatusCode::CREATED);
    let at_cap = json_body(boundary).await;
    assert_eq!(
        at_cap["created_variants"]
            .as_array()
            .expect("new variants")
            .len(),
        199
    );
    assert_eq!(at_cap["skipped_existing_count"], 1);

    codes.push("option-200".to_owned());
    let rejected = post_json(
        &operator,
        &generate,
        json!({
            "axes": [{"attribute_id": attr, "position": 0, "option_codes": codes}]
        }),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        problem(rejected).await.problem_type,
        "urn:gelyan:error:variant_generation_limit_exceeded"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn hidden_product_resolution_rejects_residual_public_alias(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let admin = setup(&pool).await;
    let product = active_product(&pool, &admin.seed, "HTTP-HIDDEN", "http-hidden").await;
    let resolve = || {
        admin.app.clone().oneshot(
            Request::builder()
                .uri("/api/store/v1/resolve?path=http-hidden")
                .body(Body::empty())
                .expect("resolve"),
        )
    };
    assert_eq!(
        resolve().await.expect("published resolve").status(),
        StatusCode::OK
    );

    let patched = admin
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/admin/v1/products/{product}"))
                .header(header::COOKIE, &admin.cookie)
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"visibility":"not_visible"}).to_string()))
                .expect("hide product"),
        )
        .await
        .expect("visibility transition");
    assert_eq!(patched.status(), StatusCode::OK);
    let alias_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM route_aliases WHERE store_id = $1 AND path = 'http-hidden' AND http_status = 200)",
    ).bind(admin.seed.store_id).fetch_one(&pool).await.expect("route was purged");
    assert!(!alias_exists);
    assert_eq!(
        resolve().await.expect("purged resolve").status(),
        StatusCode::NOT_FOUND
    );

    sqlx::query(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status)
                 VALUES ($1, 'http-hidden', 'product', $2, 200)",
    )
    .bind(admin.seed.store_id)
    .bind(product)
    .execute(&pool)
    .await
    .expect("simulate historical alias");
    let hidden = resolve().await.expect("residual alias resolve");
    assert_eq!(hidden.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        hidden.headers()[header::CONTENT_TYPE],
        ProblemDetails::CONTENT_TYPE
    );
}
