//! Sprint P1.4g — HTTP contracts for the legal CMS, terms publication, seller information,
//! contact form, Admin messages and storefront robots/sitemap files.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use gelyan_api::dto::MediatorDto;
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::contact::ContactTokenKey;
use gelyan_core::mail::{ContractDocumentKind, register_contract_document};
use gelyan_core::sitemap::build_and_store_sitemap;
use gelyan_core::terms::{
    MediatorBlock, adopt_legacy_terms_for_selling_stores, append_mediator_block,
    validate_admin_terms_for_selling_stores,
};
use gelyan_core::{
    ConfigService, CreateAdminInput, MasterKey, create_admin_user, install_test_catalog,
};
use gelyan_ext::{GelyanBuilder, MediaStorage};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::GelyanError;
use serde_json::{Value, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

mod shipping_fixture;
use shipping_fixture::TestShipping;

const ADMIN_PASSWORD: &str = "P14GAdmin!2026";
const ORIGIN: &str = "http://localhost:4200";

#[derive(Default)]
struct MemoryStorage {
    files: Mutex<HashMap<String, Vec<u8>>>,
}

#[async_trait::async_trait]
impl MediaStorage for MemoryStorage {
    async fn put(&self, key: &str, bytes: Vec<u8>, _mime: &str) -> Result<(), GelyanError> {
        self.files
            .lock()
            .expect("lock")
            .insert(key.to_owned(), bytes);
        Ok(())
    }
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        Ok(self.files.lock().expect("lock").get(key).cloned())
    }
    async fn delete(&self, key: &str) -> Result<(), GelyanError> {
        self.files.lock().expect("lock").remove(key);
        Ok(())
    }
}

#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

impl Write for CapturedLogs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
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
        String::from_utf8_lossy(&self.0.lock().expect("lock")).into_owned()
    }
}

struct Env {
    app: axum::Router,
    pool: PgPool,
    store_id: Uuid,
    store_code: String,
    base_url: String,
    product_id: Uuid,
    contact_key: ContactTokenKey,
    storage: Arc<MemoryStorage>,
}

async fn build_env(
    owner: &PgPool,
    terms_version: Option<&str>,
    terms_admin_managed: bool,
    demo_mode: bool,
    terms_checkout_closed: bool,
) -> Env {
    let report = install_test_catalog(owner).await.expect("demo");
    let store_code = format!("p14g_http_{}", Uuid::now_v7().simple());
    sqlx::query("UPDATE stores SET code = $2 WHERE id = $1")
        .bind(report.baseline.store_id)
        .bind(&store_code)
        .execute(owner)
        .await
        .expect("store code");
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
        ("p14g-admin@gelyan.local", "admin"),
        ("p14g-ops@gelyan.local", "operator"),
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
    let storage = Arc::new(MemoryStorage::default());
    let registry = Arc::new(
        GelyanBuilder::new()
            .with_media_storage(storage.clone())
            .register_payment_provider(Arc::new(BankTransferProvider::demo()))
            .register_shipping_carrier(Arc::new(TestShipping))
            .build()
            .expect("registry"),
    );
    let config_service = Arc::new(
        ConfigService::new_with_metadata(
            pool.clone(),
            MasterKey::generate(),
            gelyan_core::core_config_sections_with_metadata(),
        )
        .expect("config"),
    );
    let contact_key = config_service.contact_token_key();
    let state = AppState::new(
        pool.clone(),
        registry,
        config_service,
        AppStateConfig {
            demo_mode,
            terms_version: terms_version.map(str::to_owned),
            terms_admin_managed,
            terms_checkout_closed,
            mediator: Some(MediatorDto {
                name: "Médiateur Exemple".to_owned(),
                contact: "1 rue Exemple, 75001 Paris".to_owned(),
                website: "https://mediateur.example.org".to_owned(),
            }),
            ..AppStateConfig::default()
        },
    );
    let base_url: String = sqlx::query_scalar("SELECT base_url FROM stores WHERE id = $1")
        .bind(report.baseline.store_id)
        .fetch_one(&pool)
        .await
        .expect("base_url");
    Env {
        app: build_app_router(state, &[], None),
        pool,
        store_id: report.baseline.store_id,
        store_code,
        base_url,
        product_id: report.demo_product_id,
        contact_key,
        storage,
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
    raw: Vec<u8>,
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
            .expect("cookie")
            .to_owned()
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the HTTP test helper mirrors one request with optional cookie, CSRF, origin, body and headers"
)]
async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    csrf: bool,
    origin: Option<&str>,
    body: Option<Value>,
    extra_headers: &[(&str, &str)],
) -> Reply {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if csrf {
        builder = builder.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    }
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
    .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let raw = to_bytes(response.into_body(), 8 << 20)
        .await
        .expect("bytes")
        .to_vec();
    let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    Reply {
        status,
        headers,
        body,
        raw,
    }
}

async fn get(app: &axum::Router, uri: &str) -> Reply {
    send(app, Method::GET, uri, None, false, None, None, &[]).await
}

async fn cart_for_product(app: &axum::Router, product_id: Uuid) -> String {
    cart_for_product_in_store(app, product_id, None).await
}

async fn cart_for_product_in_store(
    app: &axum::Router,
    product_id: Uuid,
    store_code: Option<&str>,
) -> String {
    let mut item = json!({ "product_id": product_id, "qty": "1" });
    if let Some(store_code) = store_code {
        item["store_code"] = json!(store_code);
    }
    let added = send(
        app,
        Method::POST,
        "/api/store/v1/cart/items",
        None,
        false,
        None,
        Some(item),
        &[],
    )
    .await;
    assert_eq!(
        added.status,
        StatusCode::OK,
        "add cart item: {}",
        added.body
    );
    let token = added.body["cart_token"]
        .as_str()
        .expect("cart token")
        .to_owned();
    let destination = send(
        app,
        Method::PATCH,
        "/api/store/v1/cart/destination",
        None,
        false,
        None,
        Some(json!({ "country_code": "FR", "postcode": "75001" })),
        &[("X-Cart-Token", token.as_str())],
    )
    .await;
    assert_eq!(
        destination.status,
        StatusCode::OK,
        "cart destination: {}",
        destination.body
    );
    token
}

