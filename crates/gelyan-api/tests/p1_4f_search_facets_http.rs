//! Sprint P1.4f — HTTP contract of storefront listings and the Admin search vocabulary over the
//! real Axum router on `gelyan_app`.
//!
//! Proves:
//! - `GET /api/store/v1/search` and `GET /api/store/v1/categories/{id}/products`: response
//!   shape, `f.<code>` / `price` / `in_stock` / `category` / `sort` / `page` / `page_size`,
//!   public cookieless caching (`public, max-age=60`, `ETag`, `304`), never `Set-Cookie`,
//!   `private` or `no-store` on a `200`;
//! - `400 invalid_listing_query` (RFC 9457) for unknown filters or sorts and malformed values;
//! - Meilisearch stopped (S5): category SQL fallback (`facets_unavailable`, `max-age=15`),
//!   search `503 search_unavailable` with `no-store` + `Retry-After`; never a `500`;
//! - search terms never reach the logs;
//! - Admin vocabulary: read for every admin, writes for the catalogue permission only, CSRF,
//!   `409`, `422`, `202` reindex;
//! - bootstrap `listing_filters`.

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::{
    ConfigService, CreateAdminInput, MasterKey, create_admin_user, install_test_catalog,
    reindex_store,
};
use gelyan_ext::{GelyanBuilder, SearchEngine};
use gelyan_search_meilisearch::{MeilisearchConfig, MeilisearchEngine};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const ADMIN_PASSWORD: &str = "SearchAdmin!2026";
const ORIGIN: &str = "http://localhost:4200";

#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

