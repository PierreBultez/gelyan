//! P1.4d — product CSV import over HTTP: permission, anti-CSRF, streaming upload with `413
//! file_too_large`, one open import (`409 import_already_running`), state conflicts, mappings,
//! report table and CSV download, all `Cache-Control: no-store` — through the real router on a
//! `gelyan_app` pool. The jobs are run in-process.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::catalog_import::CatalogImportLimits;
use gelyan_core::catalog_import::files::ImportFileStore;
use gelyan_core::catalog_import::runner::CatalogImportRuntime;
use gelyan_core::{
    ConfigService, CreateAdminInput, LocalMediaStorage, MasterKey, create_admin_user,
    install_test_catalog,
};
use gelyan_ext::{GelyanBuilder, NoopSearchEngine};
use gelyan_payment_bank_transfer::BankTransferProvider;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../gelyan-core/tests/fixtures/catalog-import"
);
const BOUNDARY: &str = "gelyan-import-test-boundary";

struct Response {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Response {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    fn problem_type(&self) -> String {
        self.json()["type"].as_str().unwrap_or_default().to_owned()
    }
}

async fn call(app: &axum::Router, request: Request<Body>) -> Response {
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let body = to_bytes(response.into_body(), 64 << 20)
        .await
        .expect("body")
        .to_vec();
    Response {
        status,
        headers,
        body,
    }
}

fn request(
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    csrf: bool,
) -> axum::http::request::Builder {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if csrf {
        builder = builder.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    }
    builder
}

async fn json_call(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> Response {
    let builder = request(method, uri, cookie, true);
    let req = match body {
        Some(b) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string())),
        None => builder.body(Body::empty()),
    }
    .expect("request");
    call(app, req).await
}

