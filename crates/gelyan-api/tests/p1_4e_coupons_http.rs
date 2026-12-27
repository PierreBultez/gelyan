//! Sprint P1.4e — HTTP contract over the real Axum router on `gelyan_app`.
//!
//! Proves:
//! - Storefront `POST/DELETE /api/store/v1/cart/coupon`: apply, replace, remove, `not_applicable`
//!   retention & auto-application once conditions are met, `no-store` headers, RFC 9457;
//! - Non-enumeration: unknown, inactive, not-yet-started, wrong-group, and other-channel codes
//!   all produce identical `422 coupon_invalid` responses;
//! - `coupon_expired` (`422`) and `coupon_usage_exhausted` (`422`);
//! - Brute-force throttling: 11th failed code on same cart -> `429 too_many_attempts` + `Retry-After`,
//!   and 31st failed code from same IP across carts -> `429 too_many_attempts`;
//! - Zero-leak logging: no submitted coupon code appears in tracing output at `TRACE` level;
//! - Admin RBAC (`operator` -> `403 insufficient_role`), CSRF guard, `409 sales_rule_priority_conflict`,
//!   `409 sales_rule_changed`, zero-write simulation, batch generation & CSV export.

use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use gelyan_api::{AppState, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::{AsyncWorker, CreateAdminInput, WorkerConfig, create_admin_user};
use gelyan_ext::GelyanBuilder;
use gelyan_payment_bank_transfer::BankTransferProvider;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const ADMIN_PASSWORD: &str = "PromoAdmin!2026";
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
    raw: Vec<u8>,
    body: Value,
}

impl Reply {
    fn code(&self) -> &str {
        self.body["type"]
            .as_str()
            .and_then(|t| t.strip_prefix("urn:gelyan:error:"))
            .unwrap_or("")
    }

    fn session_cookie(&self) -> String {
        self.headers
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|c| c.split(';').next())
            .expect("session cookie")
            .to_owned()
    }

    fn assert_no_store(&self) {
        let cc = self
            .headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            cc.contains("no-store"),
            "expected Cache-Control containing no-store, got '{cc}'"
        );
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_req_with_ip(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    cart_token: Option<&str>,
    admin_csrf: bool,
    body: Option<Value>,
    client_ip: Option<IpAddr>,
) -> Reply {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::ORIGIN, ORIGIN);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(t) = cart_token {
        b = b.header("x-cart-token", t);
    }
    if admin_csrf {
        b = b.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    }
    let mut req = match body {
        Some(v) => b
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .expect("request");
    if let Some(ip) = client_ip {
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(ip, 44321)));
    }
    let resp = app.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let headers = resp.headers().clone();
    let raw = to_bytes(resp.into_body(), 2 << 20)
        .await
        .expect("bytes")
        .to_vec();
    let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    Reply {
        status,
        headers,
        raw,
        body,
    }
}

async fn send_req(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    cart_token: Option<&str>,
    admin_csrf: bool,
    body: Option<Value>,
) -> Reply {
    send_req_with_ip(app, method, uri, cookie, cart_token, admin_csrf, body, None).await
}