async fn place_test_order(app: &axum::Router, token: &str, terms_version: &str) -> Reply {
    let cart = send(
        app,
        Method::GET,
        "/api/store/v1/cart",
        None,
        false,
        None,
        None,
        &[("X-Cart-Token", token)],
    )
    .await;
    assert_eq!(cart.status, StatusCode::OK, "cart: {}", cart.body);
    let expected_grand_total = cart.body["cart"]["grand_total"].clone();
    send(
        app,
        Method::POST,
        "/api/store/v1/checkout/place-order",
        None,
        false,
        None,
        Some(json!({
            "customer_email": "lea-order@example.invalid",
            "customer_first_name": "Léa",
            "customer_last_name": "Martin",
            "billing_address": {
                "first_name": "Léa", "last_name": "Martin",
                "street_line1": "10 rue de Rivoli", "city": "Paris",
                "postcode": "75001", "country_code": "FR"
            },
            "shipping_address": {
                "first_name": "Léa", "last_name": "Martin",
                "street_line1": "10 rue de Rivoli", "city": "Paris",
                "postcode": "75001", "country_code": "FR"
            },
            "shipping_carrier_code": "test_shipping",
            "shipping_method_code": "standard",
            "payment_provider_code": "bank_transfer",
            "terms_accepted": true,
            "terms_version": terms_version,
            "expected_grand_total": expected_grand_total
        })),
        &[("X-Cart-Token", token)],
    )
    .await
}