fn multipart(parts: &[(&str, &str, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (field, file_name, bytes) in parts {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

async fn upload(
    app: &axum::Router,
    cookie: Option<&str>,
    csrf: bool,
    parts: &[(&str, &str, &[u8])],
) -> Response {
    let req = request(Method::POST, "/api/admin/v1/catalog-imports", cookie, csrf)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(multipart(parts)))
        .expect("upload request");
    call(app, req).await
}

async fn login_cookie(app: &axum::Router, email: &str, password: &str) -> String {
    let res = json_call(
        app,
        Method::POST,
        "/api/admin/v1/auth/login",
        None,
        Some(json!({ "email": email, "password": password })),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK);
    res.headers[header::SET_COOKIE]
        .to_str()
        .expect("cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned()
}

fn assert_no_store(res: &Response) {
    let cache = res
        .headers
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(cache.contains("no-store"), "Cache-Control was {cache:?}");
}

struct Env {
    app: axum::Router,
    runtime: Arc<CatalogImportRuntime>,
    pool: PgPool,
    admin: String,
    operator: String,
    root: std::path::PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

async fn env(owner: &PgPool, limits: CatalogImportLimits) -> Env {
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
    install_test_catalog(&pool).await.expect("demo");
    for (email, password, role) in [
        (
            "admin-import@gelyan.local",
            "SuperSecretPassword!2026",
            "admin",
        ),
        (
            "ops-import@gelyan.local",
            "OperatorPassword!2026",
            "operator",
        ),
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
    let registry = Arc::new(
        GelyanBuilder::new()
            .register_module(bank.clone())
            .register_payment_provider(bank)
            .with_search_engine(Arc::new(NoopSearchEngine))
            .build()
            .expect("registry"),
    );
    let mut schemas = gelyan_core::core_config_sections_with_metadata();
    schemas.extend_from_slice(registry.config_sections_with_metadata());
    let config = Arc::new(
        ConfigService::new_with_metadata(pool.clone(), MasterKey::generate(), schemas)
            .expect("config service")
            .with_validators(registry.modules().to_vec()),
    );
    let root = std::env::temp_dir().join(format!("gelyan-import-http-{}", Uuid::now_v7()));
    let runtime = Arc::new(CatalogImportRuntime {
        limits,
        ..CatalogImportRuntime::new(
            pool.clone(),
            ImportFileStore::new(root.join("imports")),
            Arc::new(LocalMediaStorage::new(root.join("media"))),
        )
    });
    let state = AppState::new(
        pool.clone(),
        registry,
        config,
        AppStateConfig {
            demo_mode: true,
            cookie_secure: false,
            ..AppStateConfig::default()
        },
    )
    .with_catalog_import(runtime.clone());
    let app = build_app_router(state, &[], None);
    let admin = login_cookie(
        &app,
        "admin-import@gelyan.local",
        "SuperSecretPassword!2026",
    )
    .await;
    let operator = login_cookie(&app, "ops-import@gelyan.local", "OperatorPassword!2026").await;
    Env {
        app,
        runtime,
        pool,
        admin,
        operator,
        root,
    }
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(std::path::Path::new(FIXTURES).join(name)).expect("fixture")
}

/// Map every value the analysis found to the demo shop.
async fn full_mappings(pool: &PgPool, needs: &Value) -> Value {
    let channel: Uuid = sqlx::query_scalar("SELECT id FROM channels ORDER BY created_at LIMIT 1")
        .fetch_one(pool)
        .await
        .unwrap();
    let (store, root): (Uuid, Uuid) =
        sqlx::query_as("SELECT id, root_category_id FROM stores ORDER BY created_at LIMIT 1")
            .fetch_one(pool)
            .await
            .unwrap();
    let tax: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(pool)
            .await
            .unwrap();
    let set: Uuid = sqlx::query_scalar("SELECT id FROM attribute_sets WHERE code = 'default'")
        .fetch_one(pool)
        .await
        .unwrap();
    let map = |kind: &str, target: Value| -> Value {
        let mut out = serde_json::Map::new();
        for key in needs[kind].as_object().unwrap().keys() {
            out.insert(key.clone(), target.clone());
        }
        Value::Object(out)
    };
    let mut store_views = serde_json::Map::new();
    for key in needs["store_view"].as_object().unwrap().keys() {
        store_views.insert(
            key.clone(),
            if key == "fr" {
                json!(store)
            } else {
                Value::Null
            },
        );
    }
    json!({
        "website": map("website", json!(channel)),
        "store_view": store_views,
        "category_root": map("category_root", json!(root)),
        "tax_class": map("tax_class", json!(tax)),
        "attribute_set": map("attribute_set", json!(set)),
    })
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn import_flow_over_http_with_permission_csrf_conflicts_and_report(owner: PgPool) {
    let env = env(&owner, CatalogImportLimits::default()).await;
    let csv = fixture("catalog_product_kopang.csv");
    let zip = fixture("images_kopang.zip");
    let parts: [(&str, &str, &[u8]); 2] =
        [("csv", "export.csv", &csv), ("images", "images.zip", &zip)];

    // Authentication, permission and anti-CSRF come first.
    let res = upload(&env.app, None, true, &parts).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    let res = upload(&env.app, Some(&env.operator), true, &parts).await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    assert_eq!(res.problem_type(), "urn:gelyan:error:insufficient_role");
    let res = json_call(
        &env.app,
        Method::GET,
        "/api/admin/v1/catalog-imports",
        Some(&env.operator),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    let res = upload(&env.app, Some(&env.admin), false, &parts).await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    assert_eq!(res.problem_type(), "urn:gelyan:error:csrf_header_missing");

    // A CSV is required.
    let res = upload(
        &env.app,
        Some(&env.admin),
        true,
        &[("images", "images.zip", &zip)],
    )
    .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Upload: 201, stored, analysis queued.
    let res = upload(&env.app, Some(&env.admin), true, &parts).await;
    assert_eq!(
        res.status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&res.body)
    );
    assert_no_store(&res);
    let created = res.json();
    let id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    assert_eq!(created["status"], "uploaded");
    assert_eq!(created["csv_bytes"], json!(csv.len()));
    assert_eq!(created["images_bytes"], json!(zip.len()));
    assert_eq!(created["created_by_name"], "Test admin");

    // One open import at a time.
    let res = upload(&env.app, Some(&env.admin), true, &parts).await;
    assert_eq!(res.status, StatusCode::CONFLICT);
    assert_eq!(
        res.problem_type(),
        "urn:gelyan:error:import_already_running"
    );

    env.runtime.run_analyse_check(id).await.unwrap();
    let uri = format!("/api/admin/v1/catalog-imports/{id}");
    let res = json_call(&env.app, Method::GET, &uri, Some(&env.admin), None).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_no_store(&res);
    let analysed = res.json();
    assert_eq!(analysed["status"], "awaiting_mapping");
    assert_eq!(analysed["counts"]["rows"], 14);
    assert_eq!(analysed["options"]["date_format"], "day_month_year");

    // Apply before the check is a state conflict.
    let res = json_call(
        &env.app,
        Method::POST,
        &format!("{uri}/apply"),
        Some(&env.admin),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::CONFLICT);
    assert_eq!(res.problem_type(), "urn:gelyan:error:import_state_conflict");

    // Mappings: an incomplete set is a 422 naming the values.
    let mappings = full_mappings(&env.pool, &analysed["mapping_needs"]).await;
    let mut options = analysed["options"].clone();
    options["error_handling"] = json!("skip_errors");
    let mut partial = mappings.clone();
    partial["tax_class"] = json!({});
    let res = json_call(
        &env.app,
        Method::PUT,
        &format!("{uri}/mappings"),
        Some(&env.admin),
        Some(json!({ "mappings": partial, "options": options })),
    )
    .await;
    assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(res.problem_type(), "urn:gelyan:error:mapping_missing");
    let res = json_call(
        &env.app,
        Method::PUT,
        &format!("{uri}/mappings"),
        Some(&env.admin),
        Some(json!({ "mappings": mappings, "options": options })),
    )
    .await;
    assert_eq!(
        res.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&res.body)
    );
    assert_eq!(res.json()["status"], "checking");
    env.runtime.run_analyse_check(id).await.unwrap();
    let checked = json_call(&env.app, Method::GET, &uri, Some(&env.admin), None)
        .await
        .json();
    assert_eq!(checked["status"], "checked", "{checked}");
    assert_eq!(checked["counts"]["can_apply"], true);
    assert!(!checked["preview"].as_array().unwrap().is_empty());
    let preview = &checked["preview"][0];
    assert!(
        preview["displayed_price_display"]
            .as_str()
            .unwrap()
            .contains('€')
    );

    // Apply, then a second apply is a conflict.
    let res = json_call(
        &env.app,
        Method::POST,
        &format!("{uri}/apply"),
        Some(&env.admin),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.json()["status"], "importing");
    let res = json_call(
        &env.app,
        Method::POST,
        &format!("{uri}/apply"),
        Some(&env.admin),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::CONFLICT);
    for _ in 0..20 {
        env.runtime.run_apply(id).await.unwrap();
    }
    let done = json_call(&env.app, Method::GET, &uri, Some(&env.admin), None)
        .await
        .json();
    assert!(
        done["status"] == "completed" || done["status"] == "completed_with_errors",
        "{done}"
    );
    assert!(done["counts"]["created"].as_u64().unwrap() > 0);
    assert_eq!(done["has_report"], true);
    // Resume and cancel are refused on a finished import.
    let res = json_call(
        &env.app,
        Method::POST,
        &format!("{uri}/resume"),
        Some(&env.admin),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::CONFLICT);
    let res = json_call(
        &env.app,
        Method::POST,
        &format!("{uri}/cancel"),
        Some(&env.admin),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::CONFLICT);

    // Report table, filtered by severity, and the CSV download.
    let res = json_call(
        &env.app,
        Method::GET,
        &format!("{uri}/report?severity=warning&limit=5"),
        Some(&env.admin),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_no_store(&res);
    let page = res.json();
    assert!(page["total"].as_u64().unwrap() > 0);
    assert!(page["items"].as_array().unwrap().len() <= 5);
    assert!(
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["severity"] == "warning")
    );
    let res = json_call(
        &env.app,
        Method::GET,
        &format!("{uri}/report.csv"),
        Some(&env.admin),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_no_store(&res);
    assert!(
        res.headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/csv")
    );
    assert!(res.body.starts_with("\u{feff}".as_bytes()));
    let text = String::from_utf8(res.body).unwrap();
    assert!(text.lines().next().unwrap().contains("ligne"));

    // List, newest first.
    let res = json_call(
        &env.app,
        Method::GET,
        "/api/admin/v1/catalog-imports",
        Some(&env.admin),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_no_store(&res);
    assert_eq!(res.json()["total"], 1);

    // Unknown import.
    let res = json_call(
        &env.app,
        Method::POST,
        &format!("/api/admin/v1/catalog-imports/{}/cancel", Uuid::now_v7()),
        Some(&env.admin),
        None,
    )
    .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn oversized_files_are_refused_with_413_and_leave_nothing_behind(owner: PgPool) {
    let env = env(
        &owner,
        CatalogImportLimits {
            max_csv_bytes: 1024,
            max_csv_rows: 200_000,
            max_zip_bytes: 2048,
        },
    )
    .await;
    let big_csv = format!("sku,name\n{}", "KP-X,Plaid\n".repeat(200)).into_bytes();
    let res = upload(
        &env.app,
        Some(&env.admin),
        true,
        &[("csv", "big.csv", &big_csv)],
    )
    .await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(res.problem_type(), "urn:gelyan:error:file_too_large");
    assert_eq!(res.json()["field"], "csv");

    let small_csv = b"sku,name\nKP-X,Plaid\n".to_vec();
    let big_zip = vec![0_u8; 3000];
    let res = upload(
        &env.app,
        Some(&env.admin),
        true,
        &[
            ("csv", "small.csv", &small_csv),
            ("images", "big.zip", &big_zip),
        ],
    )
    .await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(res.problem_type(), "urn:gelyan:error:file_too_large");

    // A body larger than both limits together is cut by the route's own body limit.
    let huge = vec![b'a'; 8 * 1024];
    let res = upload(
        &env.app,
        Some(&env.admin),
        true,
        &[("csv", "a.csv", &huge), ("images", "b.zip", &huge)],
    )
    .await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);

    // Nothing was registered and no import folder is left.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM catalog_imports")
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let left = std::fs::read_dir(env.runtime.files.root())
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(left, 0);

    // Other Admin routes keep their small default body limit.
    let res = json_call(
        &env.app,
        Method::PUT,
        &format!("/api/admin/v1/catalog-imports/{}/mappings", Uuid::now_v7()),
        Some(&env.admin),
        Some(json!({ "padding": "x".repeat(3 * 1024 * 1024) })),
    )
    .await;
    assert_eq!(res.status, StatusCode::PAYLOAD_TOO_LARGE);
}
