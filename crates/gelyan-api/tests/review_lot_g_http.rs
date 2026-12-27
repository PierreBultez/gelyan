//! P0 review Lot G — HTTP contract of the storefront & media fixes (`gelyan_app` pool):
//! - `m23`: `GET /api/store/v1/bootstrap` and `GET /api/store/v1/resolve` carry a strong SHA-256
//!   `ETag` + `Cache-Control: public, max-age=60` and answer `304 Not Modified` (empty body) to a
//!   matching `If-None-Match` (single tag, list, `W/` prefix, `*`), never with `Set-Cookie`.
//! - `m21`: `/media/{*key}` serves the responsive `.avif` / `.webp` variants with the right
//!   `Content-Type`, `nosniff` and `Cache-Control: public, max-age=31536000, immutable`, and the
//!   product detail of `/resolve` exposes them as `media[].variants`.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, build_storefront_router};
use gelyan_core::{
    ConfigService, LocalMediaStorage, MasterKey, install_test_catalog, upload_product_media,
};
use gelyan_ext::GelyanBuilder;
use gelyan_payment_bank_transfer::BankTransferProvider;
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

async fn get(
    app: &Router,
    uri: &str,
    if_none_match: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::builder().method(Method::GET).uri(uri);
    if let Some(inm) = if_none_match {
        req = req.header(header::IF_NONE_MATCH, inm);
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    (status, headers, body)
}

fn header_str(headers: &HeaderMap, name: header::HeaderName) -> &str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

fn assert_cookieless_public(headers: &HeaderMap, cache_control: &str) {
    assert_eq!(header_str(headers, header::CACHE_CONTROL), cache_control);
    assert!(
        headers.get(header::SET_COOKIE).is_none(),
        "must never set a cookie"
    );
}

async fn assert_conditional_contract(app: &Router, uri: &str, cache_control: &str) {
    // 1. Plain GET: 200 + JSON + strong SHA-256 ETag.
    let (status, headers, body) = get(app, uri, None).await;
    assert_eq!(status, StatusCode::OK, "{uri}");
    assert_cookieless_public(&headers, cache_control);
    assert_eq!(
        header_str(&headers, header::CONTENT_TYPE),
        "application/json"
    );
    let etag = header_str(&headers, header::ETAG).to_owned();
    assert_eq!(
        etag.len(),
        66,
        "strong ETag is a quoted 64-hex SHA-256: {etag}"
    );
    assert!(etag.starts_with('"') && etag.ends_with('"'));
    serde_json::from_slice::<serde_json::Value>(&body).expect("JSON body");

    // 2. Deterministic: a second GET returns the same tag.
    let (_, headers_again, _) = get(app, uri, None).await;
    assert_eq!(header_str(&headers_again, header::ETAG), etag);

    // 3. Matching If-None-Match variants → 304, empty body, same caching headers.
    let weak = format!("W/{etag}");
    let list = format!("\"deadbeef\", {weak} , \"other\"");
    for inm in [etag.as_str(), weak.as_str(), list.as_str(), "*"] {
        let (status, headers, body) = get(app, uri, Some(inm)).await;
        assert_eq!(
            status,
            StatusCode::NOT_MODIFIED,
            "{uri} If-None-Match: {inm}"
        );
        assert!(body.is_empty(), "304 must have an empty body");
        assert_cookieless_public(&headers, cache_control);
        assert_eq!(header_str(&headers, header::ETAG), etag);
    }

    // 4. Non-matching If-None-Match → full 200.
    let (status, headers, body) = get(app, uri, Some("\"0000\", W/\"1111\"")).await;
    assert_eq!(status, StatusCode::OK);
    assert_cookieless_public(&headers, cache_control);
    assert_eq!(header_str(&headers, header::ETAG), etag);
    assert!(!body.is_empty());
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m23_bootstrap_and_resolve_etag_revalidation(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;
    let app = build_storefront_router(AppState::with_payment_provider(
        app_pool,
        true,
        Arc::new(BankTransferProvider::demo()),
    ));

    assert_conditional_contract(&app, "/api/store/v1/bootstrap", "no-cache").await;
    assert_conditional_contract(
        &app,
        &format!(
            "/api/store/v1/resolve?path={}",
            report.demo_product_path.trim_start_matches('/')
        ),
        "public, max-age=60",
    )
    .await;

    // Errors keep their RFC 9457 shape and carry no ETag.
    let (status, headers, _) =
        get(&app, "/api/store/v1/resolve?path=does-not-exist-404", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(headers.get(header::ETAG).is_none());
}

fn synthetic_png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
    });
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .expect("png");
    buf.into_inner()
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m21_media_variants_are_served_and_exposed_on_resolve(pool: PgPool) {
    let report = install_test_catalog(&pool).await.expect("demo install");
    let app_pool = connect_as_gelyan_app(&pool).await;
    let media_dir =
        std::env::temp_dir().join(format!("gelyan-lot-g-http-{}", uuid::Uuid::now_v7()));
    let storage = Arc::new(LocalMediaStorage::new(&media_dir));
    let media = upload_product_media(
        &app_pool,
        storage.as_ref(),
        report.demo_product_id,
        synthetic_png(1000, 1250),
        "main",
        serde_json::json!({ "fr-FR": "Hoodie noir" }),
    )
    .await
    .expect("upload");

    let registry = Arc::new(
        GelyanBuilder::new()
            .register_payment_provider(Arc::new(BankTransferProvider::demo()))
            .with_media_storage(storage)
            .build()
            .expect("registry"),
    );
    let config_service = Arc::new(ConfigService::from_registry(
        app_pool.clone(),
        MasterKey::generate(),
        &registry,
    ));
    let app = build_storefront_router(AppState::new(
        app_pool,
        registry,
        config_service,
        AppStateConfig::default(),
    ));

    // Every variant URL is served with its exact type and the immutable long-lived cache policy.
    assert!(media.variants.iter().any(|v| v.format == "avif"));
    for variant in &media.variants {
        let (status, headers, body) = get(&app, &variant.url, None).await;
        assert_eq!(status, StatusCode::OK, "{}", variant.url);
        let expected = if variant.format == "avif" {
            "image/avif"
        } else {
            "image/webp"
        };
        assert_eq!(header_str(&headers, header::CONTENT_TYPE), expected);
        assert_eq!(
            header_str(&headers, header::X_CONTENT_TYPE_OPTIONS),
            "nosniff"
        );
        assert_eq!(
            header_str(&headers, header::CACHE_CONTROL),
            "public, max-age=31536000, immutable"
        );
        assert!(!body.is_empty());
    }

    // The storefront product detail exposes dimensions + variants (and keeps `url`).
    let (status, _, body) = get(
        &app,
        &format!("/api/store/v1/resolve?path={}", report.demo_product_path),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let main = &json["product"]["media"][0];
    assert_eq!(main["url"], media.url);
    assert_eq!(main["width"], 1000);
    assert_eq!(main["height"], 1250);
    let formats: Vec<(String, i64)> = main["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["format"].as_str().unwrap().to_owned(),
                v["width"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        formats,
        vec![
            ("avif".into(), 400),
            ("avif".into(), 800),
            ("avif".into(), 1000),
            ("webp".into(), 400),
            ("webp".into(), 800),
            ("webp".into(), 1000),
        ]
    );
    let _ = std::fs::remove_dir_all(&media_dir);
}
