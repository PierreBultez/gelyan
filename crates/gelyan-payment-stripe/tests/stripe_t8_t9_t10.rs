use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use gelyan_api::{
    ApiModuleExtension, AppState, AppStateConfig, build_storefront_router_with_extensions,
};
use gelyan_core::mail::core_mail_config_section_with_metadata;
use gelyan_core::mail::outbox::JOB_TYPE_EMAIL_DELIVER;
use gelyan_core::mail::service::{MailJobHandler, MailService};
use gelyan_core::mail::settings::{
    CONFIG_MAIL_SENDER_EMAIL, CONFIG_MAIL_TRANSPORT, MAIL_MODULE_ID,
};
use gelyan_core::{
    AsyncWorker, ConfigService, CreatePaymentAttemptInput, ExpireOrderOutcome,
    IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS, JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY,
    JOB_TYPE_STRIPE_EXECUTE_REFUND, JOB_TYPE_STRIPE_EXPIRE_SESSION, MasterKey,
    PaymentAnomalyAlertHandler, PlaceOrderInput, WebhookProcessOutcome, WorkerConfig,
    WorkerStepOutcome, add_cart_item, cancel_order, create_order_payment_attempt,
    create_order_payment_attempt_with_clock, expire_unpaid_order, install_test_catalog,
    place_order, place_order_with_phase2_clock, process_stripe_webhook_event_in_tx,
};
use gelyan_ext::{CaptureEmailTransport, EmailTransport, GelyanBuilder, GelyanModule};
use gelyan_payment_stripe::{
    StripeConfig, StripeExecuteRefundHandler, StripeExpireSessionHandler, StripePaymentProvider,
    StripeWebhookExtension, parse_stripe_webhook_event, sign_stripe_webhook_payload,
};
use gelyan_types::{Address, GelyanError, ProblemDetails};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use tokio::net::TcpListener;
use tokio::sync::{Barrier, Mutex};
use tower::ServiceExt;
use uuid::Uuid;

/// Build a pool where EVERY connection runs `SET ROLE gelyan_app`, so the code under test is
/// exercised with the least-privilege runtime grants (`checkout-and-payment-state-machine.md §8`).
async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("failed to build gelyan_app pool")
}

const TEST_SECRET_KEY: &str = "sk_test_gelyan_mock_secret";
const TEST_WEBHOOK_SECRET: &str = "whsec_test_gelyan_mock_webhook";

/// Mail dispatch handler wired to the capture transport in demo mode (zero external
/// connections), so workers under test can run the `email.deliver` jobs that
/// `place_order` enqueues atomically.
async fn capture_mail_handler(app: &PgPool) -> Arc<MailJobHandler> {
    let capture = Arc::new(CaptureEmailTransport::new());
    let config = Arc::new(
        ConfigService::new_with_metadata(
            app.clone(),
            MasterKey::generate(),
            vec![core_mail_config_section_with_metadata()],
        )
        .expect("config service"),
    );
    for (path, value) in [
        (CONFIG_MAIL_SENDER_EMAIL, json!("no-reply@kopang.test")),
        (CONFIG_MAIL_TRANSPORT, json!("capture")),
    ] {
        sqlx::query(
            r#"INSERT INTO config_values (scope_type, module_id, path, value_json)
               VALUES ('global', $1, $2, $3)
               ON CONFLICT (scope_type, COALESCE(scope_id, '00000000-0000-0000-0000-000000000000'::uuid), module_id, path)
               DO UPDATE SET value_json = EXCLUDED.value_json"#,
        )
        .bind(MAIL_MODULE_ID)
        .bind(path)
        .bind(value)
        .execute(app)
        .await
        .expect("insert mail config");
    }
    let mail_registry = Arc::new(
        GelyanBuilder::new()
            .with_email_transport(capture.clone() as Arc<dyn EmailTransport>)
            .build()
            .expect("mail registry"),
    );
    let service = Arc::new(MailService::new(
        app.clone(),
        config,
        mail_registry,
        true,
        None,
    ));
    Arc::new(MailJobHandler::new(service))
}

#[derive(Debug, Clone)]
struct MockSessionRecord {
    id: String,
    url: String,
    status: String,
    payment_status: String,
    amount_total: i64,
    currency: String,
    expires_at: Option<i64>,
    payment_intent_id: String,
    idempotency_key: String,
}

#[derive(Debug, Clone)]
struct MockRefundRecord {
    id: String,
    payment_intent: Option<String>,
    amount: i64,
}

#[derive(Default)]
struct MockStripeState {
    next_session_seq: u64,
    next_refund_seq: u64,
    create_delay_ms: u64,
    /// When set, `POST /v1/checkout/sessions` waits for a permit before answering: lets a test hold
    /// the winning retry in-flight (Step D) until the concurrent loser has been rejected.
    create_gate: Option<Arc<tokio::sync::Semaphore>>,
    sessions_by_id: HashMap<String, MockSessionRecord>,
    sessions_by_idem: HashMap<String, String>,
    refunds_by_idem: HashMap<String, MockRefundRecord>,
    /// Chronological audit log of Stripe calls (e.g. `"create:cs_test_1"`, `"expire:cs_test_1"`).
    events: Vec<String>,
    /// `line_items[0][price_data][product_data][name]` of every create request, in order (`m8`).
    line_item_names: Vec<String>,
}

struct MockStripeServer {
    base_url: String,
    state: Arc<Mutex<MockStripeState>>,
}