impl Write for CapturedLogs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut v) = self.0.lock() {
            v.extend_from_slice(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLogs {
    type Writer = CapturedLogs;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl CapturedLogs {
    fn text(&self) -> String {
        self.0
            .lock()
            .map(|v| String::from_utf8_lossy(&v).into_owned())
            .unwrap_or_default()
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Reply {
    fn code(&self) -> &str {
        self.body["type"]
            .as_str()
            .and_then(|t| t.strip_prefix("urn:gelyan:error:"))
            .unwrap_or("")
    }

    fn header(&self, name: header::HeaderName) -> &str {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }

    fn session_cookie(&self) -> String {
        self.header(header::SET_COOKIE)
            .split(';')
            .next()
            .expect("session cookie")
            .to_owned()
    }

    /// Public, cookieless listing response.
    fn assert_public(&self, max_age: &str) {
        assert_eq!(
            self.header(header::CACHE_CONTROL),
            format!("public, max-age={max_age}")
        );
        assert!(self.headers.get(header::SET_COOKIE).is_none());
        assert!(!self.header(header::ETAG).is_empty());
    }
}

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    csrf: bool,
    body: Option<Value>,
    if_none_match: Option<&str>,
) -> Reply {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::ORIGIN, ORIGIN);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if csrf {
        b = b.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    }
    if let Some(tag) = if_none_match {
        b = b.header(header::IF_NONE_MATCH, tag);
    }
    let req = match body {
        Some(v) => b
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .expect("request");
    let resp = app.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let headers = resp.headers().clone();
    let raw = to_bytes(resp.into_body(), 4 << 20).await.expect("bytes");
    Reply {
        status,
        headers,
        body: serde_json::from_slice(&raw).unwrap_or(Value::Null),
    }
}

async fn get(app: &axum::Router, uri: &str) -> Reply {
    send(app, Method::GET, uri, None, false, None, None).await
}

struct Env {
    app: axum::Router,
    pool: PgPool,
    store_id: Uuid,
    store_code: String,
    pulls_id: Uuid,
}

async fn env(owner: &PgPool, engine: Arc<dyn SearchEngine>) -> Env {
    let report = install_test_catalog(owner).await.expect("demo");
    let store_code = format!("p14f_http_{}", Uuid::now_v7().simple());
    sqlx::query("UPDATE stores SET code = $2 WHERE id = $1")
        .bind(report.baseline.store_id)
        .bind(&store_code)
        .execute(owner)
        .await
        .expect("unique store code");
    let pulls_id: Uuid = sqlx::query_scalar(
        "SELECT target_id FROM route_aliases WHERE path = 'vetements/pulls' AND target_type = 'category'",
    )
    .fetch_one(owner)
    .await
    .expect("Pulls");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(12)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .expect("gelyan_app pool");
    for (email, role) in [
        ("search-admin@gelyan.local", "admin"),
        ("search-ops@gelyan.local", "operator"),
    ] {
        create_admin_user(
            &pool,
            &CreateAdminInput {
                email: email.to_owned(),
                password: ADMIN_PASSWORD.to_owned(),
                first_name: "Test".to_owned(),
                last_name: role.to_owned(),
                role_code: role.to_owned(),
            },
        )
        .await
        .expect("admin");
    }
    let registry = Arc::new(
        GelyanBuilder::new()
            .with_search_engine(engine)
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
    Env {
        app: build_app_router(state, &[], None),
        pool,
        store_id: report.baseline.store_id,
        store_code,
        pulls_id,
    }
}

async fn admin_login(app: &axum::Router, email: &str) -> String {
    let r = send(
        app,
        Method::POST,
        "/api/admin/v1/auth/login",
        None,
        true,
        Some(json!({ "email": email, "password": ADMIN_PASSWORD })),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    r.session_cookie()
}

fn meili_config() -> MeilisearchConfig {
    MeilisearchConfig {
        base_url: std::env::var("MEILISEARCH_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:7700".to_owned()),
        api_key: std::env::var("MEILISEARCH_API_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
    }
}

fn stopped_engine() -> Arc<dyn SearchEngine> {
    Arc::new(MeilisearchEngine::new(MeilisearchConfig {
        base_url: "http://127.0.0.1:9".to_owned(),
        api_key: None,
    }))
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn s5_stopped_engine_validation_admin_vocabulary_and_no_term_in_logs(owner: PgPool) {
    let env = env(&owner, stopped_engine()).await;
    let app = &env.app;
    let logs = CapturedLogs::default();
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(logs.clone())
        .with_ansi(false)
        .finish();
    let _log_guard = tracing::subscriber::set_default(sub);

    // Bootstrap lists the filterable attribute codes.
    let boot = get(app, "/api/store/v1/bootstrap").await;
    assert_eq!(boot.status, StatusCode::OK);
    let category_codes = boot.body["listing_filters"]["category"]
        .as_array()
        .expect("category codes");
    assert!(category_codes.contains(&json!("color")));
    assert!(category_codes.contains(&json!("size")));
    assert!(!category_codes.contains(&json!("composition")));

    // S5: category served by the SQL fallback, short public cache.
    let category = format!("/api/store/v1/categories/{}/products", env.pulls_id);
    let fallback = get(app, &format!("{category}?f.color=noir&sort=price_desc")).await;
    assert_eq!(fallback.status, StatusCode::OK);
    fallback.assert_public("15");
    assert_eq!(fallback.body["facets_unavailable"], json!(true));
    assert_eq!(fallback.body["facets"], json!([]));
    assert_eq!(fallback.body["total"], json!(5));
    assert_eq!(fallback.body["sort"], json!("price_desc"));
    assert_eq!(fallback.body["items"][0]["sku"], json!("KP-PULL-SOIR-BLEU"));
    assert_eq!(fallback.body["kind"], json!("category"));
    for key in [
        "items",
        "total",
        "page",
        "page_count",
        "facets",
        "applied",
        "sorts",
    ] {
        assert!(fallback.body.get(key).is_some(), "{key}");
    }

    // S5: search answers 503 search_unavailable, never cached.
    let unavailable = get(app, "/api/store/v1/search?q=confidentielterme").await;
    assert_eq!(unavailable.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(unavailable.code(), "search_unavailable");
    assert_eq!(unavailable.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(unavailable.header(header::RETRY_AFTER), "30");
    assert_eq!(
        unavailable.header(header::CONTENT_TYPE),
        "application/problem+json"
    );
    let instant = get(app, "/api/store/v1/search?q=confidentielterme&limit=8").await;
    assert_eq!(instant.status, StatusCode::SERVICE_UNAVAILABLE);

    // 400 invalid_listing_query.
    for uri in [
        format!("{category}?f.unknown_attr=x"),
        format!("{category}?f.composition=x"),
        format!("{category}?sort=relevance"),
        format!("{category}?sort=cheapest"),
        format!("{category}?page_size=30"),
        format!("{category}?page=0"),
        format!("{category}?page=abc"),
        format!("{category}?price=abc"),
        format!("{category}?price=9000-1000"),
        format!("{category}?in_stock=maybe"),
        format!("{category}?q=pull"),
        format!("{category}?category={}", env.pulls_id),
        format!("{category}?sort=newest&sort=price_asc"),
        format!("/api/store/v1/search?q={}", "a".repeat(201)),
        "/api/store/v1/search?q=pull&category=nope".to_owned(),
        "/api/store/v1/search?q=pull&limit=500".to_owned(),
        // Header (instant) search: same terms checks as the page (R9).
        format!("/api/store/v1/search?q={}&limit=8", "a".repeat(201)),
        "/api/store/v1/search?q=pull%07&limit=8".to_owned(),
        // A category that is not in this store's tree (R6).
        "/api/store/v1/search?q=pull&category=00000000-0000-7000-8000-000000000000".to_owned(),
        format!("/api/store/v1/search?q={}", "x".repeat(5000)),
    ] {
        let r = get(app, &uri).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{uri:.80}");
        assert_eq!(r.code(), "invalid_listing_query", "{uri:.80}");
        assert!(r.headers.get(header::SET_COOKIE).is_none());
    }
    // Unknown categories are 404, never 500.
    for uri in [
        format!("/api/store/v1/categories/{}/products", Uuid::now_v7()),
        "/api/store/v1/categories/not-a-uuid/products".to_owned(),
    ] {
        assert_eq!(get(app, &uri).await.status, StatusCode::NOT_FOUND, "{uri}");
    }
    assert!(
        !logs.text().contains("confidentielterme"),
        "search terms never reach the logs"
    );

    // Admin vocabulary.
    let admin = admin_login(app, "search-admin@gelyan.local").await;
    let ops = admin_login(app, "search-ops@gelyan.local").await;
    let base = format!("/api/admin/v1/stores/{}/search", env.store_id);
    let read = send(app, Method::GET, &base, Some(&ops), false, None, None).await;
    assert_eq!(
        read.status,
        StatusCode::OK,
        "every admin reads the vocabulary"
    );
    assert_eq!(read.body["synonyms"], json!([]));
    let denied = send(
        app,
        Method::POST,
        &format!("{base}/synonyms"),
        Some(&ops),
        true,
        Some(json!({ "terms": ["pull", "sweat"] })),
        None,
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(denied.code(), "insufficient_role");
    let no_csrf = send(
        app,
        Method::POST,
        &format!("{base}/synonyms"),
        Some(&admin),
        false,
        Some(json!({ "terms": ["pull", "sweat"] })),
        None,
    )
    .await;
    assert_eq!(no_csrf.status, StatusCode::FORBIDDEN);
    let created = send(
        app,
        Method::POST,
        &format!("{base}/synonyms"),
        Some(&admin),
        true,
        Some(json!({ "terms": ["Pull", "sweat"] })),
        None,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.body["terms"], json!(["pull", "sweat"]));
    assert!(created.body.get("one_way_source").is_none());
    let synonym_id = created.body["id"].as_str().expect("id").to_owned();
    let conflict = send(
        app,
        Method::POST,
        &format!("{base}/synonyms"),
        Some(&admin),
        true,
        Some(json!({ "terms": ["sweat", "pull"] })),
        None,
    )
    .await;
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    assert_eq!(conflict.code(), "search_synonym_exists");
    let invalid = send(
        app,
        Method::POST,
        &format!("{base}/synonyms"),
        Some(&admin),
        true,
        Some(json!({ "terms": ["seul"] })),
        None,
    )
    .await;
    assert_eq!(invalid.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(invalid.code(), "invalid_search_vocabulary");
    let one_way = send(
        app,
        Method::PUT,
        &format!("{base}/synonyms/{synonym_id}"),
        Some(&admin),
        true,
        Some(json!({ "terms": ["pull"], "one_way_source": "maille" })),
        None,
    )
    .await;
    assert_eq!(one_way.status, StatusCode::OK);
    assert_eq!(one_way.body["one_way_source"], json!("maille"));
    let stop = send(
        app,
        Method::POST,
        &format!("{base}/stop-words"),
        Some(&admin),
        true,
        Some(json!({ "word": "Le" })),
        None,
    )
    .await;
    assert_eq!(stop.status, StatusCode::CREATED);
    assert_eq!(stop.body["word"], json!("le"));
    let vocabulary = send(app, Method::GET, &base, Some(&admin), false, None, None).await;
    assert_eq!(vocabulary.body["stop_words"], json!(["le"]));
    assert_eq!(vocabulary.body["reindex"]["state"], json!("pending"));
    assert_eq!(read.header(header::CACHE_CONTROL), "no-store");
    let removed = send(
        app,
        Method::DELETE,
        &format!("{base}/stop-words/le"),
        Some(&admin),
        true,
        None,
        None,
    )
    .await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
    let deleted = send(
        app,
        Method::DELETE,
        &format!("{base}/synonyms/{synonym_id}"),
        Some(&admin),
        true,
        None,
        None,
    )
    .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    let reindex = send(
        app,
        Method::POST,
        &format!("{base}/reindex"),
        Some(&admin),
        true,
        None,
        None,
    )
    .await;
    assert_eq!(reindex.status, StatusCode::ACCEPTED);
    assert_eq!(reindex.body["state"], json!("pending"));
    let ops_reindex = send(
        app,
        Method::POST,
        &format!("{base}/reindex"),
        Some(&ops),
        true,
        None,
        None,
    )
    .await;
    assert_eq!(ops_reindex.status, StatusCode::FORBIDDEN);
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM async_jobs WHERE job_type = 'search.reindex_store'
          AND status = 'pending' AND payload->>'store_id' = $1::text",
    )
    .bind(env.store_id)
    .fetch_one(&env.pool)
    .await
    .expect("jobs");
    assert_eq!(
        pending, 1,
        "every write deduplicated into one pending reindex"
    );
    let unknown_store = send(
        app,
        Method::GET,
        &format!("/api/admin/v1/stores/{}/search", Uuid::now_v7()),
        Some(&admin),
        false,
        None,
        None,
    )
    .await;
    assert_eq!(unknown_store.status, StatusCode::NOT_FOUND);

    // Admin attribute form fields.
    let attrs = send(
        app,
        Method::GET,
        "/api/admin/v1/attributes",
        Some(&admin),
        false,
        None,
        None,
    )
    .await;
    let color = attrs.body["items"]
        .as_array()
        .or_else(|| attrs.body.as_array())
        .and_then(|items| items.iter().find(|a| a["code"] == json!("color")))
        .cloned()
        .expect("color attribute");
    assert_eq!(color["is_filterable_in_search"], json!(true));
    let text_filter = send(
        app,
        Method::POST,
        "/api/admin/v1/attributes",
        Some(&admin),
        true,
        Some(json!({
            "code": "fit_note",
            "label_i18n": { "fr": "Note de coupe" },
            "data_type": "text",
            "is_filterable_in_search": true
        })),
        None,
    )
    .await;
    assert_eq!(text_filter.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn live_listing_contract_filters_cache_and_etag(owner: PgPool) {
    let live = Arc::new(MeilisearchEngine::new(meili_config()).with_wait_for_tasks(true));
    if !live.is_healthy().await {
        assert!(
            std::env::var("CI").is_err(),
            "CI: no reachable Meilisearch CE daemon"
        );
        eprintln!("SKIPPING P1.4f live HTTP contract: no reachable Meilisearch CE daemon");
        return;
    }
    let env = env(&owner, live.clone()).await;
    let app = &env.app;
    reindex_store(&env.pool, live.as_ref(), env.store_id, &env.store_code)
        .await
        .expect("reindex");

    let category = format!("/api/store/v1/categories/{}/products", env.pulls_id);
    let filtered = get(
        app,
        &format!("{category}?f.color=noir,gris-granit&f.size=m&page_size=24"),
    )
    .await;
    assert_eq!(filtered.status, StatusCode::OK, "{}", filtered.body);
    filtered.assert_public("60");
    assert_eq!(filtered.body["total"], json!(2));
    assert_eq!(filtered.body["facets_unavailable"], json!(false));
    assert_eq!(filtered.body["page_size"], json!(24));
    let applied: Vec<&str> = filtered.body["applied"]
        .as_array()
        .expect("applied")
        .iter()
        .filter_map(|a| a["value"].as_str())
        .collect();
    assert_eq!(applied.len(), 3);
    let price = filtered.body["facets"]
        .as_array()
        .expect("facets")
        .iter()
        .find(|f| f["kind"] == json!("price"))
        .expect("price facet");
    assert!(
        price["price"]["min_display"]
            .as_str()
            .expect("display")
            .contains('€')
    );
    assert!(price["price"]["min_minor"].is_i64());

    // ETag revalidation.
    let etag = filtered.header(header::ETAG).to_owned();
    let not_modified = send(
        app,
        Method::GET,
        &format!("{category}?f.color=noir,gris-granit&f.size=m&page_size=24"),
        None,
        false,
        None,
        Some(&etag),
    )
    .await;
    assert_eq!(not_modified.status, StatusCode::NOT_MODIFIED);
    assert_eq!(
        not_modified.header(header::CACHE_CONTROL),
        "public, max-age=60"
    );

    // Same filters in another order: same representation.
    let reordered = get(
        app,
        &format!("{category}?page_size=24&f.size=m&f.color=gris-granit&f.color=noir"),
    )
    .await;
    assert_eq!(reordered.header(header::ETAG), etag);

    let priced = get(app, &format!("{category}?price=5900-6900&in_stock=true")).await;
    assert_eq!(priced.status, StatusCode::OK);
    assert_eq!(priced.body["total"], json!(2));

    let search = get(app, "/api/store/v1/search?q=pull&sort=price_asc&page=1").await;
    assert_eq!(search.status, StatusCode::OK);
    search.assert_public("60");
    assert_eq!(search.body["kind"], json!("search"));
    assert_eq!(search.body["query"], json!("pull"));
    assert_eq!(search.body["hits"], json!([]));
    assert!(search.body["items"].as_array().expect("items").len() >= 4);
    assert!(
        search.body["facets"]
            .as_array()
            .expect("facets")
            .iter()
            .any(|f| f["kind"] == json!("category"))
    );
    assert!(
        search.body["sorts"]
            .as_array()
            .expect("sorts")
            .iter()
            .any(|s| s["code"] == json!("relevance"))
    );
    let in_category = get(
        app,
        &format!("/api/store/v1/search?q=pull&category={}", env.pulls_id),
    )
    .await;
    assert_eq!(in_category.body["total"], json!(4));
    let ignored = get(app, &format!("{category}?f.color=inconnue&utm_source=x")).await;
    assert_eq!(ignored.status, StatusCode::OK);
    assert_eq!(ignored.body["applied"], json!([]));
    assert_eq!(ignored.body["total"], json!(5));
    let past = get(app, &format!("{category}?page=9")).await;
    assert_eq!(past.status, StatusCode::NOT_FOUND);

    // Instant header search keeps its contract.
    let instant = get(app, "/api/store/v1/search?q=pull&limit=8").await;
    assert_eq!(instant.status, StatusCode::OK);
    assert!(!instant.body["hits"].as_array().expect("hits").is_empty());
    assert_eq!(instant.body["items"], json!([]));
    let refused_filters = get(
        app,
        "/api/store/v1/search?q=pull&f.color=noir&f.size=m&limit=8",
    )
    .await;
    assert_eq!(refused_filters.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused_filters.body["type"],
        json!("urn:gelyan:error:invalid_listing_query")
    );

    let base_url = meili_config().base_url;
    let mut req = reqwest::Client::new().delete(format!(
        "{}/indexes/gelyan_products_{}",
        base_url.trim_end_matches('/'),
        env.store_code
    ));
    if let Some(key) = meili_config().api_key {
        req = req.bearer_auth(key);
    }
    let _ = req.send().await;
}
