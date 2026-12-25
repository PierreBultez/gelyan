//! P1.4a over HTTP, through the real router on `gelyan_app`:
//! - every state-changing customer request needs a storefront `Origin` (`403 origin_not_allowed`);
//! - the session cookie is `__Host-gelyan_customer; Path=/; HttpOnly; Secure; SameSite=Lax`
//!   without `Max-Age`, and every customer answer is `no-store, private`;
//! - registration, reset and tracking-link requests answer the same whatever exists;
//! - the login throttle answers `429` with `Retry-After`;
//! - an account's cart token is useless without the account's session;
//! - the Admin « Clients » list masks the address for operators and actions need the right;
//! - A6: nothing logged at any level (spans, events, SQL) carries an address, a password, a
//!   token or a cookie.

mod shipping_fixture;

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use gelyan_api::{AppState, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::accounts::{AccountKeys, TokenPurpose};
use gelyan_core::{CreateAdminInput, create_admin_user};
use gelyan_payment_bank_transfer::BankTransferProvider;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const ORIGIN: &str = "http://localhost:4200";
const EMAIL: &str = "camille.http@example.test";
const PASSWORD: &str = "Kopang-Granit-2026";
const ADMIN_PASSWORD: &str = "AccountsAdmin!2026";
const GUEST_EMAIL: &str = "guest.parity@example.test";

// ----------------------------------------------------------------------------
// Log capture (A6)
// ----------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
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

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl Captured {
    fn text(&self) -> String {
        self.0
            .lock()
            .map(|v| String::from_utf8_lossy(&v).into_owned())
            .unwrap_or_default()
    }
}

// ----------------------------------------------------------------------------
// HTTP helpers
// ----------------------------------------------------------------------------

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

    fn cookie(&self) -> Option<String> {
        self.headers
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    }

    fn session(&self) -> String {
        self.cookie()
            .and_then(|c| c.split(';').next().map(str::to_owned))
            .expect("session cookie")
    }
}

struct Call<'a> {
    method: Method,
    uri: &'a str,
    origin: Option<&'a str>,
    cookie: Option<&'a str>,
    cart: Option<&'a str>,
    admin: bool,
    body: Option<Value>,
}

impl<'a> Call<'a> {
    fn new(method: Method, uri: &'a str) -> Self {
        Self {
            method,
            uri,
            origin: Some(ORIGIN),
            cookie: None,
            cart: None,
            admin: false,
            body: None,
        }
    }
    fn json(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }
    fn cookie(mut self, cookie: &'a str) -> Self {
        self.cookie = Some(cookie);
        self
    }
    fn origin(mut self, origin: Option<&'a str>) -> Self {
        self.origin = origin;
        self
    }
    fn cart(mut self, token: &'a str) -> Self {
        self.cart = Some(token);
        self
    }
    fn admin(mut self) -> Self {
        self.admin = true;
        self
    }
}