impl MockStripeServer {
    async fn start() -> Self {
        let state = Arc::new(Mutex::new(MockStripeState::default()));
        let app = Router::new()
            .route("/v1/checkout/sessions", post(mock_create_session))
            .route("/v1/checkout/sessions/{id}", get(mock_get_session))
            .route(
                "/v1/checkout/sessions/{id}/expire",
                post(mock_expire_session),
            )
            .route("/v1/refunds", post(mock_create_refund))
            .with_state(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock Stripe listener");
        let addr = listener.local_addr().expect("mock local_addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Self {
            base_url: format!("http://{addr}"),
            state,
        }
    }

    fn provider(&self) -> Arc<StripePaymentProvider> {
        let cfg = StripeConfig {
            enabled: true,
            title: "Carte bancaire (Stripe)".to_owned(),
            publishable_key: "pk_test_gelyan_mock".to_owned(),
            secret_key: TEST_SECRET_KEY.to_owned(),
            webhook_secret: TEST_WEBHOOK_SECRET.to_owned(),
            api_base_url: self.base_url.clone(),
            session_expiry_minutes: 35,
            order_expiry_buffer_minutes: 5,
            max_reservation_minutes: 120,
            demo_mode: true,
        };
        Arc::new(StripePaymentProvider::new(cfg).expect("valid mock StripeConfig"))
    }
}

fn parse_form(body: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in body.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        }
    }
    map
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn mock_create_session(
    State(state): State<Arc<Mutex<MockStripeState>>>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {TEST_SECRET_KEY}") {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(
                json!({ "error": { "type": "authentication_error", "message": "bad key" } }),
            ),
        );
    }

    let idem_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let params = parse_form(&body);
    let amount_total = params
        .get("line_items[0][price_data][unit_amount]")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let currency = params
        .get("line_items[0][price_data][currency]")
        .cloned()
        .unwrap_or_else(|| "eur".to_owned());
    let expires_at = params.get("expires_at").and_then(|s| s.parse::<i64>().ok());
    let line_item_name = params
        .get("line_items[0][price_data][product_data][name]")
        .cloned()
        .unwrap_or_default();

    let (delay_ms, gate) = {
        let guard = state.lock().await;
        (guard.create_delay_ms, guard.create_gate.clone())
    };
    if delay_ms > 0 {
        tokio::time::sleep(StdDuration::from_millis(delay_ms)).await;
    }
    if let Some(gate) = gate {
        gate.acquire().await.expect("create gate closed").forget();
    }

    let mut guard = state.lock().await;
    guard.line_item_names.push(line_item_name);
    if !idem_key.is_empty()
        && let Some(existing_id) = guard.sessions_by_idem.get(&idem_key).cloned()
        && let Some(rec) = guard.sessions_by_id.get(&existing_id).cloned()
    {
        guard.events.push(format!("replay:{}:{}", rec.id, idem_key));
        return (
            StatusCode::OK,
            axum::Json(json!({
                "id": rec.id,
                "url": rec.url,
                "status": rec.status,
                "payment_status": rec.payment_status,
                "amount_total": rec.amount_total,
                "currency": rec.currency,
                "expires_at": rec.expires_at,
                "payment_intent": rec.payment_intent_id,
            })),
        );
    }

    guard.next_session_seq += 1;
    let seq = guard.next_session_seq;
    let id = format!("cs_test_{seq}");
    let pi_id = format!("pi_test_{seq}");
    let url = format!("https://checkout.stripe.test/c/pay/{id}");
    let rec = MockSessionRecord {
        id: id.clone(),
        url: url.clone(),
        status: "open".to_owned(),
        payment_status: "unpaid".to_owned(),
        amount_total,
        currency: currency.clone(),
        expires_at,
        payment_intent_id: pi_id.clone(),
        idempotency_key: idem_key.clone(),
    };
    if !idem_key.is_empty() {
        guard.sessions_by_idem.insert(idem_key.clone(), id.clone());
    }
    guard.sessions_by_id.insert(id.clone(), rec);
    guard.events.push(format!("create:{id}:{idem_key}"));

    (
        StatusCode::OK,
        axum::Json(json!({
            "id": id,
            "url": url,
            "status": "open",
            "payment_status": "unpaid",
            "amount_total": amount_total,
            "currency": currency,
            "expires_at": expires_at,
            "payment_intent": pi_id,
        })),
    )
}

async fn mock_get_session(
    State(state): State<Arc<Mutex<MockStripeState>>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let guard = state.lock().await;
    if let Some(rec) = guard.sessions_by_id.get(&id) {
        (
            StatusCode::OK,
            axum::Json(json!({
                "id": rec.id,
                "url": rec.url,
                "status": rec.status,
                "payment_status": rec.payment_status,
                "amount_total": rec.amount_total,
                "currency": rec.currency,
                "expires_at": rec.expires_at,
                "payment_intent": rec.payment_intent_id,
            })),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            axum::Json(
                json!({ "error": { "type": "invalid_request_error", "message": "not found" } }),
            ),
        )
    }
}

async fn mock_expire_session(
    State(state): State<Arc<Mutex<MockStripeState>>>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let mut guard = state.lock().await;
    if let Some(rec) = guard.sessions_by_id.get_mut(&id) {
        if rec.status == "complete" || rec.payment_status == "paid" {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({
                    "error": {
                        "type": "invalid_request_error",
                        "code": "checkout_session_already_complete",
                        "message": "Checkout Session is already complete"
                    }
                })),
            );
        }
        rec.status = "expired".to_owned();
        let rec_clone = rec.clone();
        guard.events.push(format!("expire:{id}"));
        (
            StatusCode::OK,
            axum::Json(json!({
                "id": rec_clone.id,
                "url": rec_clone.url,
                "status": rec_clone.status,
                "payment_status": rec_clone.payment_status,
                "amount_total": rec_clone.amount_total,
                "currency": rec_clone.currency,
                "expires_at": rec_clone.expires_at,
                "payment_intent": rec_clone.payment_intent_id,
            })),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            axum::Json(
                json!({ "error": { "type": "invalid_request_error", "message": "not found" } }),
            ),
        )
    }
}

async fn mock_create_refund(
    State(state): State<Arc<Mutex<MockStripeState>>>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let idem_key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let params = parse_form(&body);
    let amount = params
        .get("amount")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let payment_intent = params.get("payment_intent").cloned();

    let mut guard = state.lock().await;
    if !idem_key.is_empty()
        && let Some(existing) = guard.refunds_by_idem.get(&idem_key).cloned()
    {
        return (
            StatusCode::OK,
            axum::Json(json!({
                "id": existing.id,
                "status": "succeeded",
                "amount": existing.amount,
            })),
        );
    }

    guard.next_refund_seq += 1;
    let id = format!("re_test_{}", guard.next_refund_seq);
    let rec = MockRefundRecord {
        id: id.clone(),
        payment_intent,
        amount,
    };
    if !idem_key.is_empty() {
        guard.refunds_by_idem.insert(idem_key.clone(), rec);
    }
    guard.events.push(format!("refund:{id}:{idem_key}"));

    (
        StatusCode::OK,
        axum::Json(json!({
            "id": id,
            "status": "succeeded",
            "amount": amount,
        })),
    )
}