async fn admin_login(app: &axum::Router, email: &str) -> String {
    let r = send_req(
        app,
        Method::POST,
        "/api/admin/v1/auth/login",
        None,
        None,
        true,
        Some(json!({ "email": email, "password": ADMIN_PASSWORD })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    r.session_cookie()
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p1_4e_storefront_and_admin_http_contract(owner: PgPool) {
    gelyan_core::install_test_catalog(&owner)
        .await
        .expect("demo");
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
        ("promo-admin@gelyan.local", "admin"),
        ("promo-ops@gelyan.local", "operator"),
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
        .expect("create admin");
    }

    let state =
        AppState::with_payment_provider(pool.clone(), true, Arc::new(BankTransferProvider::demo()));
    let app = build_app_router(state, &[], None);

    // Capture all logs at TRACE level to assert zero coupon codes leak into logs!
    let logs = CapturedLogs::default();
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(logs.clone())
        .with_ansi(false)
        .finish();
    let _log_guard = tracing::subscriber::set_default(sub);

    let admin_cookie = admin_login(&app, "promo-admin@gelyan.local").await;
    let ops_cookie = admin_login(&app, "promo-ops@gelyan.local").await;

    // 1. RBAC: `operator` gets 403 `insufficient_role` on marketing rules & customer groups
    let r_ops = send_req(
        &app,
        Method::GET,
        "/api/admin/v1/marketing/sales-rules",
        Some(&ops_cookie),
        None,
        true,
        None,
    )
    .await;
    assert_eq!(r_ops.status, StatusCode::FORBIDDEN);
    assert_eq!(r_ops.code(), "insufficient_role");

    // 2. CSRF: mutating Admin request without X-Gelyan-Client header rejected (403)
    let r_no_csrf = send_req(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin_cookie),
        None,
        false,
        Some(json!({})),
    )
    .await;
    assert_eq!(r_no_csrf.status, StatusCode::FORBIDDEN);

    // 3. Fetch channel, customer groups, and a physical demo product
    let channel_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM channels WHERE is_active = TRUE ORDER BY created_at LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .expect("channel");
    let groups_reply = send_req(
        &app,
        Method::GET,
        "/api/admin/v1/customer-groups",
        Some(&admin_cookie),
        None,
        true,
        None,
    )
    .await;
    assert_eq!(groups_reply.status, StatusCode::OK);
    groups_reply.assert_no_store();
    let groups_arr = groups_reply.body["items"].as_array().expect("groups array");
    let all_group_ids: Vec<String> = groups_arr
        .iter()
        .map(|g| g["id"].as_str().expect("gid").to_owned())
        .collect();
    let general_group_id = groups_arr
        .iter()
        .find(|g| g["code"] == "general")
        .expect("general group")["id"]
        .as_str()
        .expect("general id")
        .to_owned();

    let product_id: Uuid = sqlx::query_scalar(
        r#"
        SELECT p.id FROM products p
        JOIN inventory_items ii ON ii.product_id = p.id
        JOIN product_prices pp ON pp.product_id = p.id AND pp.channel_id = $1
        WHERE p.sku = 'KPG-HOODIE-001'
        LIMIT 1
        "#,
    )
    .bind(channel_id)
    .fetch_one(&pool)
    .await
    .expect("demo product");

    // 4. Create several rules via Admin HTTP API
    // 4a. Active single-code rule "PROMO10" (-10 % from two articles: not an announced reduction)
    let r_create1 = send_req(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin_cookie),
        None,
        true,
        Some(json!({
            "channel_id": channel_id,
            "name": "Promo HTTP 10%",
            "label_i18n": { "fr-FR": "Remise -10 %" },
            "is_active": true,
            "valid_from_local": "2020-01-01T00:00:00Z",
            "valid_to_local": null,
            "coupon_mode": "single_code",
            "announcement": "public",
            "priority": 10,
            "stop_further_rules": false,
            "action_type": "percent",
            "action_value": "10",
            "applies_to_shipping": false,
            "free_shipping_methods": [],
            "conditions": { "min_qty": 2 },
            "customer_group_ids": all_group_ids,
            "single_coupon_code": "PROMO10",
            "single_coupon_usage_limit": 50
        })),
    )
    .await;
    assert_eq!(
        r_create1.status,
        StatusCode::CREATED,
        "body: {}",
        r_create1.body
    );
    r_create1.assert_no_store();
    let rule1_id = r_create1.body["id"].as_str().expect("rule1 id").to_owned();
    let rule1_updated_at = r_create1.body["updated_at"]
        .as_str()
        .expect("updated_at")
        .to_owned();

    // 4b. Priority conflict -> 409 sales_rule_priority_conflict
    let r_conflict = send_req(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin_cookie),
        None,
        true,
        Some(json!({
            "channel_id": channel_id,
            "name": "Conflict Prio",
            "label_i18n": { "fr-FR": "Conflit" },
            "is_active": true,
            "valid_from_local": "2020-01-01T00:00:00Z",
            "coupon_mode": "single_code",
            "priority": 10,
            "action_type": "fixed_cart",
            "action_value": "5.00",
            "conditions": {},
            "customer_group_ids": all_group_ids,
            "single_coupon_code": "CONFLICT10"
        })),
    )
    .await;
    assert_eq!(r_conflict.status, StatusCode::CONFLICT);
    assert_eq!(r_conflict.code(), "sales_rule_priority_conflict");

    // 4c. Optimistic concurrency check on PUT -> 409 sales_rule_changed
    let r_stale = send_req(
        &app,
        Method::PUT,
        &format!("/api/admin/v1/marketing/sales-rules/{rule1_id}"),
        Some(&admin_cookie),
        None,
        true,
        Some(json!({
            "channel_id": channel_id,
            "name": "Stale Edit",
            "label_i18n": { "fr-FR": "Stale" },
            "is_active": true,
            "valid_from_local": "2020-01-01T00:00:00Z",
            "coupon_mode": "single_code",
            "announcement": "public",
            "priority": 10,
            "action_type": "percent",
            "action_value": "10",
            "conditions": { "min_qty": 2 },
            "customer_group_ids": all_group_ids,
            "single_coupon_code": "PROMO10",
            "expected_updated_at": "2020-01-01T00:00:00Z"
        })),
    )
    .await;
    assert_eq!(r_stale.status, StatusCode::CONFLICT);
    assert_eq!(r_stale.code(), "sales_rule_changed");
    let _ = rule1_updated_at;

    // 4d. Rule with min_subtotal = 500 € ("MIN500") to test `not_applicable` -> auto-apply
    let r_min = send_req(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin_cookie),
        None,
        true,
        Some(json!({
            "channel_id": channel_id,
            "name": "Min 500",
            "label_i18n": { "fr-FR": "-20 € dès 500 €" },
            "is_active": true,
            "valid_from_local": "2020-01-01T00:00:00Z",
            "coupon_mode": "single_code",
            "priority": 20,
            "action_type": "fixed_cart",
            "action_value": "20.00",
            "conditions": { "min_subtotal": "500.00" },
            "customer_group_ids": all_group_ids,
            "single_coupon_code": "MIN500"
        })),
    )
    .await;
    assert_eq!(r_min.status, StatusCode::CREATED);

    // 4e. Rules for non-enumeration tests: inactive, future, wrong-group, expired, exhausted
    for (name, prio, active, from, to, groups, code, limit) in [
        (
            "Inactive",
            30,
            false,
            "2020-01-01T00:00:00Z",
            None,
            all_group_ids.clone(),
            "INACTIVE-CODE",
            None,
        ),
        (
            "Future",
            31,
            true,
            "2099-01-01T00:00:00Z",
            None,
            all_group_ids.clone(),
            "FUTURE-CODE",
            None,
        ),
        (
            "WrongGroup",
            32,
            true,
            "2020-01-01T00:00:00Z",
            None,
            vec![general_group_id],
            "GROUP-CODE",
            None,
        ),
        (
            "Expired",
            33,
            true,
            "2020-01-01T00:00:00Z",
            Some("2021-01-01T00:00:00Z"),
            all_group_ids.clone(),
            "EXPIRED-CODE",
            None,
        ),
        (
            "Exhausted",
            34,
            true,
            "2020-01-01T00:00:00Z",
            None,
            all_group_ids.clone(),
            "EXHAUSTED-CODE",
            Some(1),
        ),
    ] {
        let rr = send_req(
            &app,
            Method::POST,
            "/api/admin/v1/marketing/sales-rules",
            Some(&admin_cookie),
            None,
            true,
            Some(json!({
                "channel_id": channel_id,
                "name": name,
                "label_i18n": { "fr-FR": name },
                "is_active": active,
                "valid_from_local": from,
                "valid_to_local": to,
                "coupon_mode": "single_code",
                "priority": prio,
                "action_type": "fixed_cart",
                "action_value": "5.00",
                "conditions": {},
                "customer_group_ids": groups,
                "single_coupon_code": code,
                "single_coupon_usage_limit": limit
            })),
        )
        .await;
        assert_eq!(rr.status, StatusCode::CREATED, "rule {name}: {}", rr.body);
    }
    // Mark EXHAUSTED-CODE as already used (times_used = 1 == usage_limit = 1)
    sqlx::query(
        "UPDATE sales_rule_coupons SET times_used = 1 WHERE code_normalized = 'EXHAUSTED-CODE'",
    )
    .execute(&owner)
    .await
    .expect("exhaust code");

    // 4f. Invalid enum values and sub-cent / overflowing decimal inputs return 422 validation_failed (never 500)
    let r_bad_enum = send_req(
        &app,
        Method::GET,
        "/api/admin/v1/marketing/sales-rules?coupon_mode=bogus",
        Some(&admin_cookie),
        None,
        true,
        None,
    )
    .await;
    assert_eq!(r_bad_enum.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r_bad_enum.code(), "validation_failed");

    for (label, action_type, action_value, min_sub) in [
        ("sub-cent fixed_cart", "fixed_cart", "0.001", None),
        ("sub-4dp percent", "percent", "0.00001", None),
        (
            "overflowing fixed_cart",
            "fixed_cart",
            "1000000000000.00",
            None,
        ),
        ("sub-cent min_subtotal", "fixed_cart", "5.00", Some("0.001")),
    ] {
        let cond = match min_sub {
            Some(ms) => json!({ "min_subtotal": ms }),
            None => json!({}),
        };
        let r_bad_dec = send_req(
            &app,
            Method::POST,
            "/api/admin/v1/marketing/sales-rules",
            Some(&admin_cookie),
            None,
            true,
            Some(json!({
                "channel_id": channel_id,
                "name": format!("Bad Decimal {label}"),
                "label_i18n": { "fr-FR": "Invalide" },
                "is_active": false,
                "valid_from_local": "2026-01-01T00:00",
                "coupon_mode": "automatic",
                "priority": 999,
                "action_type": action_type,
                "action_value": action_value,
                "conditions": cond,
                "customer_group_ids": all_group_ids
            })),
        )
        .await;
        assert_eq!(
            r_bad_dec.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{label} must return 422, got {} ({})",
            r_bad_dec.status,
            r_bad_dec.body
        );
        assert_eq!(r_bad_dec.code(), "validation_failed", "{label}");
    }

    // 4g. Create a second channel with a valid active code `OTHER-CHAN-CODE` for cross-channel non-enumeration
    let legal_entity_id: Uuid =
        sqlx::query_scalar("SELECT legal_entity_id FROM channels WHERE id = $1")
            .bind(channel_id)
            .fetch_one(&owner)
            .await
            .expect("legal entity");
    let other_channel_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO channels (legal_entity_id, code, name, base_currency, default_country, default_tax_included, is_active)
        VALUES ($1, 'other_b2b', 'Autre canal', 'EUR', 'FR', TRUE, TRUE)
        RETURNING id
        "#,
    )
    .bind(legal_entity_id)
    .fetch_one(&owner)
    .await
    .expect("other channel");
    let r_other_chan = send_req(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin_cookie),
        None,
        true,
        Some(json!({
            "channel_id": other_channel_id,
            "name": "Other Channel Rule",
            "label_i18n": { "fr-FR": "Autre canal" },
            "is_active": true,
            "valid_from_local": "2020-01-01T00:00:00Z",
            "coupon_mode": "single_code",
            "priority": 10,
            "action_type": "fixed_cart",
            "action_value": "5.00",
            "conditions": {},
            "customer_group_ids": all_group_ids,
            "single_coupon_code": "OTHER-CHAN-CODE"
        })),
    )
    .await;
    assert_eq!(
        r_other_chan.status,
        StatusCode::CREATED,
        "other chan: {}",
        r_other_chan.body
    );

    // 5. Admin simulation performs ZERO DB writes (READ ONLY tx), supports draft rules even at
    // colliding priority and free shipping simulation, and returns display strings.
    let before_rules_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sales_rules")
        .fetch_one(&pool)
        .await
        .expect("count");
    let r_sim = send_req(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules/simulate",
        Some(&admin_cookie),
        None,
        true,
        Some(json!({
            "channel_id": channel_id,
            "destination_country": "FR",
            "coupon_code": "PROMO10",
            "items": [{ "product_id": product_id, "qty": "2" }]
        })),
    )
    .await;
    assert_eq!(r_sim.status, StatusCode::OK, "sim body: {}", r_sim.body);
    r_sim.assert_no_store();
    assert_eq!(
        r_sim.body["applied_rules"]
            .as_array()
            .expect("applied")
            .len(),
        1
    );
    assert!(r_sim.body["grand_total_display"].as_str().is_some());

    // Draft free_shipping rule at colliding priority 10 succeeds cleanly with 0 DB writes!
    let r_sim_draft = send_req(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules/simulate",
        Some(&admin_cookie),
        None,
        true,
        Some(json!({
            "channel_id": channel_id,
            "destination_country": "FR",
            "shipping_amount": "6.90",
            "items": [{ "product_id": product_id, "qty": "1" }],
            "draft_rule": {
                "channel_id": channel_id,
                "name": "Draft Free Ship",
                "label_i18n": { "fr-FR": "Livraison offerte" },
                "is_active": false,
                "valid_from_local": "2026-01-01T00:00",
                "coupon_mode": "automatic",
                "priority": 10,
                "action_type": "free_shipping",
                "action_value": "0",
                "conditions": {},
                "customer_group_ids": all_group_ids
            }
        })),
    )
    .await;
    assert_eq!(
        r_sim_draft.status,
        StatusCode::OK,
        "sim draft: {}",
        r_sim_draft.body
    );
    assert_eq!(r_sim_draft.body["shipping_incl_tax"]["amount"], "0.00");

    let after_rules_cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sales_rules")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(
        before_rules_cnt, after_rules_cnt,
        "simulation must never write to DB"
    );

    // 6. Generated batch via Admin API + worker + CSV export
    let r_gen_rule = send_req(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin_cookie),
        None,
        true,
        Some(json!({
            "channel_id": channel_id,
            "name": "Batch Rule",
            "label_i18n": { "fr-FR": "Code Personnel -5 €" },
            "is_active": true,
            "valid_from_local": "2020-01-01T00:00:00Z",
            "coupon_mode": "generated",
            "priority": 40,
            "action_type": "fixed_cart",
            "action_value": "5.00",
            "conditions": {},
            "customer_group_ids": all_group_ids
        })),
    )
    .await;
    assert_eq!(r_gen_rule.status, StatusCode::CREATED);
    let gen_rule_id = r_gen_rule.body["id"].as_str().expect("gen_rule_id");

    let r_batch = send_req(
        &app,
        Method::POST,
        &format!("/api/admin/v1/marketing/sales-rules/{gen_rule_id}/coupons/generate"),
        Some(&admin_cookie),
        None,
        true,
        Some(json!({
            "quantity": 10,
            "code_length": 10,
            "format": "alphanumeric",
            "prefix": "HTTP-",
            "dash_every": 5,
            "usage_limit": 1
        })),
    )
    .await;
    assert_eq!(
        r_batch.status,
        StatusCode::ACCEPTED,
        "batch: {}",
        r_batch.body
    );
    let batch_id = r_batch.body["id"].as_str().expect("batch_id");

    let reg = GelyanBuilder::new().build().expect("reg");
    let worker = AsyncWorker::new(pool.clone(), WorkerConfig::default(), &reg);
    for _ in 0..10 {
        match worker.process_one().await.expect("run batch job") {
            gelyan_core::WorkerStepOutcome::Completed { job_type, .. }
                if job_type == "promotions.generate_coupons" =>
            {
                break;
            }
            gelyan_core::WorkerStepOutcome::Idle => break,
            _ => {}
        }
    }

    let r_csv = send_req(
        &app,
        Method::GET,
        &format!("/api/admin/v1/marketing/sales-rules/{gen_rule_id}/coupons/batches/{batch_id}/export.csv"),
        Some(&admin_cookie),
        None,
        true,
        None,
    )
    .await;
    assert_eq!(r_csv.status, StatusCode::OK);
    r_csv.assert_no_store();
    let ct = r_csv.headers[header::CONTENT_TYPE].to_str().expect("ct");
    assert!(ct.starts_with("text/csv"));
    let csv_text = String::from_utf8(r_csv.raw.clone()).expect("utf8 csv");
    assert_eq!(csv_text.lines().count(), 11);

    // 7. Storefront cart flow: add item, apply, replace, not_applicable -> auto-apply, remove
    let r_add = send_req(
        &app,
        Method::POST,
        "/api/store/v1/cart/items",
        None,
        None,
        false,
        Some(json!({ "product_id": product_id, "qty": "1" })),
    )
    .await;
    assert_eq!(r_add.status, StatusCode::OK);
    let cart_token = r_add.body["cart_token"].as_str().expect("token").to_owned();
    let item_id = r_add.body["cart"]["items"][0]["id"]
        .as_str()
        .expect("item id")
        .to_owned();

    // Apply MIN500 -> stays on cart as `not_applicable` with `minimum_subtotal` & `missing_amount_display`
    let r_na = send_req(
        &app,
        Method::POST,
        "/api/store/v1/cart/coupon",
        None,
        Some(&cart_token),
        false,
        Some(json!({ "code": "  min500 " })),
    )
    .await;
    assert_eq!(r_na.status, StatusCode::OK, "na: {}", r_na.body);
    r_na.assert_no_store();
    assert_eq!(r_na.body["cart"]["coupon_code"], "MIN500");
    assert_eq!(
        r_na.body["cart"]["coupon_status"]["status"],
        "not_applicable"
    );
    assert_eq!(
        r_na.body["cart"]["coupon_status"]["reason"]["code"],
        "minimum_subtotal"
    );
    assert!(
        r_na.body["cart"]["coupon_status"]["reason"]["missing_amount_display"]
            .as_str()
            .is_some()
    );

    // Raise quantity so subtotal >= 500 -> MIN500 automatically becomes `applied`!
    let r_raise = send_req(
        &app,
        Method::PATCH,
        &format!("/api/store/v1/cart/items/{item_id}"),
        None,
        Some(&cart_token),
        false,
        Some(json!({ "qty": "6" })),
    )
    .await;
    assert_eq!(r_raise.status, StatusCode::OK);
    assert_eq!(r_raise.body["cart"]["coupon_status"]["status"], "applied");
    assert_eq!(r_raise.body["cart"]["discount_amount"]["amount"], "20.00");

    // Replace MIN500 with PROMO10
    let r_replace = send_req(
        &app,
        Method::POST,
        "/api/store/v1/cart/coupon",
        None,
        Some(&cart_token),
        false,
        Some(json!({ "code": "promo10" })),
    )
    .await;
    assert_eq!(r_replace.status, StatusCode::OK);
    assert_eq!(r_replace.body["cart"]["coupon_code"], "PROMO10");
    assert_eq!(
        r_replace.body["cart"]["applied_rules"][0]["coupon_code"],
        "PROMO10"
    );

    // Remove coupon
    let r_del = send_req(
        &app,
        Method::DELETE,
        "/api/store/v1/cart/coupon",
        None,
        Some(&cart_token),
        false,
        None,
    )
    .await;
    assert_eq!(r_del.status, StatusCode::OK);
    r_del.assert_no_store();
    assert!(r_del.body["cart"]["coupon_code"].is_null());
    assert_eq!(r_del.body["cart"]["discount_amount"]["amount"], "0.00");

    // 8. Non-enumeration: unknown, other-channel, inactive, future, wrong-group ALL return identical 422 `coupon_invalid`
    let mut invalid_bodies = Vec::new();
    for code in [
        "SECRET-SENTINEL-999",
        "OTHER-CHAN-CODE",
        "INACTIVE-CODE",
        "FUTURE-CODE",
        "GROUP-CODE",
    ] {
        let r = send_req(
            &app,
            Method::POST,
            "/api/store/v1/cart/coupon",
            None,
            Some(&cart_token),
            false,
            Some(json!({ "code": code })),
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "code {code}");
        assert_eq!(r.code(), "coupon_invalid", "code {code}");
        r.assert_no_store();
        invalid_bodies.push((
            r.body["type"].clone(),
            r.body["title"].clone(),
            r.body["detail"].clone(),
        ));
    }
    for pair in invalid_bodies.windows(2) {
        assert_eq!(
            pair[0], pair[1],
            "non-enumeration violated: responses differed"
        );
    }

    // Expired & Exhausted return their specific 422 codes (note: 5 + 2 = 7 failed attempts on cart so far)
    let r_exp = send_req(
        &app,
        Method::POST,
        "/api/store/v1/cart/coupon",
        None,
        Some(&cart_token),
        false,
        Some(json!({ "code": "EXPIRED-CODE" })),
    )
    .await;
    assert_eq!(r_exp.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r_exp.code(), "coupon_expired");

    let r_exh = send_req(
        &app,
        Method::POST,
        "/api/store/v1/cart/coupon",
        None,
        Some(&cart_token),
        false,
        Some(json!({ "code": "EXHAUSTED-CODE" })),
    )
    .await;
    assert_eq!(r_exh.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r_exh.code(), "coupon_usage_exhausted");

    // 9. Brute-force throttle: attempts 8..=10 return 422, attempt 11 returns 429 `too_many_attempts` + `Retry-After`!
    for attempt in 8..=10 {
        let r = send_req(
            &app,
            Method::POST,
            "/api/store/v1/cart/coupon",
            None,
            Some(&cart_token),
            false,
            Some(json!({ "code": format!("WRONG-TRY-{attempt}") })),
        )
        .await;
        assert_eq!(
            r.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "attempt {attempt}"
        );
    }
    let r_11th = send_req(
        &app,
        Method::POST,
        "/api/store/v1/cart/coupon",
        None,
        Some(&cart_token),
        false,
        Some(json!({ "code": "PROMO10" })), // Even a valid code is blocked once throttled!
    )
    .await;
    assert_eq!(
        r_11th.status,
        StatusCode::TOO_MANY_REQUESTS,
        "11th attempt must be 429"
    );
    assert_eq!(r_11th.code(), "too_many_attempts");
    r_11th.assert_no_store();
    assert!(r_11th.headers.contains_key(header::RETRY_AFTER));
    assert!(r_11th.body["retry_after_seconds"].as_u64().unwrap_or(0) > 0);

    // 10. IP throttle across fresh carts (10 already consumed on localhost IP; 20 more across 2 carts -> 31st is 429)
    for cart_idx in 0..2 {
        let c = send_req(
            &app,
            Method::POST,
            "/api/store/v1/cart/items",
            None,
            None,
            false,
            Some(json!({ "product_id": product_id, "qty": "1" })),
        )
        .await;
        let tok = c.body["cart_token"].as_str().expect("tok");
        for try_n in 0..10 {
            let r = send_req(
                &app,
                Method::POST,
                "/api/store/v1/cart/coupon",
                None,
                Some(tok),
                false,
                Some(json!({ "code": format!("IP-TEST-{cart_idx}-{try_n}") })),
            )
            .await;
            assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
        }
    }
    // 4th cart on same IP -> very 1st attempt hits IP cap (30/IP/hour -> 31st is 429)!
    let c4 = send_req(
        &app,
        Method::POST,
        "/api/store/v1/cart/items",
        None,
        None,
        false,
        Some(json!({ "product_id": product_id, "qty": "1" })),
    )
    .await;
    let tok4 = c4.body["cart_token"].as_str().expect("tok4");
    let r_ip_cap = send_req(
        &app,
        Method::POST,
        "/api/store/v1/cart/coupon",
        None,
        Some(tok4),
        false,
        Some(json!({ "code": "IP-CAP-31ST" })),
    )
    .await;
    assert_eq!(
        r_ip_cap.status,
        StatusCode::TOO_MANY_REQUESTS,
        "31st attempt on IP must be 429"
    );
    assert_eq!(r_ip_cap.code(), "too_many_attempts");

    // 10b. IPv4-mapped IPv6 (`::ffff:127.0.0.1`) shares the exhausted IPv4 bucket (`127.0.0.1`) -> immediate 429!
    let r_v4_mapped = send_req_with_ip(
        &app,
        Method::POST,
        "/api/store/v1/cart/coupon",
        None,
        Some(tok4),
        false,
        Some(json!({ "code": "IPV4-MAPPED-TEST" })),
        Some("::ffff:127.0.0.1".parse().expect("ipv4-mapped")),
    )
    .await;
    assert_eq!(
        r_v4_mapped.status,
        StatusCode::TOO_MANY_REQUESTS,
        "IPv4-mapped IPv6 must share IPv4 throttle bucket"
    );
    assert_eq!(r_v4_mapped.code(), "too_many_attempts");

    // 10c. IPv6 /64 rotation resistance: 30 failed codes across distinct host IDs in `2001:db8:cafe:1::/64`
    // share one /64 bucket -> 31st attempt from a fresh host ID in the SAME /64 gets 429!
    for cart_idx in 0..3 {
        let c = send_req(
            &app,
            Method::POST,
            "/api/store/v1/cart/items",
            None,
            None,
            false,
            Some(json!({ "product_id": product_id, "qty": "1" })),
        )
        .await;
        let tok = c.body["cart_token"].as_str().expect("tok");
        for try_n in 0..10 {
            let host_id = cart_idx * 10 + try_n + 1;
            let v6: IpAddr = format!("2001:db8:cafe:1::{host_id:x}")
                .parse()
                .expect("ipv6");
            let r = send_req_with_ip(
                &app,
                Method::POST,
                "/api/store/v1/cart/coupon",
                None,
                Some(tok),
                false,
                Some(json!({ "code": format!("V6-TRY-{host_id}") })),
                Some(v6),
            )
            .await;
            assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
        }
    }
    let c_v6_final = send_req(
        &app,
        Method::POST,
        "/api/store/v1/cart/items",
        None,
        None,
        false,
        Some(json!({ "product_id": product_id, "qty": "1" })),
    )
    .await;
    let tok_v6_final = c_v6_final.body["cart_token"].as_str().expect("tok");
    let r_v6_cap = send_req_with_ip(
        &app,
        Method::POST,
        "/api/store/v1/cart/coupon",
        None,
        Some(tok_v6_final),
        false,
        Some(json!({ "code": "V6-CAP-31ST" })),
        Some("2001:db8:cafe:1:aaaa:bbbb:cccc:dddd".parse().expect("ipv6")),
    )
    .await;
    assert_eq!(
        r_v6_cap.status,
        StatusCode::TOO_MANY_REQUESTS,
        "31st attempt within same IPv6 /64 prefix must be 429"
    );
    assert_eq!(r_v6_cap.code(), "too_many_attempts");

    // 11. Zero-secret logging check: NO submitted coupon code leaked in TRACE logs!
    let log_text = logs.text();
    for secret in [
        "SECRET-SENTINEL-999",
        "OTHER-CHAN-CODE",
        "WRONG-TRY-8",
        "IP-CAP-31ST",
        "V6-CAP-31ST",
        "IPV4-MAPPED-TEST",
        "INACTIVE-CODE",
    ] {
        assert!(
            !log_text.contains(secret),
            "submitted coupon code '{secret}' must NEVER appear in logs"
        );
    }
}