async fn admin_login(app: &axum::Router, email: &str) -> String {
    let reply = send(
        app,
        Method::POST,
        "/api/admin/v1/auth/login",
        None,
        true,
        None,
        Some(json!({ "email": email, "password": ADMIN_PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    reply.session_cookie()
}

fn seller_body(store_id: Uuid) -> Value {
    json!({
        "store_id": store_id,
        "legal_name": "Atelier Nord SAS",
        "legal_form": "SAS",
        "share_capital_display": "10 000 €",
        "siren": "123456789",
        "siret": "12345678900011",
        "vat_number": "FR12123456789",
        "registration": "RCS Paris 123 456 789",
        "public_phone": "01 02 03 04 05",
        "publication_director": "Léa Martin",
        "hosting_provider": "Hébergeur",
        "hosting_address": "1 rue Exemple, Paris",
        "hosting_phone": "01 02 03 04 06",
        "dpo_contact": "dpo@atelier-nord.fr",
        "privacy_recipients": "Paiement et livraison",
        "privacy_transfers": "Aucun transfert hors EEE",
        "contact_email": "contact@atelier-nord.fr",
        "street_line1": "1 rue Exemple",
        "street_line2": null,
        "postcode": "75001",
        "city": "Paris",
        "country_code": "FR"
    })
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn cms_pages_resolve_in_ssr_api_free_page_publish_and_slug_redirect(owner: PgPool) {
    let env = build_env(&owner, Some("dep-v1"), false, false, false).await;
    let app = &env.app;
    let system = get(app, "/api/store/v1/resolve?path=legal/mentions-legales").await;
    assert_eq!(system.status, StatusCode::OK);
    assert_eq!(system.body["kind"], json!("cms_page"));
    assert_eq!(system.body["cms_page"]["page_key"], json!("legal_notice"));
    assert_eq!(system.body["cms_page"]["title"], json!("Mentions légales"));
    assert_eq!(system.header(header::CACHE_CONTROL), "public, max-age=60");
    assert!(system.headers.get(header::SET_COOKIE).is_none());

    let boot = get(app, "/api/store/v1/bootstrap").await;
    assert_eq!(boot.status, StatusCode::OK);
    assert_eq!(boot.body["contact_retention_handled_days"], json!(365));
    assert_eq!(boot.body["contact_retention_unhandled_days"], json!(548));
    assert_eq!(boot.body["enabled_relay_carriers"], json!([]));
    assert_eq!(boot.body["shipping_methods"], json!([]));
    assert_eq!(boot.body["terms_version"], json!("dep-v1"));

    let admin = admin_login(app, "p14g-admin@gelyan.local").await;
    let missing = send(
        app,
        Method::POST,
        "/api/admin/v1/cms/pages",
        None,
        true,
        None,
        Some(json!({
            "store_id": env.store_id,
            "slug": "notre-histoire",
            "title": "Notre histoire",
            "body_html": "<p>Bonjour</p><script>alert(1)</script><iframe src=\"https://evil.example\"></iframe>"
        })),
        &[],
    )
    .await;
    assert_eq!(missing.status, StatusCode::UNAUTHORIZED, "missing session");
    assert_eq!(missing.code(), "unauthorized");

    let ops = admin_login(app, "p14g-ops@gelyan.local").await;
    let forbidden = send(
        app,
        Method::POST,
        "/api/admin/v1/cms/pages",
        Some(&ops),
        true,
        None,
        Some(json!({
            "store_id": env.store_id,
            "slug": "notre-histoire",
            "title": "Notre histoire",
            "body_html": "<p>Bonjour</p>"
        })),
        &[],
    )
    .await;
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
    assert_eq!(forbidden.code(), "insufficient_role");

    let created = send(
        app,
        Method::POST,
        "/api/admin/v1/cms/pages",
        Some(&admin),
        true,
        None,
        Some(json!({
            "store_id": env.store_id,
            "slug": "notre-histoire",
            "title": "Notre histoire",
            "body_html": "<p>Bonjour</p><script>alert(1)</script><iframe src=\"https://evil.example\"></iframe>"
        })),
        &[],
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let page_id = created.body["summary"]["id"].as_str().expect("page id");
    let version_id = created.body["versions"][0]["id"]
        .as_str()
        .expect("version id");
    let body_html = created.body["versions"][0]["body_html"]
        .as_str()
        .expect("html");
    assert!(!body_html.contains("<script") && !body_html.contains("<iframe"));
    let draft_resolve = get(app, "/api/store/v1/resolve?path=notre-histoire").await;
    assert_eq!(draft_resolve.status, StatusCode::NOT_FOUND);

    let published = send(
        app,
        Method::POST,
        &format!("/api/admin/v1/cms/pages/{page_id}/versions/{version_id}/publish"),
        Some(&admin),
        true,
        None,
        Some(json!({ "expected_current_version_id": null })),
        &[],
    )
    .await;
    assert_eq!(published.status, StatusCode::OK);
    let resolve = get(app, "/api/store/v1/resolve?path=notre-histoire").await;
    assert_eq!(resolve.status, StatusCode::OK);
    assert_eq!(resolve.body["kind"], json!("cms_page"));
    assert_eq!(resolve.body["cms_page"]["title"], json!("Notre histoire"));
    assert_eq!(
        resolve.body["cms_page"]["body_html"],
        json!("<p>Bonjour</p>")
    );

    let moved = send(
        app,
        Method::PATCH,
        &format!("/api/admin/v1/cms/pages/{page_id}"),
        Some(&admin),
        true,
        None,
        Some(json!({ "slug": "notre-marque", "noindex": true })),
        &[],
    )
    .await;
    assert_eq!(moved.status, StatusCode::OK);
    let old = get(app, "/api/store/v1/resolve?path=notre-histoire").await;
    assert_eq!(old.status, StatusCode::OK);
    assert_eq!(old.body["kind"], json!("redirect"));
    assert_eq!(old.body["http_status"], json!(301));
    assert_eq!(old.body["redirect_to"], json!("notre-marque"));
    assert_eq!(old.body["redirect_target_type"], json!("cms_page"));
    let new = get(app, "/api/store/v1/resolve?path=notre-marque").await;
    assert_eq!(new.body["cms_page"]["noindex"], json!(true));
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn admin_terms_publication_switches_bootstrap_and_checkout_terms_version(owner: PgPool) {
    let env = build_env(&owner, None, true, false, false).await;
    let app = &env.app;
    assert_eq!(
        get(app, "/api/store/v1/bootstrap").await.body["terms_version"],
        Value::Null
    );
    assert_eq!(
        get(app, "/api/store/v1/terms").await.status,
        StatusCode::NOT_FOUND
    );

    let admin = admin_login(app, "p14g-admin@gelyan.local").await;
    let ops = admin_login(app, "p14g-ops@gelyan.local").await;
    let ops_publish = send(
        app,
        Method::POST,
        "/api/admin/v1/terms/publications",
        Some(&ops),
        true,
        None,
        Some(json!({ "store_id": env.store_id, "version": "v1", "text": "Texte v1" })),
        &[],
    )
    .await;
    assert_eq!(ops_publish.status, StatusCode::FORBIDDEN);

    let first = send(
        app,
        Method::POST,
        "/api/admin/v1/terms/publications",
        Some(&admin),
        true,
        None,
        Some(json!({ "store_id": env.store_id, "version": "v1", "text": "Texte v1" })),
        &[],
    )
    .await;
    assert_eq!(first.status, StatusCode::CREATED);
    let published_bootstrap = get(app, "/api/store/v1/bootstrap").await;
    assert_eq!(published_bootstrap.body["terms_version"], json!("v1"));
    assert_eq!(
        published_bootstrap.header(header::CACHE_CONTROL),
        "no-cache",
        "the response carrying the terms version must be revalidated"
    );
    let terms = get(app, "/api/store/v1/terms").await;
    assert_eq!(terms.header(header::CACHE_CONTROL), "no-cache");
    assert_eq!(terms.body["version"], json!("v1"));
    assert!(
        terms.body["text"]
            .as_str()
            .expect("text")
            .contains("Texte v1")
    );
    assert!(
        terms.body["text"]
            .as_str()
            .expect("text")
            .contains("Médiation de la consommation")
    );

    let admin_read = send(
        app,
        Method::GET,
        &format!("/api/admin/v1/terms?store_id={}", env.store_id),
        Some(&admin),
        false,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(admin_read.status, StatusCode::OK);
    assert_eq!(admin_read.body["version"], json!("v1"));
    assert_eq!(admin_read.body["text"], json!("Texte v1"));
    assert_eq!(admin_read.body["read_only"], json!(false));
    assert_eq!(admin_read.body["managed_by_deployment"], json!(false));

    let second = send(
        app,
        Method::POST,
        "/api/admin/v1/terms/publications",
        Some(&admin),
        true,
        None,
        Some(json!({ "store_id": env.store_id, "version": "v2", "text": "Texte v2" })),
        &[],
    )
    .await;
    assert_eq!(second.status, StatusCode::CREATED);
    assert_eq!(
        get(app, "/api/store/v1/bootstrap").await.body["terms_version"],
        json!("v2")
    );
    let mismatch = send(
        app,
        Method::POST,
        "/api/store/v1/checkout/place-order",
        None,
        false,
        None,
        Some(json!({
            "customer_email": "lea@example.invalid",
            "customer_first_name": "Léa",
            "customer_last_name": "Martin",
            "billing_address": {"first_name":"Léa","last_name":"Martin","street_line1":"1 rue Exemple","city":"Paris","postcode":"75001","country_code":"FR"},
            "payment_provider_code": "bank_transfer",
            "terms_accepted": true,
            "terms_version": "v1",
            "expected_grand_total": {"amount":"1.00","currency":"EUR"}
        })),
        &[("X-Cart-Token", "a")],
    )
    .await;
    assert_eq!(mismatch.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(mismatch.code(), "terms_version_mismatch");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn valid_orders_keep_each_terms_version_across_publication(owner: PgPool) {
    let env = build_env(&owner, None, true, false, false).await;
    let app = &env.app;
    let admin = admin_login(app, "p14g-admin@gelyan.local").await;
    let first = send(
        app,
        Method::POST,
        "/api/admin/v1/terms/publications",
        Some(&admin),
        true,
        None,
        Some(json!({ "store_id": env.store_id, "version": "v1", "text": "Texte v1" })),
        &[],
    )
    .await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);

    let token_v1 = cart_for_product(app, env.product_id).await;
    let order_v1 = place_test_order(app, &token_v1, "v1").await;
    assert_eq!(
        order_v1.status,
        StatusCode::CREATED,
        "valid order under v1: {}",
        order_v1.body
    );

    let second = send(
        app,
        Method::POST,
        "/api/admin/v1/terms/publications",
        Some(&admin),
        true,
        None,
        Some(json!({ "store_id": env.store_id, "version": "v2", "text": "Texte v2" })),
        &[],
    )
    .await;
    assert_eq!(second.status, StatusCode::CREATED, "{}", second.body);
    assert_eq!(
        get(app, "/api/store/v1/bootstrap").await.body["terms_version"],
        json!("v2")
    );

    let token_v2 = cart_for_product(app, env.product_id).await;
    let order_v2 = place_test_order(app, &token_v2, "v2").await;
    assert_eq!(
        order_v2.status,
        StatusCode::CREATED,
        "valid order under v2: {}",
        order_v2.body
    );

    let orders: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT terms_version, contract_snapshot->'contract_documents'->'terms'->>'version'
         FROM orders ORDER BY created_at, id",
    )
    .fetch_all(&env.pool)
    .await
    .expect("orders");
    assert_eq!(
        orders,
        vec![
            ("v1".to_owned(), Some("v1".to_owned())),
            ("v2".to_owned(), Some("v2".to_owned())),
        ],
        "both valid orders keep the version they accepted"
    );
    let confirmations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM email_outbox WHERE template_id = 'order_confirmation'",
    )
    .fetch_one(&env.pool)
    .await
    .expect("confirmation intents");
    assert_eq!(confirmations, 2);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn terms_text_version_and_checkout_follow_the_selected_selling_store(owner: PgPool) {
    let env = build_env(&owner, None, true, false, false).await;
    let app = &env.app;
    let admin = admin_login(app, "p14g-admin@gelyan.local").await;
    let second_code = "p14g_second_terms";
    let second_store: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, locale, base_url, is_default, is_active)
         SELECT channel_id, $2, name, locale, base_url, FALSE, TRUE
         FROM stores WHERE id = $1
         RETURNING id",
    )
    .bind(env.store_id)
    .bind(second_code)
    .fetch_one(&owner)
    .await
    .expect("second selling store");

    for (store_id, version, text) in [
        (env.store_id, "alpha-v1", "Texte alpha"),
        (second_store, "beta-v1", "Texte beta"),
    ] {
        let published = send(
            app,
            Method::POST,
            "/api/admin/v1/terms/publications",
            Some(&admin),
            true,
            None,
            Some(json!({ "store_id": store_id, "version": version, "text": text })),
            &[],
        )
        .await;
        assert_eq!(
            published.status,
            StatusCode::CREATED,
            "publish {version}: {}",
            published.body
        );
    }

    let default_bootstrap = get(app, "/api/store/v1/bootstrap").await;
    assert_eq!(default_bootstrap.body["store_code"], json!(env.store_code));
    assert_eq!(default_bootstrap.body["terms_version"], json!("alpha-v1"));
    let default_terms = get(app, "/api/store/v1/terms").await;
    assert_eq!(default_terms.body["version"], json!("alpha-v1"));
    assert!(
        default_terms.body["text"]
            .as_str()
            .expect("default text")
            .contains("Texte alpha")
    );

    let beta_bootstrap = get(app, &format!("/api/store/v1/bootstrap?store={second_code}")).await;
    assert_eq!(beta_bootstrap.body["store_code"], json!(second_code));
    assert_eq!(beta_bootstrap.body["terms_version"], json!("beta-v1"));
    let beta_terms = get(app, &format!("/api/store/v1/terms?store={second_code}")).await;
    assert_eq!(beta_terms.status, StatusCode::OK);
    assert_eq!(beta_terms.body["version"], json!("beta-v1"));
    assert!(
        beta_terms.body["text"]
            .as_str()
            .expect("beta text")
            .contains("Texte beta")
    );
    let unknown_terms = get(app, "/api/store/v1/terms?store=unknown-selling-store").await;
    assert_eq!(unknown_terms.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown_terms.body["instance"], json!("/api/store/v1/terms"));

    let beta_cart = cart_for_product_in_store(app, env.product_id, Some(second_code)).await;
    let beta_order = place_test_order(app, &beta_cart, "beta-v1").await;
    assert_eq!(
        beta_order.status,
        StatusCode::CREATED,
        "valid order on the second selling store: {}",
        beta_order.body
    );
    let stored: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT terms_version, store_id FROM orders WHERE terms_version = 'beta-v1'",
    )
    .fetch_all(&env.pool)
    .await
    .expect("beta order");
    assert_eq!(
        stored,
        vec![("beta-v1".to_owned(), second_store)],
        "the order keeps the version and store selected at consultation"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn concurrent_admin_publication_wins_over_legacy_adoption(owner: PgPool) {
    let env = build_env(&owner, None, true, false, false).await;
    let app = &env.app;
    let admin = admin_login(app, "p14g-admin@gelyan.local").await;
    let block = MediatorBlock {
        name: "Médiateur Exemple".to_owned(),
        contact: "1 rue Exemple, 75001 Paris".to_owned(),
        website: "https://mediateur.example.org".to_owned(),
    };
    let legacy_source = "Texte marchand historique";
    let legacy_frozen =
        append_mediator_block(legacy_source, &block.name, &block.contact, &block.website);
    register_contract_document(
        &env.pool,
        ContractDocumentKind::Terms,
        "merchant-legacy",
        &legacy_frozen,
    )
    .await
    .expect("legacy document");

    // Hold the adoption's insert at the trigger, then publish from another connection.
    sqlx::raw_sql(
        "CREATE FUNCTION pause_p14g_legacy() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF NEW.contract_document_id =
              (SELECT id FROM contract_documents WHERE version = 'merchant-legacy') THEN
             PERFORM pg_advisory_xact_lock(7407);
           END IF;
           RETURN NEW;
         END;
         $$;
         CREATE TRIGGER pause_p14g_legacy_trigger BEFORE INSERT ON store_terms_current
         FOR EACH ROW EXECUTE FUNCTION pause_p14g_legacy();",
    )
    .execute(&owner)
    .await
    .expect("barrier trigger");
    let mut gate = owner.begin().await.expect("gate transaction");
    sqlx::query("SELECT pg_advisory_xact_lock(7407)")
        .execute(&mut *gate)
        .await
        .expect("hold gate");

    let pool = env.pool.clone();
    let adoption_block = block.clone();
    let adoption =
        tokio::spawn(
            async move { adopt_legacy_terms_for_selling_stores(&pool, &adoption_block).await },
        );
    let mut waiting = false;
    for _ in 0..200 {
        waiting = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM pg_locks
                 WHERE locktype = 'advisory' AND objid = 7407 AND NOT granted
             )",
        )
        .fetch_one(&owner)
        .await
        .expect("lock probe");
        if waiting {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(waiting, "adoption did not wait on the legacy insert");

    let published = send(
        app,
        Method::POST,
        "/api/admin/v1/terms/publications",
        Some(&admin),
        true,
        None,
        Some(json!({
            "store_id": env.store_id,
            "version": "new-admin",
            "text": "Texte nouveau"
        })),
        &[],
    )
    .await;
    assert_eq!(
        published.status,
        StatusCode::CREATED,
        "concurrent Admin publication: {}",
        published.body
    );
    gate.commit().await.expect("release gate");
    let adopted = adoption
        .await
        .expect("join adoption")
        .expect("adoption result");
    assert_eq!(
        adopted, 0,
        "adoption must not overwrite the concurrent Admin binding"
    );

    let bound: String = sqlx::query_scalar(
        "SELECT cd.version
         FROM store_terms_current st
         JOIN contract_documents cd ON cd.id = st.contract_document_id
         WHERE st.store_id = $1",
    )
    .bind(env.store_id)
    .fetch_one(&env.pool)
    .await
    .expect("active binding");
    assert_eq!(bound, "new-admin");
    let cms: String = sqlx::query_scalar(
        "SELECT cd.version
         FROM cms_pages p
         JOIN cms_page_versions v ON v.id = p.current_version_id
         JOIN contract_documents cd ON cd.id = v.contract_document_id
         WHERE p.store_id = $1 AND p.page_key = 'terms_of_sale'",
    )
    .bind(env.store_id)
    .fetch_one(&env.pool)
    .await
    .expect("CMS terms version");
    assert_eq!(cms, "new-admin");
    assert_eq!(
        get(app, "/api/store/v1/bootstrap").await.body["terms_version"],
        json!("new-admin")
    );
    let terms = get(app, "/api/store/v1/terms").await;
    assert_eq!(terms.body["version"], json!("new-admin"));
    assert!(
        terms.body["text"]
            .as_str()
            .expect("terms text")
            .contains("Texte nouveau")
    );
    validate_admin_terms_for_selling_stores(&env.pool, &block)
        .await
        .expect("startup guard accepts the concurrent Admin document");
    let token = cart_for_product(app, env.product_id).await;
    let order = place_test_order(app, &token, "new-admin").await;
    assert_eq!(
        order.status,
        StatusCode::CREATED,
        "checkout uses the surviving Admin version: {}",
        order.body
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn deployment_managed_terms_are_read_only_and_admin_publish_is_refused(owner: PgPool) {
    let env = build_env(&owner, Some("dep-v1"), false, false, false).await;
    let app = &env.app;
    let admin = admin_login(app, "p14g-admin@gelyan.local").await;
    let read = send(
        app,
        Method::GET,
        &format!("/api/admin/v1/terms?store_id={}", env.store_id),
        Some(&admin),
        false,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(read.body["version"], json!("dep-v1"));
    assert_eq!(read.body["read_only"], json!(true));
    assert_eq!(read.body["managed_by_deployment"], json!(true));
    let refused = send(
        app,
        Method::POST,
        "/api/admin/v1/terms/publications",
        Some(&admin),
        true,
        None,
        Some(json!({ "store_id": env.store_id, "version": "v2", "text": "Texte" })),
        &[],
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(refused.code(), "terms_managed_by_deployment");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn preproduction_closes_checkout_but_keeps_deployment_terms_priority(owner: PgPool) {
    let env = build_env(&owner, Some("dep-v1"), false, false, true).await;
    let app = &env.app;
    assert_eq!(
        get(app, "/api/store/v1/bootstrap").await.body["terms_version"],
        Value::Null,
        "pre-production closes checkout even when deployment terms are configured"
    );
    assert_eq!(
        get(app, "/api/store/v1/terms").await.status,
        StatusCode::NOT_FOUND
    );
    let admin = admin_login(app, "p14g-admin@gelyan.local").await;
    let read = send(
        app,
        Method::GET,
        &format!("/api/admin/v1/terms?store_id={}", env.store_id),
        Some(&admin),
        false,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(read.body["version"], json!("dep-v1"));
    assert_eq!(read.body["read_only"], json!(true));
    let refused = send(
        app,
        Method::POST,
        "/api/admin/v1/terms/publications",
        Some(&admin),
        true,
        None,
        Some(json!({ "store_id": env.store_id, "version": "v2", "text": "Texte" })),
        &[],
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(refused.code(), "terms_managed_by_deployment");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn contact_form_token_honeypot_limits_reply_to_and_admin_masking(owner: PgPool) {
    let env = build_env(&owner, Some("dep-v1"), false, false, false).await;
    let app = &env.app;
    sqlx::query("UPDATE legal_entities SET contact_email = 'contact@atelier-nord.fr' WHERE id = (SELECT legal_entity_id FROM channels c JOIN stores s ON s.channel_id=c.id WHERE s.id=$1)")
        .bind(env.store_id)
        .execute(&owner)
        .await
        .expect("merchant contact");
    let missing_token = get(app, "/api/store/v1/contact-form-token?store=does-not-exist").await;
    assert_eq!(missing_token.status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing_token.body["instance"],
        json!("/api/store/v1/contact-form-token")
    );
    let token_reply = get(app, "/api/store/v1/contact-form-token").await;
    assert_eq!(token_reply.status, StatusCode::OK);
    assert_eq!(token_reply.header(header::CACHE_CONTROL), "no-store");
    assert_eq!(token_reply.body["min_fill_seconds"], json!(3));
    assert!(
        env.contact_key
            .age_seconds(
                token_reply.body["token"].as_str().expect("token"),
                env.store_id,
                OffsetDateTime::now_utc()
            )
            .is_some()
    );

    let valid_token = env.contact_key.issue(
        env.store_id,
        OffsetDateTime::now_utc() - time::Duration::seconds(5),
    );
    let missing_post = send(
        app,
        Method::POST,
        "/api/store/v1/contact-messages",
        None,
        false,
        Some(ORIGIN),
        Some(json!({
            "name": "Léa",
            "email": "lea@example.invalid",
            "subject": "product",
            "message": "Bonjour",
            "store": "does-not-exist",
            "form_token": valid_token
        })),
        &[],
    )
    .await;
    assert_eq!(missing_post.status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing_post.body["instance"],
        json!("/api/store/v1/contact-messages")
    );
    let fresh_token = env
        .contact_key
        .issue(env.store_id, OffsetDateTime::now_utc());

    let no_origin = send(
        app,
        Method::POST,
        "/api/store/v1/contact-messages",
        None,
        false,
        None,
        Some(json!({"name":"Léa","email":"lea@example.invalid","subject":"product","message":"Bonjour","form_token":valid_token})),
        &[],
    )
    .await;
    assert_eq!(no_origin.status, StatusCode::FORBIDDEN);
    assert_eq!(no_origin.code(), "origin_not_allowed");

    let honeypot = send(
        app,
        Method::POST,
        "/api/store/v1/contact-messages",
        None,
        false,
        Some(ORIGIN),
        Some(json!({"name":"Bot","email":"bot@example.invalid","subject":"other","message":"Spam","website":"http://spam.example","form_token":null})),
        &[],
    )
    .await;
    assert_eq!(honeypot.status, StatusCode::ACCEPTED);
    let stored: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM contact_messages WHERE store_id = $1")
            .bind(env.store_id)
            .fetch_one(&env.pool)
            .await
            .expect("count");
    assert_eq!(stored, 0, "honeypot stores nothing");

    let too_fast = send(
        app,
        Method::POST,
        "/api/store/v1/contact-messages",
        None,
        false,
        Some(ORIGIN),
        Some(json!({"name":"Léa","email":"lea@example.invalid","subject":"product","message":"Bonjour","form_token":fresh_token})),
        &[],
    )
    .await;
    assert_eq!(too_fast.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(too_fast.code(), "contact_form_too_fast");

    let injection = send(
        app,
        Method::POST,
        "/api/store/v1/contact-messages",
        None,
        false,
        Some(ORIGIN),
        Some(json!({"name":"Léa","email":"lea@example.invalid\r\nBcc: x@example.invalid","subject":"product","message":"Bonjour","form_token":valid_token})),
        &[],
    )
    .await;
    assert_eq!(injection.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(injection.code(), "invalid_contact_message");

    for i in 0..5 {
        let accepted = send(
            app,
            Method::POST,
            "/api/store/v1/contact-messages",
            None,
            false,
            Some(ORIGIN),
            Some(json!({
                "name": format!("Léa {i}"),
                "email": format!("lea{i}@example.invalid"),
                "subject": "product",
                "order_reference": "K-1048",
                "message": "Bonjour, une question.",
                "form_token": valid_token
            })),
            &[],
        )
        .await;
        assert_eq!(
            accepted.status,
            StatusCode::ACCEPTED,
            "{i}: {}",
            accepted.body
        );
    }
    let sixth = send(
        app,
        Method::POST,
        "/api/store/v1/contact-messages",
        None,
        false,
        Some(ORIGIN),
        Some(json!({"name":"Léa","email":"lea6@example.invalid","subject":"product","message":"Bonjour","form_token":valid_token})),
        &[],
    )
    .await;
    assert_eq!(sixth.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(sixth.code(), "too_many_requests");
    assert!(sixth.header(header::RETRY_AFTER).parse::<u64>().is_ok());

    let bot_after_limit = send(
        app,
        Method::POST,
        "/api/store/v1/contact-messages",
        None,
        false,
        Some(ORIGIN),
        Some(json!({"name":"Bot","email":"bot@example.invalid","subject":"other","message":"Spam","website":"x","form_token":null})),
        &[],
    )
    .await;
    assert_eq!(bot_after_limit.status, StatusCode::ACCEPTED);

    let admin = admin_login(app, "p14g-admin@gelyan.local").await;
    let ops = admin_login(app, "p14g-ops@gelyan.local").await;
    let ops_list = send(
        app,
        Method::GET,
        &format!("/api/admin/v1/contact-messages?store_id={}", env.store_id),
        Some(&ops),
        false,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(ops_list.status, StatusCode::OK);
    assert_eq!(ops_list.body["can_see_addresses"], json!(false));
    assert_eq!(ops_list.body["messages"][0]["email_masked"], json!(true));
    assert!(
        ops_list.body["messages"][0]["email"]
            .as_str()
            .expect("email")
            .contains('•')
    );
    let admin_list = send(
        app,
        Method::GET,
        &format!("/api/admin/v1/contact-messages?store_id={}", env.store_id),
        Some(&admin),
        false,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(admin_list.status, StatusCode::OK);
    assert_eq!(admin_list.body["can_see_addresses"], json!(true));
    let message_id = admin_list.body["messages"][0]["id"].as_str().expect("id");
    let handled = send(
        app,
        Method::POST,
        &format!("/api/admin/v1/contact-messages/{message_id}/handled"),
        Some(&ops),
        true,
        None,
        Some(json!({ "store_id": env.store_id, "handled": true })),
        &[],
    )
    .await;
    assert_eq!(handled.status, StatusCode::OK);
    assert!(handled.body["handled_at"].is_string());

    let outbox_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM email_outbox WHERE template_id='contact_message' AND recipient_role='merchant_contact'",
    )
    .fetch_one(&env.pool)
    .await
    .expect("outbox");
    assert_eq!(
        outbox_count, 5,
        "one merchant intent per stored message, no ack to the shopper"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn omitted_store_selector_matches_catalog_for_contact_and_bootstrap(owner: PgPool) {
    let env = build_env(&owner, Some("dep-v1"), false, false, false).await;
    let app = &env.app;
    sqlx::query("UPDATE stores SET is_active = FALSE")
        .execute(&owner)
        .await
        .expect("deactivate existing stores");
    let first: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, locale, base_url, is_default, is_active)
         SELECT channel_id, 'p14g_z', name, locale, base_url, FALSE, TRUE
         FROM stores WHERE id = $1 RETURNING id",
    )
    .bind(env.store_id)
    .fetch_one(&owner)
    .await
    .expect("first active store");
    let second: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, locale, base_url, is_default, is_active)
         SELECT channel_id, 'p14g_a', name, locale, base_url, FALSE, TRUE
         FROM stores WHERE id = $1 RETURNING id",
    )
    .bind(env.store_id)
    .fetch_one(&owner)
    .await
    .expect("second active store");
    let bootstrap = get(app, "/api/store/v1/bootstrap").await;
    assert_eq!(bootstrap.status, StatusCode::OK, "{}", bootstrap.body);
    assert_eq!(bootstrap.body["store_code"], json!("p14g_z"));
    let token = get(app, "/api/store/v1/contact-form-token").await;
    assert_eq!(token.status, StatusCode::OK, "{}", token.body);
    let token = token.body["token"].as_str().expect("token");
    let now = OffsetDateTime::now_utc();
    assert!(
        env.contact_key.age_seconds(token, first, now).is_some(),
        "contact and catalog select the same implicit store"
    );
    assert!(
        env.contact_key.age_seconds(token, second, now).is_none(),
        "the alphabetically earlier code must not win the implicit selection"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn admin_legal_info_update_is_logged_and_dashboard_reports_the_missing_director(
    owner: PgPool,
) {
    let env = build_env(&owner, Some("dep-v1"), false, false, false).await;
    let app = &env.app;
    let admin = admin_login(app, "p14g-admin@gelyan.local").await;
    let ops = admin_login(app, "p14g-ops@gelyan.local").await;

    let logs = CapturedLogs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(logs.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let mut body = seller_body(env.store_id);
    body["publication_director"] = Value::Null;
    let refused = send(
        app,
        Method::PUT,
        "/api/admin/v1/legal-info",
        Some(&ops),
        true,
        None,
        Some(body.clone()),
        &[],
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.code(), "insufficient_role");

    let updated = send(
        app,
        Method::PUT,
        "/api/admin/v1/legal-info",
        Some(&admin),
        true,
        None,
        Some(body),
        &[],
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK);
    assert_eq!(
        updated.body["missing_fields"][0]["field"],
        json!("publication_director")
    );
    let log_text = logs.text();
    assert!(
        log_text.contains("admin updated legal entity information"),
        "{log_text}"
    );
    assert!(log_text.contains("publication_director"), "{log_text}");
    assert!(
        !log_text.contains("01 02 03 04 05") && !log_text.contains("123456789"),
        "audit log must not include seller values"
    );

    let dashboard = send(
        app,
        Method::GET,
        "/api/admin/v1/dashboard",
        Some(&admin),
        false,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(dashboard.status, StatusCode::OK);
    let alerts = dashboard.body["legal_alerts"].as_array().expect("alerts");
    assert!(alerts.iter().any(
        |alert| alert["legal_entity_name"] == json!("Atelier Nord SAS")
            && alert["missing_fields"].as_array().is_some_and(|fields| {
                fields
                    .iter()
                    .any(|f| f["field"] == json!("publication_director"))
            })
    ));
    let _ = (env.store_code, env.base_url);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn robots_and_sitemap_are_served_per_host_with_closed_file_names(owner: PgPool) {
    let env = build_env(&owner, Some("dep-v1"), false, false, false).await;
    let app = &env.app;
    sqlx::query(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('store', $1, 'core_cms', 'robots.extra_lines', '\"Disallow: /promotions\"')",
    )
    .bind(env.store_id)
    .execute(&owner)
    .await
    .expect("robots extra lines");
    let base_url = url::Url::parse(&env.base_url).expect("base url");
    let host = match base_url.port() {
        Some(port) => format!("{}:{port}", base_url.host_str().expect("host")),
        None => base_url.host_str().expect("host").to_owned(),
    };
    let robots = get(
        app,
        &format!("/api/store/v1/storefront/robots.txt?host={host}"),
    )
    .await;
    assert_eq!(robots.status, StatusCode::OK);
    let text = String::from_utf8(robots.raw.clone()).expect("text");
    assert_eq!(
        robots.header(header::CONTENT_TYPE),
        "text/plain; charset=utf-8"
    );
    for line in [
        "User-agent: *",
        "Disallow: /cart",
        "Disallow: /checkout",
        "Disallow: /order-confirmation",
        "Disallow: /compte",
        "Disallow: /suivi-commande",
        "Disallow: /confidentialite/",
        "Disallow: /recherche",
        "Disallow: /promotions",
    ] {
        assert!(
            text.lines().any(|l| l == line),
            "missing robots line {line}: {text}"
        );
    }
    assert!(text.contains(&format!(
        "Sitemap: {}/sitemap.xml",
        env.base_url.trim_end_matches('/')
    )));
    let unknown = get(
        app,
        "/api/store/v1/storefront/robots.txt?host=unknown.example.org",
    )
    .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);

    let result = build_and_store_sitemap(
        &env.pool,
        env.storage.as_ref(),
        env.store_id,
        OffsetDateTime::now_utc(),
    )
    .await
    .expect("sitemap");
    let index = get(
        app,
        &format!("/api/store/v1/storefront/sitemap-index?host={host}"),
    )
    .await;
    assert_eq!(index.status, StatusCode::OK);
    assert_eq!(
        index.header(header::CONTENT_TYPE),
        "application/xml; charset=utf-8"
    );
    assert!(
        String::from_utf8(index.raw)
            .expect("xml")
            .starts_with("<?xml")
    );
    let child = result
        .file_names
        .iter()
        .find(|name| *name != "sitemap.xml")
        .expect("child");
    let file = get(
        app,
        &format!("/api/store/v1/storefront/sitemaps/{child}?host={host}"),
    )
    .await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(
        file.header(header::CONTENT_TYPE),
        "application/xml; charset=utf-8"
    );
    let child_bytes = env
        .storage
        .get(&format!("sitemaps/{}/{}", env.store_code, child))
        .await
        .expect("child bytes")
        .expect("stored child");
    let head = send(
        app,
        Method::HEAD,
        &format!("/api/store/v1/storefront/sitemaps/{child}?host={host}"),
        None,
        false,
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(head.status, StatusCode::OK);
    assert_eq!(
        head.header(header::CONTENT_LENGTH),
        child_bytes.len().to_string()
    );
    assert!(head.raw.is_empty(), "HEAD never returns the sitemap body");
    for bad in ["sitemap.xml", "sitemap-abc-1.xml", "..%2fsecret.xml"] {
        let refused = get(
            app,
            &format!("/api/store/v1/storefront/sitemaps/{bad}?host={host}"),
        )
        .await;
        assert_eq!(refused.status, StatusCode::NOT_FOUND, "{bad}");
    }
    let unknown_sitemap = get(
        app,
        "/api/store/v1/storefront/sitemap-index?host=unknown.example.org",
    )
    .await;
    assert_eq!(unknown_sitemap.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn demo_mode_serves_disallow_all_and_no_sitemap(owner: PgPool) {
    let env = build_env(&owner, Some("demo-v2.0-fr"), false, true, false).await;
    let app = &env.app;
    let base_url = url::Url::parse(&env.base_url).expect("base url");
    let host = match base_url.port() {
        Some(port) => format!("{}:{port}", base_url.host_str().expect("host")),
        None => base_url.host_str().expect("host").to_owned(),
    };
    let robots = get(
        app,
        &format!("/api/store/v1/storefront/robots.txt?host={host}"),
    )
    .await;
    assert_eq!(robots.status, StatusCode::OK);
    assert_eq!(
        String::from_utf8(robots.raw).expect("text"),
        "User-agent: *\nDisallow: /\n"
    );
    let index = get(
        app,
        &format!("/api/store/v1/storefront/sitemap-index?host={host}"),
    )
    .await;
    assert_eq!(index.status, StatusCode::NOT_FOUND);
    let boot = get(app, "/api/store/v1/bootstrap").await;
    assert_eq!(boot.body["terms_version"], json!("demo-v2.0-fr"));
    env.storage
        .put(
            "sitemaps/default/sitemap.xml",
            b"<sitemapindex/>".to_vec(),
            "application/xml",
        )
        .await
        .expect("stored demo sitemap");
    let media = get(app, "/media/sitemaps/default/sitemap.xml").await;
    assert_eq!(media.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn contact_form_keeps_the_selected_store_and_accepts_a_maximum_unicode_message(
    owner: PgPool,
) {
    let env = build_env(&owner, Some("dep-v1"), false, false, false).await;
    let app = &env.app;

    let second_store: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, locale, base_url, is_default, is_active)
         SELECT channel_id, 'p14g_second_http', 'Second store', locale, base_url, FALSE, TRUE
         FROM stores WHERE id = $1 RETURNING id",
    )
    .bind(env.store_id)
    .fetch_one(&owner)
    .await
    .expect("second store");
    let token_response = get(
        app,
        "/api/store/v1/contact-form-token?store=p14g_second_http",
    )
    .await;
    assert_eq!(token_response.status, StatusCode::OK);
    assert!(
        env.contact_key
            .age_seconds(
                token_response.body["token"].as_str().expect("token"),
                second_store,
                OffsetDateTime::now_utc(),
            )
            .is_some(),
        "the token is bound to the selected store"
    );

    let second_token = env.contact_key.issue(
        second_store,
        OffsetDateTime::now_utc() - time::Duration::seconds(5),
    );
    let accepted = send(
        app,
        Method::POST,
        "/api/store/v1/contact-messages",
        None,
        false,
        Some(ORIGIN),
        Some(json!({
            "name": "Léa",
            "email": "lea@example.invalid",
            "subject": "product",
            "message": "Question pour la seconde boutique",
            "store": "p14g_second_http",
            "form_token": second_token
        })),
        &[],
    )
    .await;
    assert_eq!(accepted.status, StatusCode::ACCEPTED, "{}", accepted.body);
    let stored_second: i64 =
        sqlx::query_scalar("SELECT count(*) FROM contact_messages WHERE store_id = $1")
            .bind(second_store)
            .fetch_one(&owner)
            .await
            .expect("second store messages");
    assert_eq!(stored_second, 1);
    let stored_default: i64 =
        sqlx::query_scalar("SELECT count(*) FROM contact_messages WHERE store_id = $1")
            .bind(env.store_id)
            .fetch_one(&owner)
            .await
            .expect("default store messages");
    assert_eq!(stored_default, 0);

    let token = env.contact_key.issue(
        env.store_id,
        OffsetDateTime::now_utc() - time::Duration::seconds(5),
    );
    let wide = send(
        app,
        Method::POST,
        "/api/store/v1/contact-messages",
        None,
        false,
        Some(ORIGIN),
        Some(json!({
            "name": "Léa",
            "email": "wide@example.invalid",
            "subject": "other",
            "message": "😀".repeat(5000),
            "store": env.store_code,
            "form_token": token
        })),
        &[],
    )
    .await;
    assert_eq!(wide.status, StatusCode::ACCEPTED, "{}", wide.body);
    let length: i32 = sqlx::query_scalar(
        "SELECT char_length(message) FROM contact_messages WHERE store_id = $1 AND email = 'wide@example.invalid'",
    )
    .bind(env.store_id)
    .fetch_one(&owner)
    .await
    .expect("wide message length");
    assert_eq!(length, 5000);
}