fn fr_address() -> Address {
    Address {
        first_name: "Camille".to_owned(),
        last_name: "Durand".to_owned(),
        company: None,
        street_line1: "12 Rue du Commerce".to_owned(),
        street_line2: None,
        city: "Lyon".to_owned(),
        postcode: "69002".to_owned(),
        region: Some("Auvergne-Rhône-Alpes".to_owned()),
        country_code: "FR".to_owned(),
        phone: None,
    }
}

async fn setup_cart_and_input(pool: &PgPool, qty: i64) -> (Uuid, PlaceOrderInput) {
    let demo = install_test_catalog(pool).await.expect("install demo data");
    let product_id = demo.demo_product_id;

    let cart = add_cart_item(pool, None, None, product_id, Decimal::from(qty), json!({}))
        .await
        .expect("add item to cart");
    let cart_token = cart.cart_token.expect("cart token");

    let input = PlaceOrderInput {
        pricing_revision: None,
        cart_token,
        customer_email: "stripe.shopper@example.test".to_owned(),
        customer_first_name: "Camille".to_owned(),
        customer_last_name: "Durand".to_owned(),
        billing_address: fr_address(),
        shipping_address: Some(fr_address()),
        buyer_company_name: None,
        buyer_siren: None,
        buyer_vat_number: None,
        payment_provider_code: "stripe".to_owned(),
        terms_accepted: true,
        terms_version: "v1.0-fr".to_owned(),
        expected_grand_total: cart.cart.grand_total,
    };
    (product_id, input)
}

fn build_webhook_router(pool: PgPool, provider: Arc<StripePaymentProvider>) -> Router {
    let mut schemas = gelyan_core::core_config_sections();
    schemas.extend(provider.config_sections());
    let config_service =
        Arc::new(ConfigService::new(pool.clone(), MasterKey::generate(), schemas).expect("cfg"));
    let registry = Arc::new(
        GelyanBuilder::new()
            .register_module(provider.clone())
            .register_payment_provider(provider.clone())
            .build()
            .expect("registry"),
    );
    let state = AppState::new(
        pool,
        registry,
        config_service,
        AppStateConfig {
            demo_mode: true,
            ..AppStateConfig::default()
        },
    );
    let ext = StripeWebhookExtension::new(provider);
    let exts: [&dyn ApiModuleExtension; 1] = [&ext];
    build_storefront_router_with_extensions(state, &exts)
}

async fn post_signed_webhook(router: &Router, payload: &serde_json::Value) -> StatusCode {
    let body = serde_json::to_vec(payload).expect("serialize webhook");
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let sig = sign_stripe_webhook_payload(TEST_WEBHOOK_SECRET, now, &body).expect("sign");
    let req = Request::builder()
        .method("POST")
        .uri("/api/webhooks/v1/stripe")
        .header("content-type", "application/json")
        .header("stripe-signature", sig)
        .body(Body::from(body))
        .expect("build request");
    let resp = router.clone().oneshot(req).await.expect("oneshot webhook");
    resp.status()
}

fn completed_session_event(
    event_id: &str,
    session_id: &str,
    payment_intent_id: &str,
    order_id: Uuid,
    attempt_number: i32,
    amount_minor: i64,
    currency: &str,
) -> serde_json::Value {
    json!({
        "id": event_id,
        "type": "checkout.session.completed",
        "data": {
            "object": {
                "id": session_id,
                "payment_status": "paid",
                "amount_total": amount_minor,
                "currency": currency,
                "payment_intent": payment_intent_id,
                "metadata": {
                    "order_id": order_id.to_string(),
                    "attempt_number": attempt_number.to_string(),
                }
            }
        }
    })
}

#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn t8a_webhook_replay_3x_sequential_and_concurrent_and_hmac_rejection(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (_, input) = setup_cart_and_input(&pool, 1).await;

    let placed = place_order(&pool, &input, provider.as_ref())
        .await
        .expect("place Stripe order");
    assert!(
        placed
            .redirect_url
            .as_deref()
            .is_some_and(|u| u.contains("cs_test_1")),
        "PlaceOrder must return Stripe Checkout redirect_url"
    );

    // Check Idempotency-Key & expires_at recorded on mock Stripe.
    {
        let st = mock.state.lock().await;
        let rec = st
            .sessions_by_id
            .get("cs_test_1")
            .expect("cs_test_1 created");
        assert_eq!(
            rec.idempotency_key,
            format!("order:{}:attempt:1", placed.order_id)
        );
        let order_exp = placed
            .expires_at
            .expect("order expires_at")
            .unix_timestamp();
        let sess_exp = rec.expires_at.expect("session expires_at");
        assert!(
            sess_exp <= order_exp - 5 * 60,
            "session.expires_at ({sess_exp}) must be <= order.expires_at - 5 min ({})",
            order_exp - 5 * 60
        );
    }

    let router = build_webhook_router(pool.clone(), provider.clone());
    let amount_minor = placed.grand_total.to_minor_units(2).expect("minor units");
    let event = completed_session_event(
        "evt_t8a_replay_1",
        "cs_test_1",
        "pi_test_1",
        placed.order_id,
        1,
        amount_minor,
        "eur",
    );
    let body = serde_json::to_vec(&event).expect("json");

    // 1. Invalid HMAC signature, stale timestamp, and missing header ALL return the same
    //    generic client detail (`m9`: exact reason stays in server logs only).
    for (label, sig_header) in [
        ("invalid digest", Some("t=1750000000,v1=deadbeef")),
        ("stale timestamp", Some("t=1000,v1=deadbeef")),
        ("missing header", None),
    ] {
        let mut req_builder = Request::builder()
            .method("POST")
            .uri("/api/webhooks/v1/stripe")
            .header("content-type", "application/json");
        if let Some(sig) = sig_header {
            req_builder = req_builder.header("stripe-signature", sig);
        }
        let bad_req = req_builder.body(Body::from(body.clone())).expect("bad req");
        let bad_resp = router.clone().oneshot(bad_req).await.expect("bad oneshot");
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST, "{label}");
        let bad_bytes = axum::body::to_bytes(bad_resp.into_body(), 16 * 1024)
            .await
            .expect("read body");
        let problem: ProblemDetails = serde_json::from_slice(&bad_bytes).expect("RFC 9457 problem");
        assert_eq!(
            problem.problem_type, "urn:gelyan:error:invalid_webhook_signature",
            "{label}"
        );
        assert_eq!(
            problem.detail.as_deref(),
            Some("invalid Stripe webhook signature"),
            "{label}: webhook rejection must not leak exact failure cause"
        );
    }

    // 2. Concurrent 3x delivery behind a Barrier.
    let barrier = Arc::new(Barrier::new(3));
    let mut handles = Vec::new();
    for _ in 0..3 {
        let r = router.clone();
        let ev = event.clone();
        let b = barrier.clone();
        handles.push(tokio::spawn(async move {
            b.wait().await;
            post_signed_webhook(&r, &ev).await
        }));
    }
    for h in handles {
        assert_eq!(h.await.expect("join"), StatusCode::OK);
    }

    // 3. Plus 2 more sequential replays -> still 200 OK and single transition.
    for _ in 0..2 {
        assert_eq!(post_signed_webhook(&router, &event).await, StatusCode::OK);
    }

    let order: (String, String, Decimal, Decimal, Option<OffsetDateTime>) = sqlx::query_as(
        "SELECT order_status, payment_status, total_paid, grand_total, expires_at FROM orders WHERE id = $1",
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("fetch order");
    assert_eq!(order.0, "confirmed");
    assert_eq!(order.1, "paid");
    assert_eq!(order.2, order.3);
    assert!(order.4.is_none());

    let webhook_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM webhook_events WHERE provider_code = 'stripe' AND external_event_id = 'evt_t8a_replay_1' AND processed_at IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .expect("count webhook_events");
    assert_eq!(webhook_count, 1);

    let paid_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs WHERE job_type = 'order.paid' AND payload->>'order_id' = $1",
    )
    .bind(placed.order_id.to_string())
    .fetch_one(&pool)
    .await
    .expect("count order.paid jobs");
    assert_eq!(paid_jobs, 1);
}