async fn send(app: &axum::Router, call: Call<'_>) -> Reply {
    let mut b = Request::builder().method(call.method).uri(call.uri);
    if let Some(o) = call.origin {
        b = b.header(header::ORIGIN, o);
    }
    if let Some(c) = call.cookie {
        b = b.header(header::COOKIE, c);
    }
    if let Some(t) = call.cart {
        b = b.header("x-cart-token", t);
    }
    if call.admin {
        b = b.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    }
    let request = match call.body {
        Some(body) => b
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => b.body(Body::empty()),
    }
    .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    Reply {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

fn assert_private(r: &Reply) {
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store, private");
    assert_eq!(r.headers[header::REFERRER_POLICY], "no-referrer");
}

async fn open_link(
    pool: &PgPool,
    keys: &AccountKeys,
    email: &str,
    purpose: TokenPurpose,
) -> String {
    let id: Uuid = sqlx::query_scalar(
        "SELECT t.id FROM customer_tokens t JOIN customers c ON c.id = t.customer_id
          WHERE LOWER(c.email) = LOWER($1) AND t.purpose = $2 AND t.consumed_at IS NULL",
    )
    .bind(email)
    .bind(purpose.db_purpose())
    .fetch_one(pool)
    .await
    .expect("open link");
    keys.tokens.issue(purpose, id).expose().to_owned()
}

/// A guest order of `GUEST_EMAIL` (unpaid bank transfer) with its tracking link.
async fn guest_order(pool: &PgPool, keys: &AccountKeys) -> String {
    use gelyan_core::orders::CheckoutAccount;
    let carriers: Vec<Arc<dyn gelyan_ext::ShippingCarrier>> =
        vec![Arc::new(shipping_fixture::TestShipping)];
    let product: Uuid = sqlx::query_scalar(
        "SELECT p.id FROM products p JOIN inventory_items ii ON ii.product_id = p.id
          WHERE p.status = 'active' AND p.product_type = 'simple'
            AND ii.quantity - ii.reserved_qty >= 5 ORDER BY p.id LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .expect("product");
    let token = gelyan_core::add_cart_item(
        pool,
        None,
        None,
        product,
        rust_decimal::Decimal::ONE,
        json!({}),
    )
    .await
    .expect("cart")
    .cart_token
    .expect("token");
    gelyan_core::update_cart_destination(pool, Some(&token), None, "FR", Some("75004"))
        .await
        .expect("destination");
    let cart = gelyan_core::select_cart_shipping_method(
        pool,
        &token,
        "test_shipping",
        "standard",
        &carriers,
        &[],
    )
    .await
    .expect("shipping");
    let address = gelyan_types::Address {
        first_name: "Gaël".to_owned(),
        last_name: "Invité".to_owned(),
        company: None,
        street_line1: "3 rue du Port".to_owned(),
        street_line2: None,
        city: "Brest".to_owned(),
        region: None,
        postcode: "29200".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    };
    gelyan_core::orders::place_order_for_storefront(
        pool,
        &gelyan_core::PlaceOrderInput {
            pricing_revision: None,
            cart_token: token,
            customer_email: GUEST_EMAIL.to_owned(),
            customer_first_name: "Gaël".to_owned(),
            customer_last_name: "Invité".to_owned(),
            billing_address: address.clone(),
            shipping_address: Some(address),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &carriers,
        None,
        &[],
        &CheckoutAccount {
            customer_id: None,
            tracking_key: Some(keys.tokens.clone()),
            coupon_subject_key: None,
        },
    )
    .await
    .expect("guest order")
    .order_number
}

async fn admin_login(app: &axum::Router, email: &str) -> String {
    let r = send(
        app,
        Call::new(Method::POST, "/api/admin/v1/auth/login")
            .admin()
            .origin(None)
            .json(json!({ "email": email, "password": ADMIN_PASSWORD })),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    r.session()
}

// ----------------------------------------------------------------------------
// The contract
// ----------------------------------------------------------------------------

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn customer_http_contract_and_quiet_logs(owner: PgPool) {
    gelyan_core::install_test_catalog(&owner)
        .await
        .expect("demo");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .expect("app pool");
    for (email, role) in [
        ("root-accounts@gelyan.local", "super_admin"),
        ("ops-accounts@gelyan.local", "operator"),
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
    let state =
        AppState::with_payment_provider(pool.clone(), true, Arc::new(BankTransferProvider::demo()));
    let keys = state.accounts.keys().clone();
    let app = build_app_router(state, &[], None);

    // Capture every log line at every level for the whole scenario.
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(captured.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    // --- Origin -------------------------------------------------------------
    let reg = json!({
        "email": EMAIL, "password": PASSWORD, "first_name": "Camille", "last_name": "Dupont"
    });
    for origin in [None, Some("https://evil.example"), Some("null")] {
        let r = send(
            &app,
            Call::new(Method::POST, "/api/store/v1/customer/registrations")
                .origin(origin)
                .json(reg.clone()),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(r.code(), "origin_not_allowed");
        assert_private(&r);
    }

    // --- Registration: policy, generic answer --------------------------------
    let weak = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/registrations").json(
            json!({"email": EMAIL, "password": "Azerty123", "first_name": "C", "last_name": "D"}),
        ),
    )
    .await;
    assert_eq!(weak.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(weak.code(), "password_policy_violation");
    assert_eq!(weak.body["rules"], json!(["common_password"]));

    let first = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/registrations").json(reg.clone()),
    )
    .await;
    assert_eq!(first.status, StatusCode::ACCEPTED);
    assert_private(&first);
    assert!(first.cookie().is_none());
    let again = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/registrations").json(reg.clone()),
    )
    .await;
    assert_eq!((again.status, &again.body), (first.status, &first.body));

    // Unverified: the right password says so, the wrong one does not.
    let unverified = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/sessions")
            .json(json!({"email": EMAIL, "password": PASSWORD})),
    )
    .await;
    assert_eq!(unverified.status, StatusCode::FORBIDDEN);
    assert_eq!(unverified.code(), "email_not_verified");

    // --- Verification opens a session with the right cookie -------------------
    let link = open_link(&pool, &keys, EMAIL, TokenPurpose::EmailVerification).await;
    // The link alone signs nobody in: the account password is required, the link survives.
    let wrong = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/email-verifications")
            .json(json!({ "token": link, "password": "not-the-password-1" })),
    )
    .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.code(), "invalid_credentials");
    assert!(wrong.cookie().is_none());
    let verified = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/email-verifications")
            .json(json!({ "token": link, "password": PASSWORD })),
    )
    .await;
    assert_eq!(verified.status, StatusCode::OK);
    assert_private(&verified);
    let set_cookie = verified.cookie().expect("cookie");
    assert!(set_cookie.starts_with("__Host-gelyan_customer="));
    for attr in ["Path=/", "HttpOnly", "Secure", "SameSite=Lax"] {
        assert!(set_cookie.contains(attr), "{attr}");
    }
    for absent in ["Max-Age", "Expires", "Domain"] {
        assert!(!set_cookie.contains(absent), "{absent}");
    }
    let session = verified.session();
    let replay = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/email-verifications")
            .json(json!({ "token": link, "password": PASSWORD })),
    )
    .await;
    assert_eq!(replay.code(), "token_invalid");

    // --- Profile, addresses -------------------------------------------------
    let me = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/customer/me").cookie(&session),
    )
    .await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["email"], EMAIL);
    assert_private(&me);
    let anon = send(&app, Call::new(Method::GET, "/api/store/v1/customer/me")).await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anon.code(), "authentication_required");

    let address = json!({ "address": {
        "first_name": "Camille", "last_name": "Dupont", "street_line1": "14 Rue de Rivoli",
        "city": "Paris", "postcode": "75004", "country_code": "FR"
    }});
    let created = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/addresses")
            .cookie(&session)
            .json(address.clone()),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.body["is_default_shipping"], true);
    let no_origin = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/addresses")
            .cookie(&session)
            .origin(None)
            .json(address),
    )
    .await;
    assert_eq!(no_origin.code(), "origin_not_allowed");

    // --- Cart: merged at login, useless without the session ---------------------
    let product: Uuid = sqlx::query_scalar(
        "SELECT p.id FROM products p JOIN inventory_items ii ON ii.product_id = p.id
          WHERE p.status = 'active' AND p.product_type = 'simple'
            AND ii.quantity - ii.reserved_qty >= 5 ORDER BY p.id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .expect("product");
    let cart = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/cart/items")
            .json(json!({ "product_id": product, "qty": "2" })),
    )
    .await;
    assert!(cart.status.is_success(), "{:?}", cart.body);
    let guest_token = cart.body["cart_token"].as_str().expect("token").to_owned();
    let signed = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/sessions")
            .cart(&guest_token)
            .json(json!({"email": EMAIL, "password": PASSWORD})),
    )
    .await;
    assert_eq!(signed.status, StatusCode::OK);
    let account_cart = signed.body["cart_token"].as_str().expect("cart").to_owned();
    assert_ne!(account_cart, guest_token);
    let login_session = signed.session();
    let own = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/cart")
            .cart(&account_cart)
            .cookie(&login_session),
    )
    .await;
    assert_eq!(own.status, StatusCode::OK);
    let stolen = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/cart").cart(&account_cart),
    )
    .await;
    assert_eq!(stolen.status, StatusCode::NOT_FOUND);

    // --- Logout -----------------------------------------------------------------
    let out = send(
        &app,
        Call::new(Method::DELETE, "/api/store/v1/customer/sessions/current").cookie(&login_session),
    )
    .await;
    assert_eq!(out.status, StatusCode::OK);
    assert_eq!(out.body["cart_kept"], true);
    assert!(out.cookie().expect("clear").contains("Max-Age=0"));
    let gone = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/customer/me").cookie(&login_session),
    )
    .await;
    assert_eq!(gone.status, StatusCode::UNAUTHORIZED);

    // --- Generic answers (P14A-054) --------------------------------------------
    // Every public request answers the same whatever exists: compare the status, the body and
    // the headers a client could read, then check that only the matching cases queued a message.
    let pending = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/registrations").json(json!({
            "email": "pending.http@example.test", "password": PASSWORD,
            "first_name": "Paul", "last_name": "Attente"
        })),
    )
    .await;
    assert_eq!(pending.status, StatusCode::ACCEPTED);
    let guest_order = guest_order(&pool, &keys).await;
    let queued = |template: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM email_outbox WHERE template_id = $1")
                .bind(template)
                .fetch_one(&pool)
                .await
                .expect("outbox")
        }
    };
    let (resets_before, links_before) = (
        queued("password_reset").await,
        queued("guest_tracking_link").await,
    );
    let cases = [
        (
            "/api/store/v1/customer/password-resets",
            json!({"email": EMAIL}),
        ),
        (
            "/api/store/v1/customer/password-resets",
            json!({"email": "pending.http@example.test"}),
        ),
        (
            "/api/store/v1/customer/password-resets",
            json!({"email": "nobody@example.test"}),
        ),
        (
            "/api/store/v1/order-tracking/links",
            json!({"order_number": guest_order.as_str(), "email": GUEST_EMAIL}),
        ),
        (
            "/api/store/v1/order-tracking/links",
            json!({"order_number": guest_order.as_str(), "email": EMAIL}),
        ),
        (
            "/api/store/v1/order-tracking/links",
            json!({"order_number": "ORD-0000-000000", "email": GUEST_EMAIL}),
        ),
    ];
    let mut reference: Option<(StatusCode, Value, Vec<Option<String>>)> = None;
    for (uri, body) in cases {
        let r = send(&app, Call::new(Method::POST, uri).json(body)).await;
        let headers = [
            header::CACHE_CONTROL,
            header::CONTENT_TYPE,
            header::REFERRER_POLICY,
            header::SET_COOKIE,
            header::RETRY_AFTER,
        ]
        .iter()
        .map(|h| {
            r.headers
                .get(h)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        })
        .collect::<Vec<_>>();
        assert_eq!(r.status, StatusCode::ACCEPTED, "{uri}");
        assert_eq!(r.body, json!({"status": "accepted"}), "{uri}");
        assert_eq!(headers[3], None, "{uri}: no cookie");
        match &reference {
            None => reference = Some((r.status, r.body.clone(), headers)),
            Some((status, body, seen)) => {
                assert_eq!(
                    (&r.status, &r.body, &headers),
                    (status, body, seen),
                    "{uri}"
                );
            }
        }
    }
    assert_eq!(
        queued("password_reset").await - resets_before,
        2,
        "both existing accounts get a reset link (spec §11), the unknown address nothing"
    );
    assert_eq!(
        queued("guest_tracking_link").await - links_before,
        1,
        "only the order's own address gets a tracking link"
    );

    let lookup = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/order-tracking/lookup")
            .json(json!({"token": "not-a-real-link"})),
    )
    .await;
    assert_eq!(lookup.status, StatusCode::NOT_FOUND);
    assert_eq!(lookup.code(), "tracking_link_invalid");
    assert_private(&lookup);
    // The nominal path too (A6): a real link opens the order and stays out of the logs.
    let link_id: Uuid = sqlx::query_scalar(
        "SELECT t.id FROM order_tracking_tokens t JOIN orders o ON o.id = t.order_id
          WHERE o.order_number = $1 AND t.revoked_at IS NULL",
    )
    .bind(&guest_order)
    .fetch_one(&pool)
    .await
    .expect("tracking link");
    let tracking = keys
        .tokens
        .issue(TokenPurpose::OrderTracking, link_id)
        .expose()
        .to_owned();
    let tracked = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/order-tracking/lookup")
            .json(json!({ "token": tracking })),
    )
    .await;
    assert_eq!(tracked.status, StatusCode::OK);
    assert_eq!(tracked.body["order_number"], json!(guest_order));
    assert_private(&tracked);

    // --- Throttle -----------------------------------------------------------
    for _ in 0..5 {
        let r = send(
            &app,
            Call::new(Method::POST, "/api/store/v1/customer/sessions")
                .json(json!({"email": EMAIL, "password": "Not-The-Password-1"})),
        )
        .await;
        assert_eq!(r.code(), "invalid_credentials");
    }
    let blocked = send(
        &app,
        Call::new(Method::POST, "/api/store/v1/customer/sessions")
            .json(json!({"email": EMAIL, "password": PASSWORD})),
    )
    .await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(blocked.code(), "too_many_attempts");
    let retry: u64 = blocked.headers[header::RETRY_AFTER]
        .to_str()
        .expect("retry")
        .parse()
        .expect("seconds");
    assert!((61..=120).contains(&retry));

    // --- Admin « Clients » ----------------------------------------------------
    let ops = admin_login(&app, "ops-accounts@gelyan.local").await;
    let list = send(
        &app,
        Call::new(Method::GET, "/api/admin/v1/customers?q=camille")
            .admin()
            .origin(None)
            .cookie(&ops),
    )
    .await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    assert_eq!(list.body["can_manage"], false);
    let row = &list.body["customers"][0];
    assert_eq!(row["email_masked"], true);
    assert_ne!(row["email"], EMAIL);
    let id = row["id"].as_str().expect("id").to_owned();
    let actions = format!("/api/admin/v1/customers/{id}/actions");
    let refused = send(
        &app,
        Call::new(Method::POST, &actions)
            .admin()
            .origin(None)
            .cookie(&ops)
            .json(json!({"action": "revoke_sessions"})),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let root = admin_login(&app, "root-accounts@gelyan.local").await;
    let detail = send(
        &app,
        Call::new(Method::GET, &format!("/api/admin/v1/customers/{id}"))
            .admin()
            .origin(None)
            .cookie(&root),
    )
    .await;
    assert_eq!(detail.body["customer"]["email"], EMAIL);
    assert_eq!(detail.body["addresses"].as_array().map(Vec::len), Some(1));
    let done = send(
        &app,
        Call::new(Method::POST, &actions)
            .admin()
            .origin(None)
            .cookie(&root)
            .json(json!({"action": "revoke_sessions"})),
    )
    .await;
    assert_eq!(done.status, StatusCode::OK);
    assert_eq!(
        done.body,
        json!({"outcome": "done", "reset_available_at": null})
    );
    let me = send(
        &app,
        Call::new(Method::GET, "/api/store/v1/customer/me").cookie(&session),
    )
    .await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED, "revoked by the Admin");

    // --- A6: the logs carry none of it -----------------------------------------
    drop(_guard);
    let logs = captured.text();
    assert!(
        logs.contains("customer account registered"),
        "capture works"
    );
    let session_value = session.split_once('=').map(|(_, v)| v).unwrap_or_default();
    let login_value = login_session
        .split_once('=')
        .map(|(_, v)| v)
        .unwrap_or_default();
    for secret in [
        EMAIL,
        "camille.http",
        PASSWORD,
        "Not-The-Password-1",
        "Azerty123",
        ADMIN_PASSWORD,
        link.as_str(),
        session_value,
        login_value,
        guest_token.as_str(),
        account_cart.as_str(),
        tracking.as_str(),
        GUEST_EMAIL,
        "pending.http@example.test",
        "ops-accounts@gelyan.local",
    ] {
        assert!(!secret.is_empty());
        assert!(
            !logs.contains(secret),
            "a log line carries a secret ({} chars)",
            secret.len()
        );
    }
}
