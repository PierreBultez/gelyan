//! P1.3c over HTTP: storefront filing answers the same whatever exists, capability tokens only
//! travel in bodies, every privacy response is `no-store` + `no-referrer`, private export
//! objects are never served by `/media`, and the Admin console requires a privacy grant that
//! only the deployment owner manages — exercised through the real router on `gelyan_app`.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use gelyan_api::{AppState, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::{CreateAdminInput, create_admin_user};
use gelyan_payment_bank_transfer::BankTransferProvider;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Value,
}

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> Reply {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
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
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Reply {
        status,
        headers,
        body,
    }
}

async fn login(app: &axum::Router, email: &str, password: &str) -> String {
    let reply = app
        .clone()
        .oneshot(
            Request::post("/api/admin/v1/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                .body(Body::from(
                    json!({ "email": email, "password": password }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    reply.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

fn assert_private(reply: &Reply) {
    assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(reply.headers[header::REFERRER_POLICY], "no-referrer");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn privacy_http_contract_is_private_generic_and_grant_scoped(owner: PgPool) {
    gelyan_core::seed_baseline(&owner).await.unwrap();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .unwrap();
    for (email, role) in [
        ("root-privacy@gelyan.local", "super_admin"),
        ("dpo-privacy@gelyan.local", "admin"),
        ("ops-privacy@gelyan.local", "operator"),
    ] {
        create_admin_user(
            &pool,
            &CreateAdminInput {
                email: email.to_owned(),
                password: "PrivacyPassword!2026".to_owned(),
                first_name: "Test".to_owned(),
                last_name: role.to_owned(),
                role_code: role.to_owned(),
            },
        )
        .await
        .unwrap();
    }
    let privacy_pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_privacy").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .unwrap();
    let app = build_app_router(
        AppState::with_payment_provider(pool.clone(), true, Arc::new(BankTransferProvider::demo()))
            .with_privacy_db(privacy_pool),
        &[],
        None,
    );

    sqlx::query(
        "INSERT INTO customers (channel_id, group_id, email, password_hash, first_name, last_name)
         SELECT c.id, (SELECT id FROM customer_groups ORDER BY id LIMIT 1),
                'lea@example.invalid', '!synthetic', 'Léa', 'Martin'
         FROM channels c ORDER BY c.created_at, c.id LIMIT 1",
    )
    .execute(&owner)
    .await
    .unwrap();

    // Filing: 202 with the same shape whether or not the person is known.
    let body = |email: &str| {
        json!({ "rights": ["access", "erasure"], "given_name": "Léa", "family_name": "Martin",
                "reply_email": email, "order_references": "ORD-2026-000001" })
    };
    let known = send(
        &app,
        Method::POST,
        "/api/store/v1/privacy/requests",
        None,
        Some(body("lea@example.invalid")),
    )
    .await;
    let unknown = send(
        &app,
        Method::POST,
        "/api/store/v1/privacy/requests",
        None,
        Some(body("nobody@example.invalid")),
    )
    .await;
    assert_eq!(known.status, StatusCode::ACCEPTED);
    assert_eq!(unknown.status, StatusCode::ACCEPTED);
    assert_private(&known);
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&known.body), keys(&unknown.body));
    assert_eq!(known.body["verification_minutes"], 30);
    assert!(known.body.get("id").is_none(), "no identifier is disclosed");

    let invalid = send(&app, Method::POST, "/api/store/v1/privacy/requests", None,
        Some(json!({ "rights": ["delete_everything"], "given_name": "A", "family_name": "B", "reply_email": "a@example.invalid" }))).await;
    assert!(invalid.status.is_client_error());
    let duplicate = send(&app, Method::POST, "/api/store/v1/privacy/requests", None,
        Some(json!({ "rights": ["access", "access"], "given_name": "A", "family_name": "B", "reply_email": "a@example.invalid" }))).await;
    assert_eq!(duplicate.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Capability endpoints: one generic answer, never cached.
    for path in [
        "/api/store/v1/privacy/verifications",
        "/api/store/v1/privacy/exports/download",
    ] {
        let reply = send(
            &app,
            Method::POST,
            path,
            None,
            Some(json!({ "token": "AAAA" })),
        )
        .await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{path}");
        assert_eq!(
            reply.body["type"],
            "urn:gelyan:error:privacy_link_unavailable"
        );
        assert_private(&reply);
    }
    // A token in a query string is never accepted (GET is not routed).
    let reply = send(
        &app,
        Method::GET,
        "/api/store/v1/privacy/verifications?token=AAAA",
        None,
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
    // Private export objects are never served by the public media route.
    let reply = send(
        &app,
        Method::GET,
        "/media/privacy/exports/00000000-0000-0000-0000-000000000000.json",
        None,
        None,
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    // Admin: an ordinary role sees nothing without the dedicated grant.
    let root = login(&app, "root-privacy@gelyan.local", "PrivacyPassword!2026").await;
    let dpo = login(&app, "dpo-privacy@gelyan.local", "PrivacyPassword!2026").await;
    let ops = login(&app, "ops-privacy@gelyan.local", "PrivacyPassword!2026").await;
    let access = send(
        &app,
        Method::GET,
        "/api/admin/v1/privacy/access",
        Some(&dpo),
        None,
    )
    .await;
    assert_eq!(
        access.body,
        json!({ "handler": false, "can_manage_grants": false })
    );
    let list = send(
        &app,
        Method::GET,
        "/api/admin/v1/privacy/requests",
        Some(&dpo),
        None,
    )
    .await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.body, json!([]));
    assert_eq!(
        send(
            &app,
            Method::GET,
            "/api/admin/v1/privacy/holds",
            Some(&dpo),
            None
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    // Only the deployment owner manages grants.
    let refused = send(
        &app,
        Method::POST,
        "/api/admin/v1/privacy/grants",
        Some(&dpo),
        Some(json!({ "admin_email": "dpo-privacy@gelyan.local", "reason": "auto" })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let granted = send(&app, Method::POST, "/api/admin/v1/privacy/grants", Some(&root),
        Some(json!({ "admin_email": "dpo-privacy@gelyan.local", "reason": "Délégué à la protection des données" }))).await;
    assert_eq!(granted.status, StatusCode::CREATED);
    let again = send(
        &app,
        Method::POST,
        "/api/admin/v1/privacy/grants",
        Some(&root),
        Some(json!({ "admin_email": "dpo-privacy@gelyan.local", "reason": "doublon" })),
    )
    .await;
    assert_eq!(again.status, StatusCode::CONFLICT);

    // The queue masks addresses; the audited detail shows the filed request.
    let list = send(
        &app,
        Method::GET,
        "/api/admin/v1/privacy/requests?open_only=true",
        Some(&dpo),
        None,
    )
    .await;
    let items = list.body.as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(!list.body.to_string().contains("lea@example.invalid"));
    assert!(list.body.to_string().contains("l•••@example.invalid"));
    let id = items
        .iter()
        .find(|i| i["masked_email"] == "l•••@example.invalid")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let detail = send(
        &app,
        Method::GET,
        &format!("/api/admin/v1/privacy/requests/{id}"),
        Some(&dpo),
        None,
    )
    .await;
    assert_eq!(detail.status, StatusCode::OK);
    assert_eq!(detail.body["reply_email"], "lea@example.invalid");
    assert_eq!(detail.body["summary"]["status"], "received");
    assert_eq!(detail.headers[header::CACHE_CONTROL], "no-store");
    // An operator without grant cannot open it; a stale revision is refused.
    assert_eq!(
        send(
            &app,
            Method::GET,
            &format!("/api/admin/v1/privacy/requests/{id}"),
            Some(&ops),
            None
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    let stale = send(
        &app,
        Method::POST,
        &format!("/api/admin/v1/privacy/requests/{id}/verify"),
        Some(&dpo),
        Some(json!({ "revision": 99, "evidence": "Appel vérifié" })),
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    let rev = detail.body["revision"].as_i64().unwrap();
    let verified = send(&app, Method::POST, &format!("/api/admin/v1/privacy/requests/{id}/verify"), Some(&dpo),
        Some(json!({ "revision": rev, "evidence": "Rappel au numéro de la commande, code confirmé" }))).await;
    assert_eq!(verified.status, StatusCode::NO_CONTENT);
    let health = send(
        &app,
        Method::GET,
        "/api/admin/v1/privacy/disposal/health",
        Some(&dpo),
        None,
    )
    .await;
    assert_eq!(health.status, StatusCode::OK);
    assert!(health.body["counts"]["journal_entries"].is_number());

    // Filing has its own per-IP limit.
    let mut limited = false;
    for _ in 0..12 {
        let reply = send(
            &app,
            Method::POST,
            "/api/store/v1/privacy/requests",
            None,
            Some(body("burst@example.invalid")),
        )
        .await;
        if reply.status == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
    }
    assert!(limited);
}
