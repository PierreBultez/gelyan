//! P1.3e over HTTP: connection settings, message follow-up and signed callbacks through the
//! real router, on a `gelyan_app` pool and against the local KulaMail stand-in.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, Response, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::mail::kulamail::{KulamailClient, KulamailEmailTransport, KulamailService};
use gelyan_core::mail::{MailJobHandler, MailService};
use gelyan_core::withdrawals::{Declaration, submit};
use gelyan_core::{
    AsyncJobHandler, ClaimedAsyncJob, ConfigService, CreateAdminInput, MasterKey, complete_job,
    create_admin_user, install_test_catalog,
};
use gelyan_ext::{GelyanBuilder, NoopSearchEngine};
use serde_json::{Value, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

#[allow(dead_code)]
#[path = "../../gelyan-core/tests/kulamail_acceptance/stub.rs"]
mod stub;
use stub::{SendAnswer, Stub, callback};

const SEND_KEY: &str = "ml_live_send_key_000001";
const FULL_KEY: &str = "ml_live_full_key_000001";
const SECRET: &str = "whsec_synthetic_secret_000001";
const BASE: &str = "/api/admin/v1/mail/kulamail";

struct Http {
    app: axum::Router,
    cookie: String,
}

impl Http {
    async fn raw(
        &self,
        method: Method,
        uri: &str,
        csrf: bool,
        body: Option<Value>,
    ) -> Response<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, &self.cookie);
        if csrf {
            builder = builder.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
        }
        let request = match body {
            Some(body) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string())),
            None => builder.body(Body::empty()),
        }
        .unwrap();
        self.app.clone().oneshot(request).await.unwrap()
    }

    /// Admin call. Every answer is private and free of any credential.
    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let response = self.raw(method, uri, true, body).await;
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "no-store",
            "{uri}"
        );
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        for secret in [
            SEND_KEY,
            FULL_KEY,
            SECRET,
            "whsec_",
            "controle@example.invalid",
        ] {
            assert!(!text.contains(secret), "{uri} returned a private value");
        }
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn login(app: &axum::Router, email: &str) -> Self {
        let anonymous = Self {
            app: app.clone(),
            cookie: String::new(),
        };
        let response = anonymous
            .raw(
                Method::POST,
                "/api/admin/v1/auth/login",
                true,
                Some(json!({"email": email, "password": "SyntheticPassword!2026"})),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        Self {
            app: app.clone(),
            cookie,
        }
    }
}

async fn runtime_pool(owner: &PgPool) -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .unwrap()
}

async fn deliver(pool: &PgPool, mail: &Arc<MailService>, email: Uuid) {
    let (id, queue, job_type, payload, attempts, max_attempts, locked_at): (
        Uuid,
        String,
        String,
        Value,
        i32,
        i32,
        OffsetDateTime,
    ) = sqlx::query_as(
        "UPDATE async_jobs SET status = 'processing', attempts = attempts + 1, locked_at = now()
         WHERE id = (SELECT active_job_id FROM email_outbox WHERE id = $1)
         RETURNING id, queue, job_type, payload, attempts, max_attempts, locked_at",
    )
    .bind(email)
    .fetch_one(pool)
    .await
    .unwrap();
    let job = ClaimedAsyncJob {
        id,
        queue,
        job_type,
        payload,
        attempts,
        max_attempts,
        locked_at,
    };
    MailJobHandler::new(mail.clone())
        .handle(&job)
        .await
        .unwrap();
    complete_job(pool, &job).await.unwrap();
}

