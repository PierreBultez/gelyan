//! Sprint P1.4i — HTTP contract of announced cart reductions over the real router (`gelyan_app`).
//!
//! Proves: the Admin classification and publication of a rule, the paginated reference prices
//! (marketing permission, no internal evidence keys), `cart_reductions` and `pricing_revision` in
//! the cart, the `409 cart_changed` refusal of a stale or missing revision at place-order, and the
//! frozen reductions on the Admin order detail (A4, A24, A28).

mod shipping_fixture;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::{CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::offers::OfferEngine;
use gelyan_core::{CreateAdminInput, create_admin_user, install_test_catalog};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

const PASSWORD: &str = "Annonce!2026";
const ORIGIN: &str = "http://localhost:4200";

struct Reply {
    status: StatusCode,
    cookie: Option<String>,
    body: Value,
}

impl Reply {
    fn code(&self) -> &str {
        self.body["type"]
            .as_str()
            .and_then(|t| t.strip_prefix("urn:gelyan:error:"))
            .unwrap_or("")
    }
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    cart: Option<&str>,
    body: Option<Value>,
) -> Reply {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::ORIGIN, ORIGIN)
        .header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    if let Some(t) = cart {
        req = req.header("x-cart-token", t);
    }
    let req = match body {
        Some(v) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string())),
        None => req.body(Body::empty()),
    }
    .expect("request");
    let resp = app.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|c| c.split(';').next())
        .map(str::to_owned);
    let raw = to_bytes(resp.into_body(), 4 << 20).await.expect("body");
    let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    Reply {
        status,
        cookie,
        body,
    }
}