#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn t8b_webhook_mid_transaction_rollback_allows_clean_redelivery(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (_, input) = setup_cart_and_input(&pool, 1).await;

    let placed = place_order(&pool, &input, provider.as_ref())
        .await
        .expect("place Stripe order");
    let amount_minor = placed.grand_total.to_minor_units(2).expect("minor units");
    let event_json = completed_session_event(
        "evt_t8b_rollback_1",
        "cs_test_1",
        "pi_test_1",
        placed.order_id,
        1,
        amount_minor,
        "eur",
    );
    let raw = serde_json::to_vec(&event_json).expect("json");
    let parsed = parse_stripe_webhook_event(&raw).expect("parse event");

    // Simulate mid-transaction failure before COMMIT: process inside tx, then ROLLBACK.
    {
        let mut tx = pool.begin().await.expect("begin tx");
        let outcome = process_stripe_webhook_event_in_tx(&mut tx, &parsed)
            .await
            .expect("process in tx");
        assert_eq!(
            outcome,
            WebhookProcessOutcome::Captured {
                order_id: placed.order_id
            }
        );
        tx.rollback().await.expect("rollback tx");
    }

    // Both `webhook_events` and `orders` MUST have rolled back together.
    let wh_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM webhook_events WHERE external_event_id = 'evt_t8b_rollback_1'",
    )
    .fetch_one(&pool)
    .await
    .expect("count");
    assert_eq!(wh_count, 0);

    let pre: (String, String) =
        sqlx::query_as("SELECT order_status, payment_status FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&pool)
            .await
            .expect("fetch pre");
    assert_eq!(pre.0, "pending");
    assert_eq!(pre.1, "pending");

    // Redeliver the exact same signed webhook -> succeeds cleanly with zero dropped payment.
    let router = build_webhook_router(pool.clone(), provider.clone());
    assert_eq!(
        post_signed_webhook(&router, &event_json).await,
        StatusCode::OK
    );

    let post: (String, String, Decimal, Decimal) = sqlx::query_as(
        "SELECT order_status, payment_status, total_paid, grand_total FROM orders WHERE id = $1",
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("fetch post");
    assert_eq!(post.0, "confirmed");
    assert_eq!(post.1, "paid");
    assert_eq!(post.2, post.3);
}

#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn t9a_card_declined_concurrent_retries_expire_prior_and_succeed(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (product_id, input) = setup_cart_and_input(&pool, 2).await;

    let placed = place_order(&pool, &input, provider.as_ref())
        .await
        .expect("place Stripe order");
    let router = build_webhook_router(pool.clone(), provider.clone());

    // 1. Card declined (`payment_intent.payment_failed`) on attempt 1.
    let declined = json!({
        "id": "evt_t9a_decline_1",
        "type": "payment_intent.payment_failed",
        "data": {
            "object": {
                "id": "pi_test_1",
                "last_payment_error": { "decline_code": "insufficient_funds" },
                "metadata": {
                    "order_id": placed.order_id.to_string(),
                    "attempt_number": "1",
                }
            }
        }
    });
    assert_eq!(
        post_signed_webhook(&router, &declined).await,
        StatusCode::OK
    );

    let after_decline: (String, String) =
        sqlx::query_as("SELECT order_status, payment_status FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&pool)
            .await
            .expect("fetch after decline");
    assert_eq!(after_decline.0, "pending");
    assert_eq!(after_decline.1, "failed");

    let reserved: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("reserved");
    assert_eq!(
        reserved,
        Decimal::from(2),
        "stock must remain reserved until expires_at"
    );

    // 2. Two concurrent retry requests behind a Barrier -> exactly 1 wins, 1 gets 409 payment_attempt_in_progress.
    // The winner is HELD inside Stripe session creation (Step D, its `'pending'` slot already
    // allocated) until the loser has been answered, so both requests deterministically overlap
    // in-flight even on a loaded machine. (Without the hold, a late second request could start
    // after the first one fully completed: it would then legitimately expire `cs_test_2` and open
    // attempt 3 — sequential retries, not the concurrency case this test asserts.)
    let create_gate = Arc::new(tokio::sync::Semaphore::new(0));
    mock.state.lock().await.create_gate = Some(create_gate.clone());
    let barrier = Arc::new(Barrier::new(2));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    for _ in 0..2 {
        let p = pool.clone();
        let prov = provider.clone();
        let b = barrier.clone();
        let tx = tx.clone();
        let retry_in = CreatePaymentAttemptInput {
            order_id: placed.order_id,
            tracking_token: placed.tracking_token.clone(),
            payment_provider_code: "stripe".to_owned(),
            success_url: None,
            cancel_url: None,
        };
        tokio::spawn(async move {
            b.wait().await;
            let _ = tx.send(create_order_payment_attempt(&p, &retry_in, prov.as_ref()).await);
        });
    }
    drop(tx);

    let mut successes = Vec::new();
    let mut conflicts = 0usize;
    // The loser answers while the winner is still held in Stripe session creation.
    let first = tokio::time::timeout(StdDuration::from_secs(10), rx.recv())
        .await
        .expect("loser answers while the winner is held in-flight")
        .expect("first result");
    match first {
        Err(GelyanError::Conflict { code, .. }) if code == "payment_attempt_in_progress" => {
            conflicts += 1;
        }
        Err(other) => panic!("unexpected retry error: {other:?}"),
        Ok(_) => panic!("the first answer must be the rejected concurrent loser"),
    }
    create_gate.add_permits(1);
    let second = tokio::time::timeout(StdDuration::from_secs(10), rx.recv())
        .await
        .expect("winner completes once released")
        .expect("second result");
    match second {
        Ok(out) => successes.push(out),
        Err(other) => panic!("unexpected retry error: {other:?}"),
    }
    mock.state.lock().await.create_gate = None;

    assert_eq!(successes.len(), 1, "exactly one concurrent retry must win");
    assert_eq!(
        conflicts, 1,
        "concurrent loser must get 409 payment_attempt_in_progress"
    );

    let won = &successes[0];
    assert_eq!(won.attempt_number, 2);
    assert_eq!(won.provider_transaction_id.as_deref(), Some("cs_test_2"));

    // Verify `cs_test_1` was expired strictly BEFORE `cs_test_2` was created with Idempotency-Key attempt:2.
    {
        let st = mock.state.lock().await;
        let idx_expire_1 = st
            .events
            .iter()
            .position(|e| e == "expire:cs_test_1")
            .expect("cs_test_1 must be expired");
        let idx_create_2 = st
            .events
            .iter()
            .position(|e| e == &format!("create:cs_test_2:order:{}:attempt:2", placed.order_id))
            .expect("cs_test_2 must be created with attempt:2 idempotency key");
        assert!(
            idx_expire_1 < idx_create_2,
            "cs_test_1 must be expired BEFORE cs_test_2 is created: {:?}",
            st.events
        );
    }

    let att1_status: String = sqlx::query_scalar(
        "SELECT status FROM order_payments WHERE order_id = $1 AND attempt_number = 1",
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("attempt 1 status");
    assert_eq!(att1_status, "voided");

    // 3. Deliver `checkout.session.completed` for `cs_test_2` -> order confirmed & paid!
    let amount_minor = placed.grand_total.to_minor_units(2).expect("minor");
    let ok_ev = completed_session_event(
        "evt_t9a_capture_2",
        "cs_test_2",
        "pi_test_2",
        placed.order_id,
        2,
        amount_minor,
        "eur",
    );
    assert_eq!(post_signed_webhook(&router, &ok_ev).await, StatusCode::OK);

    let final_order: (String, String) =
        sqlx::query_as("SELECT order_status, payment_status FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&pool)
            .await
            .expect("final order");
    assert_eq!(final_order.0, "confirmed");
    assert_eq!(final_order.1, "paid");
}

#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn t9b_phase2_drift_aligns_expiry_and_enforces_max_reservation_cap(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (_, input) = setup_cart_and_input(&pool, 1).await;

    // Simulate 6-minute Phase-2 delay (`remaining = 40 - 5 - 6 = 29 min < 31 min`).
    let phase2_now = OffsetDateTime::now_utc() + Duration::minutes(6);
    let placed = place_order_with_phase2_clock(&pool, &input, provider.as_ref(), phase2_now)
        .await
        .expect("place order with 6m Phase 2 drift");

    let order_exp = placed
        .expires_at
        .expect("order expires_at")
        .unix_timestamp();
    let sess_exp = {
        let st = mock.state.lock().await;
        st.sessions_by_id
            .get("cs_test_1")
            .expect("cs_test_1")
            .expires_at
            .expect("session expires_at")
    };
    assert!(
        sess_exp >= phase2_now.unix_timestamp() + 31 * 60 - 1,
        "session.expires_at must satisfy Stripe >= 31 min minimum"
    );
    assert!(
        sess_exp <= order_exp - 5 * 60 + 1,
        "session.expires_at must NEVER outlive orders.expires_at - buffer"
    );

    // Push simulated clock past `max_reservation_minutes` (120m): retry must fail with 409 order_expiry_window_exhausted!
    let created_at: OffsetDateTime =
        sqlx::query_scalar("SELECT created_at FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&pool)
            .await
            .expect("created_at");
    // Move order expires_at slightly beyond `late_now` so order isn't expired yet,
    // while `late_now + 31 + 5 > created_at + 120`.
    let late_now = created_at + Duration::minutes(95);
    let fake_exp = late_now + Duration::minutes(10);
    sqlx::query("UPDATE orders SET expires_at = $1 WHERE id = $2")
        .bind(fake_exp)
        .bind(placed.order_id)
        .execute(&pool)
        .await
        .expect("bump expires_at for cap test");

    let retry_in = CreatePaymentAttemptInput {
        order_id: placed.order_id,
        tracking_token: placed.tracking_token,
        payment_provider_code: "stripe".to_owned(),
        success_url: None,
        cancel_url: None,
    };
    let cap_err = create_order_payment_attempt_with_clock(
        &pool,
        &retry_in,
        provider.as_ref(),
        Some(late_now),
        IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(cap_err, GelyanError::Conflict { ref code, .. } if code == "order_expiry_window_exhausted"),
        "expected order_expiry_window_exhausted, got {cap_err:?}"
    );
}

#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn t9c_stale_in_flight_attempt_recovery_replays_same_idempotency_key(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (_, input) = setup_cart_and_input(&pool, 1).await;

    let placed = place_order(&pool, &input, provider.as_ref())
        .await
        .expect("place order");

    // Simulate crash right after Stripe created `cs_test_1` and BEFORE TX 3 persisted it:
    // row stays `'pending'` with `provider_transaction_id IS NULL`. A recorded PSP id is frozen by
    // `trg_order_payments_immutability` (Lot D, M9), so the owner briefly lifts the guard.
    let mut fixture = migrator_pool.begin().await.expect("begin fixture");
    sqlx::query("ALTER TABLE order_payments DISABLE TRIGGER trg_order_payments_immutability")
        .execute(&mut *fixture)
        .await
        .expect("disable guard");
    sqlx::query(
        "UPDATE order_payments SET provider_transaction_id = NULL, updated_at = now() WHERE order_id = $1 AND attempt_number = 1",
    )
    .bind(placed.order_id)
    .execute(&mut *fixture)
    .await
    .expect("simulate pre-TX3 crash");
    sqlx::query("ALTER TABLE order_payments ENABLE TRIGGER trg_order_payments_immutability")
        .execute(&mut *fixture)
        .await
        .expect("enable guard");
    fixture.commit().await.expect("commit fixture");

    let retry_in = CreatePaymentAttemptInput {
        order_id: placed.order_id,
        tracking_token: placed.tracking_token.clone(),
        payment_provider_code: "stripe".to_owned(),
        success_url: None,
        cancel_url: None,
    };

    // 1. Immediate retry (within 60s threshold) -> 409 payment_attempt_in_progress.
    let immediate_err = create_order_payment_attempt_with_clock(
        &pool,
        &retry_in,
        provider.as_ref(),
        Some(OffsetDateTime::now_utc() + Duration::seconds(10)),
        IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(immediate_err, GelyanError::Conflict { ref code, .. } if code == "payment_attempt_in_progress"),
        "expected 409 payment_attempt_in_progress, got {immediate_err:?}"
    );

    // 2. Retry after IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS -> replays attempt_number = 1 with SAME key,
    // receiving the exact same `cs_test_1` from mock Stripe and persisting it cleanly with 0 new rows!
    let recovered = create_order_payment_attempt_with_clock(
        &pool,
        &retry_in,
        provider.as_ref(),
        Some(OffsetDateTime::now_utc() + Duration::seconds(IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS + 5)),
        IN_FLIGHT_ATTEMPT_STALE_AFTER_SECS,
    )
    .await
    .expect("stale recovery must succeed");

    assert_eq!(recovered.attempt_number, 1);
    assert_eq!(
        recovered.provider_transaction_id.as_deref(),
        Some("cs_test_1")
    );

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM order_payments WHERE order_id = $1")
        .bind(placed.order_id)
        .fetch_one(&pool)
        .await
        .expect("count attempts");
    assert_eq!(rows, 1, "stale recovery must create 0 new attempt rows");

    let persisted_cs: Option<String> = sqlx::query_scalar(
        "SELECT provider_transaction_id FROM order_payments WHERE order_id = $1 AND attempt_number = 1",
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("fetch persisted cs");
    assert_eq!(persisted_cs.as_deref(), Some("cs_test_1"));
}

#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn t10a_late_webhook_after_expiration_queues_and_executes_auto_refund(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (product_id, input) = setup_cart_and_input(&pool, 2).await;

    let placed = place_order(&pool, &input, provider.as_ref())
        .await
        .expect("place order");

    // Force unpaid order expiration & release reserved stock.
    sqlx::query("UPDATE orders SET expires_at = now() - interval '1 minute' WHERE id = $1")
        .bind(placed.order_id)
        .execute(&pool)
        .await
        .expect("force expiry");

    let exp_outcome = expire_unpaid_order(&pool, placed.order_id)
        .await
        .expect("expire order");
    assert_eq!(exp_outcome, ExpireOrderOutcome::Expired);

    let reserved_after_exp: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("reserved after exp");
    assert_eq!(reserved_after_exp, Decimal::ZERO);

    // Late `checkout.session.completed` arrives AFTER expiration.
    let router = build_webhook_router(pool.clone(), provider.clone());
    let amount_minor = placed.grand_total.to_minor_units(2).expect("minor");
    let late_ev = completed_session_event(
        "evt_t10a_late_1",
        "cs_test_1",
        "pi_test_1",
        placed.order_id,
        1,
        amount_minor,
        "eur",
    );
    assert_eq!(post_signed_webhook(&router, &late_ev).await, StatusCode::OK);

    // Order MUST remain `canceled` and stock MUST remain released!
    let order: (String, String, Decimal) =
        sqlx::query_as("SELECT order_status, payment_status, total_paid FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&pool)
            .await
            .expect("fetch order");
    assert_eq!(order.0, "canceled");
    assert_eq!(order.2, Decimal::ZERO);

    let reserved_after_late: Decimal = sqlx::query_scalar(
        "SELECT reserved_qty FROM inventory_items WHERE product_id = $1 AND source_code = 'default'",
    )
    .bind(product_id)
    .fetch_one(&pool)
    .await
    .expect("reserved after late");
    assert_eq!(reserved_after_late, Decimal::ZERO);

    // Verify `payment_refunds` row inserted (`credit_memo_id IS NULL`, `status = 'pending'`).
    let refund: (Uuid, Option<Uuid>, String, Decimal, serde_json::Value) = sqlx::query_as(
        r#"
        SELECT pr.id, pr.credit_memo_id, pr.status, pr.amount, pr.metadata
        FROM payment_refunds pr
        JOIN order_payments op ON op.id = pr.order_payment_id
        WHERE op.order_id = $1
        "#,
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("payment_refunds row");
    assert!(refund.1.is_none());
    assert_eq!(refund.2, "pending");
    assert_eq!(refund.3, placed.grand_total.amount);
    assert_eq!(
        refund.4.get("reason").and_then(|v| v.as_str()),
        Some("late_webhook_after_expiry")
    );

    // Run `AsyncWorker` to drain `stripe.expire_session`, `stripe.execute_refund`, and `admin.alert_payment_anomaly`.
    let registry = GelyanBuilder::new().build().expect("reg");
    let worker = AsyncWorker::new(
        pool.clone(),
        WorkerConfig {
            poll_interval: StdDuration::from_millis(10),
            ..WorkerConfig::default()
        },
        &registry,
    )
    .with_handler(
        JOB_TYPE_STRIPE_EXECUTE_REFUND,
        Arc::new(StripeExecuteRefundHandler::new(
            pool.clone(),
            provider.clone(),
        )),
    )
    .with_handler(
        JOB_TYPE_STRIPE_EXPIRE_SESSION,
        Arc::new(StripeExpireSessionHandler::new(
            pool.clone(),
            provider.clone(),
        )),
    )
    .with_handler(
        JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY,
        Arc::new(PaymentAnomalyAlertHandler::new(pool.clone())),
    )
    .with_handler(JOB_TYPE_EMAIL_DELIVER, capture_mail_handler(&pool).await);

    let mut completed_types = Vec::new();
    for _ in 0..10 {
        match worker.process_one().await.expect("process_one") {
            WorkerStepOutcome::Completed { job_type, .. } => completed_types.push(job_type),
            WorkerStepOutcome::Idle => break,
            other => panic!("unexpected worker step outcome: {other:?}"),
        }
    }
    assert!(completed_types.contains(&JOB_TYPE_STRIPE_EXECUTE_REFUND.to_owned()));
    assert!(completed_types.contains(&JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY.to_owned()));
    assert!(completed_types.contains(&JOB_TYPE_STRIPE_EXPIRE_SESSION.to_owned()));

    // Verify `payment_refunds` transitioned to `'succeeded'` with `re_test_1` and idempotency key `refund:{id}`!
    let updated_refund: (String, Option<String>) =
        sqlx::query_as("SELECT status, provider_refund_id FROM payment_refunds WHERE id = $1")
            .bind(refund.0)
            .fetch_one(&pool)
            .await
            .expect("updated refund");
    assert_eq!(updated_refund.0, "succeeded");
    assert_eq!(updated_refund.1.as_deref(), Some("re_test_1"));

    {
        let st = mock.state.lock().await;
        let expected_key = format!("refund:{}", refund.0);
        let rec = st
            .refunds_by_idem
            .get(&expected_key)
            .expect("refund called with exact Idempotency-Key");
        assert_eq!(rec.amount, amount_minor);
        assert_eq!(rec.payment_intent.as_deref(), Some("pi_test_1"));
    }
}

#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn t10b_duplicate_overpayment_on_paid_order_auto_refunds_without_inflating_total_paid(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (_, input) = setup_cart_and_input(&pool, 1).await;

    let placed = place_order(&pool, &input, provider.as_ref())
        .await
        .expect("place order");
    let router = build_webhook_router(pool.clone(), provider.clone());
    let amount_minor = placed.grand_total.to_minor_units(2).expect("minor");

    // 1. First session captures normally.
    let ev1 = completed_session_event(
        "evt_t10b_cap_1",
        "cs_test_1",
        "pi_test_1",
        placed.order_id,
        1,
        amount_minor,
        "eur",
    );
    assert_eq!(post_signed_webhook(&router, &ev1).await, StatusCode::OK);

    // 2. Duplicate second captured session arrives on the ALREADY-PAID order.
    let ev2 = completed_session_event(
        "evt_t10b_overpay_2",
        "cs_test_duplicate_2",
        "pi_test_duplicate_2",
        placed.order_id,
        2,
        amount_minor,
        "eur",
    );
    assert_eq!(post_signed_webhook(&router, &ev2).await, StatusCode::OK);

    // `orders.total_paid` MUST NEVER exceed `orders.grand_total`!
    let order: (String, String, Decimal, Decimal) = sqlx::query_as(
        "SELECT order_status, payment_status, total_paid, grand_total FROM orders WHERE id = $1",
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("order");
    assert_eq!(order.0, "confirmed");
    assert_eq!(order.1, "paid");
    assert_eq!(order.2, order.3);

    let refund: (Uuid, String, Decimal, serde_json::Value) = sqlx::query_as(
        r#"
        SELECT pr.id, pr.status, pr.amount, pr.metadata
        FROM payment_refunds pr
        JOIN order_payments op ON op.id = pr.order_payment_id
        WHERE op.order_id = $1
        "#,
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("overpayment refund row");
    assert_eq!(refund.1, "pending");
    assert_eq!(refund.2, placed.grand_total.amount);
    assert_eq!(
        refund.3.get("reason").and_then(|v| v.as_str()),
        Some("overpayment")
    );

    // Drain worker -> refund executed & marked succeeded.
    let registry = GelyanBuilder::new().build().expect("reg");
    let worker = AsyncWorker::new(pool.clone(), WorkerConfig::default(), &registry)
        .with_handler(
            JOB_TYPE_STRIPE_EXECUTE_REFUND,
            Arc::new(StripeExecuteRefundHandler::new(
                pool.clone(),
                provider.clone(),
            )),
        )
        .with_handler(
            JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY,
            Arc::new(PaymentAnomalyAlertHandler::new(pool.clone())),
        );
    for _ in 0..10 {
        if matches!(
            worker.process_one().await.expect("worker"),
            WorkerStepOutcome::Idle
        ) {
            break;
        }
    }

    let final_status: String =
        sqlx::query_scalar("SELECT status FROM payment_refunds WHERE id = $1")
            .bind(refund.0)
            .fetch_one(&pool)
            .await
            .expect("refund status");
    assert_eq!(final_status, "succeeded");

    let alert_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs WHERE job_type = $1 AND status = 'completed'",
    )
    .bind(JOB_TYPE_ADMIN_ALERT_PAYMENT_ANOMALY)
    .fetch_one(&pool)
    .await
    .expect("alert count");
    assert_eq!(alert_count, 1);
}

fn retry_input(
    order_id: Uuid,
    tracking_token: &str,
    provider_code: &str,
) -> CreatePaymentAttemptInput {
    CreatePaymentAttemptInput {
        order_id,
        tracking_token: tracking_token.to_owned(),
        payment_provider_code: provider_code.to_owned(),
        success_url: None,
        cancel_url: None,
    }
}

/// `C1`: a Checkout Session completed with an asynchronous method (`status = complete`,
/// `payment_status = unpaid`) must NEVER be reconciled as paid, and no duplicate session opens.
#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn c1_async_processing_session_blocks_retry_without_marking_paid(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (_, input) = setup_cart_and_input(&pool, 1).await;
    let placed = place_order(&pool, &input, provider.as_ref())
        .await
        .expect("place Stripe order");

    {
        let mut st = mock.state.lock().await;
        let rec = st.sessions_by_id.get_mut("cs_test_1").expect("cs_test_1");
        rec.status = "complete".to_owned();
        rec.payment_status = "unpaid".to_owned();
    }

    let err = create_order_payment_attempt(
        &pool,
        &retry_input(placed.order_id, &placed.tracking_token, "stripe"),
        provider.as_ref(),
    )
    .await
    .expect_err("processing async payment must block retry");
    assert!(
        matches!(err, GelyanError::Conflict { ref code, .. } if code == "payment_processing"),
        "got {err:?}"
    );

    let (order_status, payment_status, total_paid): (String, String, Decimal) =
        sqlx::query_as("SELECT order_status, payment_status, total_paid FROM orders WHERE id = $1")
            .bind(placed.order_id)
            .fetch_one(&pool)
            .await
            .expect("order");
    assert_eq!(order_status, "pending");
    assert_eq!(payment_status, "pending");
    assert_eq!(total_paid, Decimal::ZERO);
    let attempts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM order_payments WHERE order_id = $1")
            .bind(placed.order_id)
            .fetch_one(&pool)
            .await
            .expect("attempts");
    assert_eq!(attempts, 1, "no duplicate session/attempt may be opened");
}

/// `M2` + `M3`: foreign redirect URLs and cross-provider retries are refused BEFORE any prior
/// Checkout Session is expired at the PSP.
#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn m2_m3_retry_rejects_foreign_redirect_and_cross_provider_before_touching_stripe(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (_, input) = setup_cart_and_input(&pool, 1).await;
    let placed = place_order(&pool, &input, provider.as_ref())
        .await
        .expect("place Stripe order");

    let mut phishing = retry_input(placed.order_id, &placed.tracking_token, "stripe");
    phishing.success_url = Some("https://evil.example/phish".to_owned());
    let err = create_order_payment_attempt(&pool, &phishing, provider.as_ref())
        .await
        .expect_err("foreign success_url must be refused");
    assert!(
        matches!(err, GelyanError::Validation { ref code, .. } if code == "invalid_redirect_url"),
        "got {err:?}"
    );

    let bank = gelyan_payment_bank_transfer::BankTransferProvider::demo();
    let err = create_order_payment_attempt(
        &pool,
        &retry_input(placed.order_id, &placed.tracking_token, "bank_transfer"),
        &bank,
    )
    .await
    .expect_err("cross-provider retry must be refused");
    // Since `m10` (Lot H) an offline provider is refused even earlier, before the order is read:
    // bank transfer has no hosted session to retry. The `M3` mismatch guard between two hosted
    // providers stays covered in `gelyan-core/tests/review_lot_h_robustness.rs`.
    assert!(
        matches!(err, GelyanError::Validation { ref code, .. } if code == "payment_provider_not_retryable"),
        "got {err:?}"
    );

    let st = mock.state.lock().await;
    assert!(
        !st.events.iter().any(|e| e.starts_with("expire:")),
        "no session may be expired by a refused retry: {:?}",
        st.events
    );
}

/// `M1`: if the order is canceled while the retry is creating its Stripe session, TX 3 must
/// not attach the session to the voided attempt, and the orphan session is expired immediately.
#[sqlx::test(migrations = "../gelyan-core/migrations")]
async fn m1_cancel_during_inflight_retry_expires_orphan_session(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    let (_, input) = setup_cart_and_input(&pool, 1).await;
    let placed = place_order(&pool, &input, provider.as_ref())
        .await
        .expect("place Stripe order");

    mock.state.lock().await.create_delay_ms = 400;
    let retry_pool = pool.clone();
    let retry_provider = provider.clone();
    let retry = retry_input(placed.order_id, &placed.tracking_token, "stripe");
    let handle = tokio::spawn(async move {
        create_order_payment_attempt(&retry_pool, &retry, retry_provider.as_ref()).await
    });

    tokio::time::sleep(StdDuration::from_millis(200)).await;
    cancel_order(
        &pool,
        placed.order_id,
        Some("Canceled during payment"),
        None,
    )
    .await
    .expect("cancel while retry in flight");

    let err = handle
        .await
        .expect("join")
        .expect_err("retry must fail once the order is canceled");
    assert!(
        matches!(err, GelyanError::Conflict { ref code, .. } if code == "order_not_retryable"),
        "got {err:?}"
    );

    let attached: Option<String> = sqlx::query_scalar(
        "SELECT provider_transaction_id FROM order_payments WHERE order_id = $1 AND attempt_number = 2",
    )
    .bind(placed.order_id)
    .fetch_one(&pool)
    .await
    .expect("attempt 2");
    assert!(
        attached.is_none(),
        "orphan session must never be attached to a voided attempt"
    );

    let st = mock.state.lock().await;
    assert!(
        st.events.iter().any(|e| e == "expire:cs_test_2"),
        "orphan cs_test_2 must be expired immediately: {:?}",
        st.events
    );
}

/// `m8`: the Stripe Checkout line label follows `PaymentInitiationContext::store_locale`.
#[tokio::test]
async fn m8_checkout_line_label_is_localized_from_store_locale() {
    use gelyan_ext::{PaymentInitiationContext, PaymentProvider};
    use gelyan_types::{CurrencyCode, Money};

    let mock = MockStripeServer::start().await;
    let provider = mock.provider();
    for (locale, order_number) in [("fr-FR", "ORD-2026-000101"), ("en-GB", "ORD-2026-000102")] {
        let ctx = PaymentInitiationContext {
            order_id: Uuid::new_v4(),
            order_number: order_number.to_owned(),
            channel_id: Uuid::new_v4(),
            store_id: Uuid::new_v4(),
            store_locale: locale.to_owned(),
            customer_email: "client@example.test".to_owned(),
            attempt_number: 1,
            grand_total: Money::new(Decimal::new(4990, 2), CurrencyCode::EUR),
            currency_minor_units: 2,
            session_expires_at_unix: None,
            success_url: None,
            cancel_url: None,
        };
        provider
            .initiate_payment(&ctx)
            .await
            .expect("mock Stripe session creation succeeds");
    }
    let names = mock.state.lock().await.line_item_names.clone();
    assert_eq!(
        names,
        vec![
            "Commande ORD-2026-000101".to_owned(),
            "Order ORD-2026-000102".to_owned()
        ]
    );
}