async fn declare(pool: &PgPool, email: &str) -> (Uuid, Uuid) {
    let receipt = submit(
        pool,
        Uuid::new_v4(),
        Declaration {
            given_name: "Léa".into(),
            family_name: "Martin".into(),
            submitted_order_reference: "Commande inconnue".into(),
            receipt_email: email.into(),
            requested_items: None,
            reason: None,
        },
    )
    .await
    .unwrap();
    let email_id =
        sqlx::query_scalar("SELECT id FROM email_outbox WHERE payload ->> 'withdrawal_id' = $1")
            .bind(receipt.case_reference.to_string())
            .fetch_one(pool)
            .await
            .unwrap();
    (receipt.case_reference, email_id)
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn kulamail_settings_feedback_and_decisions(owner: PgPool) {
    let pool = runtime_pool(&owner).await;
    install_test_catalog(&pool).await.unwrap();
    for (email, role) in [
        ("admin-kula@gelyan.local", "admin"),
        ("ops-kula@gelyan.local", "operator"),
    ] {
        create_admin_user(
            &pool,
            &CreateAdminInput {
                email: email.into(),
                password: "SyntheticPassword!2026".into(),
                first_name: "Camille".into(),
                last_name: role.into(),
                role_code: role.into(),
            },
        )
        .await
        .unwrap();
    }
    let stub = Stub::start().await;
    stub.add_key(SEND_KEY, "SENDING_ACCESS", "space_live", false);
    stub.add_key(FULL_KEY, "FULL_ACCESS", "space_live", false);

    let registry = Arc::new(
        GelyanBuilder::new()
            .with_search_engine(Arc::new(NoopSearchEngine))
            .build()
            .unwrap(),
    );
    let config = Arc::new(
        ConfigService::new_with_metadata(
            pool.clone(),
            MasterKey::generate(),
            gelyan_core::core_config_sections_with_metadata(),
        )
        .unwrap(),
    );
    let kula = Arc::new(KulamailService::new(
        pool.clone(),
        config.clone(),
        KulamailClient::loopback_stub(&stub.origin).unwrap(),
        false,
    ));
    let mail = Arc::new(MailService::new(
        pool.clone(),
        config.clone(),
        Arc::new(
            GelyanBuilder::new()
                .with_email_transport(Arc::new(KulamailEmailTransport::new(kula.clone())))
                .build()
                .unwrap(),
        ),
        false,
        None,
    ));
    let state = AppState::new(
        pool.clone(),
        registry,
        config,
        AppStateConfig {
            cookie_secure: false,
            ..AppStateConfig::default()
        },
    )
    .with_kulamail(kula);
    let app = build_app_router(state, &[], None);
    let admin = Http::login(&app, "admin-kula@gelyan.local").await;
    let ops = Http::login(&app, "ops-kula@gelyan.local").await;
    let (entity, store): (Uuid, Uuid) = sqlx::query_as(
        "SELECT ch.legal_entity_id, s.id FROM stores s JOIN channels ch ON ch.id = s.channel_id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    let save = async |updates: Value| {
        admin
            .call(
                Method::PUT,
                "/api/admin/v1/config/values",
                Some(json!({"scope_type": "global", "updates": updates})),
            )
            .await
    };
    let (status, _) = save(json!([
        {"module_id": "core_mail", "path": "sender_email", "value": "boutique@exemple.test"},
        {"module_id": "core_mail", "path": "links_base_url", "value": "https://boutique.example"}
    ]))
    .await;
    assert_eq!(status, StatusCode::OK);
    let choose = json!([{"module_id": "core_mail", "path": "transport", "value": "kulamail"}]);
    let (status, problem) = save(choose.clone()).await;
    assert_eq!(
        (status, problem["type"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("urn:gelyan:error:kulamail_not_ready")
        )
    );

    // Connect, test, activate.
    let connect = json!({"legal_entity_id": entity, "mode": "live", "send_key": SEND_KEY});
    let response = admin
        .raw(
            Method::POST,
            &format!("{BASE}/connections"),
            false,
            Some(connect.clone()),
        )
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN, "anti-CSRF header");
    let (status, view) = admin
        .call(
            Method::POST,
            &format!("{BASE}/connections"),
            Some(connect.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(view["status"], "draft");
    let id = view["id"].as_str().unwrap().to_owned();
    let at = |action: &str| format!("{BASE}/connections/{id}/{action}");
    let (status, problem) = admin
        .call(Method::POST, &at("test"), Some(json!({"store_id": store})))
        .await;
    assert_eq!(
        (status, problem["type"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("urn:gelyan:error:test_recipient_required")
        )
    );
    let (status, view) = admin
        .call(
            Method::POST,
            &at("test"),
            Some(json!({"store_id": store, "recipient": "controle@example.invalid"})),
        )
        .await;
    assert_eq!(
        (status, &view["last_test"]["outcome"]),
        (StatusCode::OK, &json!("accepted"))
    );
    let (status, _) = admin
        .call(
            Method::PUT,
            &at("webhook-secret"),
            Some(json!({"secret": SECRET})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, view) = admin
        .call(Method::POST, &at("activate"), Some(json!({})))
        .await;
    assert_eq!(
        (status, &view["status"]),
        (StatusCode::OK, &json!("active"))
    );
    assert_eq!(save(choose).await.0, StatusCode::OK);
    let callback_path = view["callback_path"].as_str().unwrap().to_owned();

    // An operator neither reads nor changes the connection, nor decides on a message.
    let (case, email) = declare(&pool, "cliente@example.invalid").await;
    for (method, uri, body) in [
        (Method::GET, BASE.to_owned(), None),
        (Method::POST, format!("{BASE}/connections"), Some(connect)),
        (Method::PUT, at("send-key"), Some(json!({"key": SEND_KEY}))),
        (Method::PUT, at("full-key"), Some(json!({"key": FULL_KEY}))),
        (
            Method::PUT,
            at("webhook-secret"),
            Some(json!({"secret": SECRET})),
        ),
        (
            Method::POST,
            at("webhook"),
            Some(json!({"public_origin": "https://boutique.example"})),
        ),
        (Method::GET, at("domains"), None),
        (Method::POST, at("domains/verify"), None),
        (Method::POST, at("test"), Some(json!({"store_id": store}))),
        (Method::POST, at("activate"), Some(json!({}))),
        (Method::POST, at("retire"), None),
        (
            Method::POST,
            format!("/api/admin/v1/mail/outbox/{email}/check"),
            None,
        ),
        (
            Method::POST,
            format!("/api/admin/v1/mail/outbox/{email}/close"),
            Some(json!({"basis": "handled_otherwise", "revision": ""})),
        ),
    ] {
        let (status, problem) = ops.call(method, &uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(
            problem["type"], "urn:gelyan:error:insufficient_role",
            "{uri}"
        );
    }

    // Signed callback on the public route, without a session.
    deliver(&pool, &mail, email).await;
    let message = stub.message_to("cliente@example.invalid");
    let (signature, body) = callback(
        SECRET,
        "evt_http",
        "email.bounced",
        ("space_live", true),
        &message,
        OffsetDateTime::now_utc(),
        Some("HARD"),
    );
    let post = async |path: &str, signature: Option<&str>, body: Vec<u8>| {
        let mut builder = Request::builder().method(Method::POST).uri(path);
        if let Some(signature) = signature {
            builder = builder.header("Mailler-Signature", signature);
        }
        app.clone()
            .oneshot(builder.body(Body::from(body)).unwrap())
            .await
            .unwrap()
            .status()
    };
    assert_eq!(
        post(&callback_path, None, body.clone()).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(&callback_path, Some("t=1,v1=00"), body.clone()).await,
        StatusCode::UNAUTHORIZED
    );
    let unknown = format!("/api/webhooks/v1/kulamail/{}", Uuid::new_v4());
    assert_eq!(
        post(&unknown, Some(&signature), body.clone()).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(&callback_path, Some(&signature), vec![b' '; 65 * 1024]).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    for _ in 0..2 {
        assert_eq!(
            post(&callback_path, Some(&signature), body.clone()).await,
            StatusCode::NO_CONTENT
        );
    }
    let events: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM kulamail_events WHERE source = 'callback'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events.len(), 1);
    gelyan_core::mail::kulamail::feedback::process_event(&pool, events[0])
        .await
        .unwrap();

    // The queue shows what is known, and closes the alert without changing it.
    let (_, list) = admin
        .call(
            Method::GET,
            "/api/admin/v1/mail/outbox?attention=true&state=bounced",
            None,
        )
        .await;
    assert_eq!(list["total"], 1);
    assert_eq!(list["items"][0]["state_reason"], "permanent");
    assert_eq!(list["items"][0]["context"]["withdrawal_id"], json!(case));
    let (status, _) = admin
        .call(Method::GET, "/api/admin/v1/mail/outbox?state=read", None)
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let item = format!("/api/admin/v1/mail/outbox/{email}");
    let (_, detail) = admin.call(Method::GET, &item, None).await;
    assert_eq!(detail["actions"]["can_retry"], false);
    // A refused receipt is handed over another way from its case, never just closed.
    assert_eq!(detail["actions"]["close_bases"], json!([]));
    let (status, problem) = admin
        .call(Method::POST, &format!("{item}/check"), None)
        .await;
    assert_eq!(
        (status, problem["type"].as_str()),
        (
            StatusCode::CONFLICT,
            Some("urn:gelyan:error:full_access_required")
        )
    );
    let (status, _) = admin
        .call(
            Method::POST,
            &format!("{item}/close"),
            Some(json!({"basis": "not_received_by_provider", "revision": detail["revision"]})),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    for (revision, code) in [
        (json!("stale"), "delivery_changed"),
        (detail["revision"].clone(), "not_closable"),
    ] {
        let (status, problem) = admin
            .call(
                Method::POST,
                &format!("{item}/close"),
                Some(json!({"basis": "handled_otherwise", "revision": revision})),
            )
            .await;
        assert_eq!(
            (status, problem["type"].as_str()),
            (
                StatusCode::CONFLICT,
                Some(format!("urn:gelyan:error:{code}").as_str())
            )
        );
    }

    // Alternative handoff of the receipt, at its actual date.
    let handoffs = format!("/api/admin/v1/withdrawals/{case}/receipt-handoffs");
    let (status, _) = admin
        .call(
            Method::POST,
            &handoffs,
            Some(json!({"channel": "post", "handed_at": "2020-01-01T10:00:00Z", "evidence": "Recommandé"})),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "before the filing"
    );
    let now = OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let (status, _) = admin
        .call(
            Method::POST,
            &handoffs,
            Some(json!({"channel": "post", "handed_at": now, "evidence": "Recommandé"})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, file) = admin
        .call(
            Method::GET,
            &format!("/api/admin/v1/withdrawals/{case}"),
            None,
        )
        .await;
    assert_eq!(file["summary"]["receipt_state"], "bounced");
    assert_eq!(file["summary"]["receipt_needs_attention"], false);
    assert_eq!(file["handoffs"][0]["actor_name"], "Camille admin");
    assert!(
        file["receipt_text"]
            .as_str()
            .unwrap()
            .contains(&case.to_string())
    );

    // A blocked address stays blocked: no retry, only another way to inform the customer.
    stub.script(SendAnswer::Suppress);
    let (_, blocked) = declare(&pool, "bloquee@example.invalid").await;
    deliver(&pool, &mail, blocked).await;
    let item = format!("/api/admin/v1/mail/outbox/{blocked}");
    let (_, detail) = admin.call(Method::GET, &item, None).await;
    assert_eq!(detail["item"]["state"], "blocked");
    assert_eq!(detail["actions"]["can_retry"], false);
    assert_eq!(detail["actions"]["close_bases"], json!([]));
    let (status, problem) = admin
        .call(Method::POST, &format!("{item}/retry"), Some(json!({})))
        .await;
    assert_eq!(
        (status, problem["type"].as_str()),
        (
            StatusCode::CONFLICT,
            Some("urn:gelyan:error:recipient_refused")
        )
    );

    // The status lookup works once the optional key is stored.
    let (status, view) = admin
        .call(Method::PUT, &at("full-key"), Some(json!({"key": FULL_KEY})))
        .await;
    assert_eq!(
        (status, &view["full_key_stored"]),
        (StatusCode::OK, &json!(true))
    );
    let (status, detail) = admin
        .call(Method::POST, &format!("{item}/check"), None)
        .await;
    assert_eq!(
        (status, &detail["last_check_code"]),
        (StatusCode::OK, &json!("found"))
    );
    let (status, _) = admin.call(Method::POST, &at("retire"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "still in use");
    let (_, overview) = admin.call(Method::GET, BASE, None).await;
    assert_eq!(overview["connections"].as_array().unwrap().len(), 1);
    assert_eq!(overview["demo_mode"], false);
}

/// Without the integration, its routes answer clearly and everything else keeps working.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn callbacks_are_unavailable_until_the_integration_starts(owner: PgPool) {
    let pool = runtime_pool(&owner).await;
    let registry = Arc::new(GelyanBuilder::new().build().unwrap());
    let config = Arc::new(ConfigService::from_registry(
        pool.clone(),
        MasterKey::generate(),
        &registry,
    ));
    let app = build_app_router(
        AppState::new(pool, registry, config, AppStateConfig::default()),
        &[],
        None,
    );
    let status = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/webhooks/v1/kulamail/{}", Uuid::new_v4()))
                .header("Mailler-Signature", "t=1,v1=00")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

/// P13E-034: a flood of callbacks is refused before the storage, the same way for a known and an
/// unknown address, and the other routes keep answering.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn callbacks_have_their_own_rate_limit(owner: PgPool) {
    let pool = runtime_pool(&owner).await;
    let registry = Arc::new(GelyanBuilder::new().build().unwrap());
    let config = Arc::new(ConfigService::from_registry(
        pool.clone(),
        MasterKey::generate(),
        &registry,
    ));
    let app = build_app_router(
        AppState::new(
            pool,
            registry,
            config,
            AppStateConfig {
                callback_max_per_min: 2,
                ..AppStateConfig::default()
            },
        ),
        &[],
        None,
    );
    let token = Uuid::new_v4().to_string();
    let call = async |method: Method, uri: String| {
        app.clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("Mailler-Signature", "t=1,v1=00")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap()
    };
    let uri = format!("/api/webhooks/v1/kulamail/{token}");
    for _ in 0..2 {
        let status = call(Method::POST, uri.clone()).await.status();
        assert_ne!(status, StatusCode::TOO_MANY_REQUESTS);
    }
    let refused = call(Method::POST, uri).await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(refused.headers().contains_key(header::RETRY_AFTER));
    let body = to_bytes(refused.into_body(), 1 << 16).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("urn:gelyan:error:rate_limited") && !text.contains(&token));
    let status = call(Method::GET, "/health".to_owned()).await.status();
    assert_ne!(status, StatusCode::TOO_MANY_REQUESTS);
}