async fn login(app: &Router, email: &str) -> String {
    let r = send(
        app,
        Method::POST,
        "/api/admin/v1/auth/login",
        None,
        None,
        Some(json!({ "email": email, "password": PASSWORD })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.cookie.expect("session cookie")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p1_4i_announced_reduction_http_contract(owner: PgPool) {
    install_test_catalog(&owner).await.expect("demo");
    let pool = PgPoolOptions::new()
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
        ("annonce-admin@gelyan.local", "admin"),
        ("annonce-ops@gelyan.local", "operator"),
    ] {
        create_admin_user(
            &pool,
            &CreateAdminInput {
                email: email.to_owned(),
                password: PASSWORD.to_owned(),
                first_name: "Test".to_owned(),
                last_name: role.to_owned(),
                role_code: role.to_owned(),
            },
        )
        .await
        .expect("admin");
    }
    // 32 days of recorded history (owner of a disposable database only).
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ
         LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp
         AS $$ SELECT clock_timestamp() + interval '32 days' $$",
    )
    .execute(&owner)
    .await
    .expect("clock");

    let state = shipping_fixture::checkout_state(pool.clone());
    let engine = OfferEngine::new(&state.registry);
    // Like the worker when the server starts: the startup values of the modules come first.
    engine
        .record_runtime_defaults(&pool)
        .await
        .expect("startup defaults");
    let app = build_app_router(state, &[], None);
    engine.project_pending(&pool).await.expect("initial pass");

    let admin = login(&app, "annonce-admin@gelyan.local").await;
    let ops = login(&app, "annonce-ops@gelyan.local").await;
    let channel: Uuid = sqlx::query_scalar("SELECT id FROM channels ORDER BY created_at LIMIT 1")
        .fetch_one(&pool)
        .await
        .expect("channel");
    let groups: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM customer_groups")
        .fetch_all(&pool)
        .await
        .expect("groups");
    let product: Uuid =
        sqlx::query_scalar("SELECT id FROM products WHERE sku = 'KPG-WORKSHOP-005'")
            .fetch_one(&pool)
            .await
            .expect("virtual product");

    // A shared code cannot be personal: refused field by field.
    let refused = send(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin),
        None,
        Some(json!({
            "channel_id": channel, "name": "Perso partagé", "label_i18n": {"fr-FR": "Perso"},
            "is_active": true, "valid_from_local": "2020-01-01T00:00:00Z",
            "coupon_mode": "single_code", "announcement": "personal", "priority": 5,
            "stop_further_rules": false, "action_type": "percent", "action_value": "20",
            "applies_to_shipping": false, "free_shipping_methods": [], "conditions": {},
            "customer_group_ids": groups, "single_coupon_code": "PERSO20"
        })),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        refused.body
    );
    assert_eq!(refused.code(), "validation_failed");
    assert!(
        refused.body["errors"]["announcement"].is_array(),
        "{}",
        refused.body
    );

    let draft = json!({
        "channel_id": channel, "name": "Noël", "label_i18n": {"fr-FR": "Code NOEL20 (−20 %)"},
        "is_active": true, "valid_from_local": "2020-01-01T00:00:00Z",
        "coupon_mode": "single_code", "announcement": "public", "priority": 10,
        "stop_further_rules": false, "action_type": "percent", "action_value": "20",
        "applies_to_shipping": false, "free_shipping_methods": [], "conditions": {},
        "customer_group_ids": groups, "single_coupon_code": "NOEL20"
    });
    let rule_body = draft.clone();
    let preview = send(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules/publication-preview",
        Some(&admin),
        None,
        Some(json!({ "rule": draft })),
    )
    .await;
    assert_eq!(preview.status, StatusCode::OK, "{}", preview.body);
    assert_eq!(preview.body["needs_confirmation"], true);
    let token = preview.body["confirmation_token"]
        .as_str()
        .expect("confirmation token")
        .to_owned();

    // A confirmation given for another preview publishes nothing (review P14I-050).
    let mut stale = draft.clone();
    stale["publication_token"] = json!("0".repeat(64));
    let refused = send(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin),
        None,
        Some(stale),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.code(), "sales_rule_publication_changed");

    // Neither does one whose dialog named a product since renamed (review P14I-063).
    let excluded = preview.body["excluded"][0]["product_id"]
        .as_str()
        .expect("an excluded product")
        .to_owned();
    let original = preview.body["excluded"][0]["sku"]
        .as_str()
        .expect("sku")
        .to_owned();
    let rename = async |sku: &str| {
        sqlx::query("UPDATE products SET sku = $2 WHERE id = $1::uuid")
            .bind(&excluded)
            .bind(sku)
            .execute(&pool)
            .await
            .expect("rename");
        engine.project_pending(&pool).await.expect("pass");
    };
    rename(&format!("{original}-BIS")).await;
    let mut confirmed = draft;
    confirmed["publication_token"] = json!(token);
    let refused = send(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin),
        None,
        Some(confirmed.clone()),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.code(), "sales_rule_publication_changed");
    rename(&original).await;
    let created = send(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin),
        None,
        Some(confirmed),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["classification"], "announced");
    assert!(created.body["publication"]["status"].is_string());
    assert_eq!(created.body["progressive_steps"], json!([]));
    let rule = created.body["id"].as_str().expect("id").to_owned();
    engine.project_pending(&pool).await.expect("pass");

    let detail = send(
        &app,
        Method::GET,
        &format!("/api/admin/v1/marketing/sales-rules/{rule}"),
        Some(&admin),
        None,
        None,
    )
    .await;
    assert_eq!(detail.status, StatusCode::OK);
    assert!(
        detail.body["publication"]["ready_count"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "{}",
        detail.body
    );

    let uri =
        format!("/api/admin/v1/marketing/sales-rules/{rule}/references?q=WORKSHOP&per_page=100");
    let forbidden = send(&app, Method::GET, &uri, Some(&ops), None, None).await;
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
    let references = send(&app, Method::GET, &uri, Some(&admin), None, None).await;
    assert_eq!(references.status, StatusCode::OK, "{}", references.body);
    let items = references.body["items"].as_array().expect("items");
    assert!(!items.is_empty());
    assert!(items.iter().all(|i| i["sku"] == "KPG-WORKSHOP-005"));
    let ready = items
        .iter()
        .find(|i| {
            i["status"] == "ready"
                && i["destinations"]
                    .as_array()
                    .is_some_and(|d| d.contains(&json!("FR")))
        })
        .unwrap_or_else(|| panic!("a ready reference for France: {items:#?}"));
    assert_eq!(ready["reference_unit_price"]["amount"], "35.00");
    assert!(ready["reference_unit_price_display"].is_string());
    let text = references.body.to_string();
    for internal in [
        "launch_id",
        "market_id",
        "witness",
        "path_id",
        "input_revision",
    ] {
        assert!(!text.contains(internal), "{internal} exposed: {text}");
    }

    // A public campaign with generated codes starts with its first batch, which is confirmed too
    // (review P14I-090).
    let mut generated = rule_body.clone();
    generated["name"] = json!("Lot");
    generated["coupon_mode"] = json!("generated");
    generated["priority"] = json!(11);
    if let Some(fields) = generated.as_object_mut() {
        fields.remove("single_coupon_code");
    }
    let lot = send(
        &app,
        Method::POST,
        "/api/admin/v1/marketing/sales-rules",
        Some(&admin),
        None,
        Some(generated),
    )
    .await;
    assert_eq!(lot.status, StatusCode::CREATED, "{}", lot.body);
    let coupons = format!(
        "/api/admin/v1/marketing/sales-rules/{}/coupons",
        lot.body["id"].as_str().expect("id")
    );
    let uri = format!("{coupons}/publication-preview");
    let forbidden = send(&app, Method::GET, &uri, Some(&ops), None, None).await;
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
    let unknown = format!(
        "/api/admin/v1/marketing/sales-rules/{}/coupons/publication-preview",
        uuid::Uuid::now_v7()
    );
    let unknown = send(&app, Method::GET, &unknown, Some(&admin), None, None).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND, "{}", unknown.body);
    let start = send(&app, Method::GET, &uri, Some(&admin), None, None).await;
    assert_eq!(start.status, StatusCode::OK, "{}", start.body);
    assert_eq!(start.body["classification"], "announced");
    assert_eq!(start.body["needs_confirmation"], true);
    let uri = format!("{coupons}/generate");
    for (seen, status) in [
        (json!("0".repeat(64)), StatusCode::CONFLICT),
        (
            start.body["confirmation_token"].clone(),
            StatusCode::ACCEPTED,
        ),
    ] {
        let batch = send(
            &app,
            Method::POST,
            &uri,
            Some(&admin),
            None,
            Some(json!({ "quantity": 1, "publication_token": seen })),
        )
        .await;
        assert_eq!(batch.status, status, "{}", batch.body);
        if status == StatusCode::CONFLICT {
            assert_eq!(batch.code(), "sales_rule_publication_changed");
        }
    }

    engine.project_pending(&pool).await.expect("pass");

    // Storefront: the cart shows the frozen reference and an opaque revision.
    let added = send(
        &app,
        Method::POST,
        "/api/store/v1/cart/items",
        None,
        None,
        Some(json!({ "product_id": product, "qty": "1" })),
    )
    .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.body);
    assert_eq!(
        added.body["cart"]["items"][0]["cart_reductions"],
        json!([]),
        "unaffected line"
    );
    let token = added.body["cart_token"].as_str().expect("token").to_owned();
    let coupon = send(
        &app,
        Method::POST,
        "/api/store/v1/cart/coupon",
        None,
        Some(&token),
        Some(json!({ "code": "NOEL20" })),
    )
    .await;
    assert_eq!(coupon.status, StatusCode::OK, "{}", coupon.body);
    // France without a postcode may still be a territory under other VAT rules: the code waits.
    assert_eq!(
        coupon.body["cart"]["coupon_status"]["reason"]["code"],
        "pending_destination"
    );
    assert_eq!(
        coupon.body["cart"]["items"][0]["cart_reductions"],
        json!([])
    );
    let coupon = send(
        &app,
        Method::PATCH,
        "/api/store/v1/cart/destination",
        None,
        Some(&token),
        Some(json!({ "country_code": "FR", "postcode": "75004" })),
    )
    .await;
    assert_eq!(coupon.status, StatusCode::OK, "{}", coupon.body);
    assert_eq!(
        coupon.body["cart"]["coupon_status"]["status"], "applied",
        "{}",
        coupon.body
    );
    let reduction = &coupon.body["cart"]["items"][0]["cart_reductions"][0];
    assert_eq!(
        reduction["reference_unit_price"]["amount"], "35.00",
        "{}",
        coupon.body
    );
    assert_eq!(reduction["discount_amount"]["amount"], "7.00");
    assert_eq!(reduction["resulting_line_amount"]["amount"], "28.00");
    assert_eq!(reduction["label"], "Code NOEL20 (−20 %)");
    assert!(
        reduction["reference_unit_price_display"]
            .as_str()
            .is_some_and(|d| d.contains('€'))
    );
    let public = coupon.body.to_string();
    assert!(
        !public.contains("launch_id"),
        "storefront exposes an evidence key: {public}"
    );
    let revision = coupon.body["cart"]["pricing_revision"]
        .as_str()
        .expect("revision")
        .to_owned();
    let total = coupon.body["cart"]["grand_total"].clone();

    let order = |pricing_revision: Option<&str>| {
        let mut body = json!({
            "customer_email": "camille@example.invalid",
            "customer_first_name": "Camille",
            "customer_last_name": "Dupont",
            "billing_address": {
                "first_name": "Camille", "last_name": "Dupont", "street_line1": "14 rue de Rivoli",
                "city": "Paris", "postcode": "75004", "country_code": "FR"
            },
            "payment_provider_code": "bank_transfer",
            "terms_accepted": true,
            "terms_version": "v1.0-fr",
            "expected_grand_total": total.clone(),
        });
        if let Some(revision) = pricing_revision {
            body["pricing_revision"] = json!(revision);
        }
        body
    };
    for stale in [Some("ancienne-revision"), None] {
        let r = send(
            &app,
            Method::POST,
            "/api/store/v1/checkout/place-order",
            None,
            Some(&token),
            Some(order(stale)),
        )
        .await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
        assert_eq!(r.code(), "cart_changed");
    }
    let placed = send(
        &app,
        Method::POST,
        "/api/store/v1/checkout/place-order",
        None,
        Some(&token),
        Some(order(Some(&revision))),
    )
    .await;
    assert_eq!(placed.status, StatusCode::CREATED, "{}", placed.body);
    let order_id = placed.body["order_id"]
        .as_str()
        .expect("order id")
        .to_owned();

    // The order keeps what was quoted, even after the campaign is deactivated.
    let off = send(
        &app,
        Method::POST,
        &format!("/api/admin/v1/marketing/sales-rules/{rule}/deactivate"),
        Some(&admin),
        None,
        None,
    )
    .await;
    assert!(off.status.is_success(), "{}", off.body);
    let detail = send(
        &app,
        Method::GET,
        &format!("/api/admin/v1/orders/{order_id}"),
        Some(&admin),
        None,
        None,
    )
    .await;
    assert_eq!(detail.status, StatusCode::OK, "{}", detail.body);
    let frozen = &detail.body["items"][0]["cart_reductions"][0];
    assert_eq!(
        frozen["reference_unit_price"]["amount"], "35.00",
        "{}",
        detail.body
    );
    assert_eq!(frozen["resulting_line_amount"]["amount"], "28.00");
}
