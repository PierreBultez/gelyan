use super::*;

/// Nothing sends through KulaMail before an accepted test, and a failed change leaves the
/// working configuration as it was.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k1_only_a_tested_connection_can_be_selected(pool: PgPool) {
    let mut shop = shop_on_smtp(&pool, None).await;
    let (kula, admin, entity) = (shop.kula.clone(), shop.admin, shop.entity);

    // Each key is identified before it is stored.
    shop.stub.add_key(
        "ml_test_send_key_000001",
        "SENDING_ACCESS",
        "space_test",
        true,
    );
    shop.stub.add_account_key("ml_live_account_key_01");
    for (key, expected) in [
        ("sk_live_not_a_kulamail_key", "invalid_kulamail_key"),
        ("ml_live_unknown_key_0001", "kulamail_invalid_key"),
        (FULL_KEY, "kulamail_send_key_too_broad"),
        ("ml_live_account_key_01", "kulamail_account_key"),
        ("ml_test_send_key_000001", "kulamail_mode_mismatch"),
    ] {
        let refused = kula.connect(admin, entity, Mode::Live, key).await;
        assert_eq!(code_of(refused), expected, "{key}");
    }
    assert!(kula.overview().await.unwrap().connections.is_empty());

    // Not connected, then not tested: the selection is refused and SMTP stays in place.
    assert_eq!(
        code_of(shop.choose(CONFIG_MAIL_TRANSPORT, "kulamail").await),
        "kulamail_not_ready"
    );
    let view = kula
        .connect(admin, entity, Mode::Live, SEND_KEY)
        .await
        .unwrap();
    shop.connection = view.id;
    assert_eq!(
        (view.space_id.as_str(), view.status.as_str()),
        (SPACE, "draft")
    );
    assert!(!view.send_key_ready && view.send_key_waiting_for_test);
    assert_eq!(
        code_of(kula.activate(admin, view.id, false).await),
        "connection_not_tested"
    );
    let transport = |app: PgPool| async move {
        sqlx::query_scalar::<_, String>(
            "SELECT value_json #>> '{}' FROM config_values WHERE module_id = 'core_mail' AND path = 'transport'",
        )
        .fetch_one(&app)
        .await
        .unwrap()
    };
    assert_eq!(transport(shop.app.clone()).await, "smtp");

    // The provider refuses an unverified domain: the connection stays a draft.
    shop.stub.script(SendAnswer::Refuse {
        status: 400,
        code: "domain_not_verified",
        retry_after: None,
    });
    let refused = shop.test().await.unwrap().last_test.unwrap();
    assert_eq!(
        (refused.outcome.as_str(), refused.failure_code.as_deref()),
        ("refused", Some("kulamail_domain_not_verified"))
    );
    assert_eq!(
        code_of(kula.activate(admin, view.id, false).await),
        "connection_not_tested"
    );

    let tested = shop.test().await.unwrap();
    let last = tested.last_test.as_ref().unwrap();
    assert_eq!(last.outcome, "accepted");
    assert!(
        last.callback_at.is_none(),
        "accepted is not a verified callback"
    );
    assert!(tested.senders.iter().any(|s| s.tested));
    // The synthetic message says nothing about a customer and is not tracked.
    let sent = shop.stub.message_to("controle@example.invalid").json();
    assert_eq!(sent["track"], json!({"opens": false, "clicks": false}));

    // The signed callback for that very test is a separate proof.
    kula.set_webhook_secret(admin, shop.connection, SECRET)
        .await
        .unwrap();
    let message = shop.stub.message_to("controle@example.invalid");
    shop.notify(
        "evt_test",
        "email.sent",
        &message,
        OffsetDateTime::now_utc(),
        None,
    )
    .await;
    let proved = kula.connection(shop.connection).await.unwrap();
    assert!(proved.last_test.unwrap().callback_at.is_some());
    assert!(proved.last_callback_at.is_some());

    kula.activate(admin, shop.connection, false).await.unwrap();
    assert!(!store_is_ready(&shop.app, shop.store).await.unwrap());
    shop.choose(CONFIG_MAIL_TRANSPORT, "kulamail")
        .await
        .unwrap();
    assert!(store_is_ready(&shop.app, shop.store).await.unwrap());

    // An untested sender is refused, and the tested one stays.
    assert_eq!(
        code_of(
            shop.choose(CONFIG_MAIL_SENDER_EMAIL, "autre@kopang.test")
                .await
        ),
        "kulamail_not_ready"
    );
    assert!(store_is_ready(&shop.app, shop.store).await.unwrap());
    assert_eq!(
        code_of(kula.retire(admin, shop.connection).await),
        "connection_in_use"
    );

    // Secrets are encrypted, and the journal holds actions only.
    let dump: String = sqlx::query_scalar(
        "SELECT (SELECT string_agg(to_jsonb(c)::text, '') FROM kulamail_connections c)
             || (SELECT string_agg(to_jsonb(t)::text, '') FROM kulamail_sender_tests t)
             || (SELECT string_agg(to_jsonb(a)::text, '') FROM kulamail_connection_audit a)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for secret in [
        SEND_KEY,
        SECRET,
        "controle@example.invalid",
        &hex::encode(SEND_KEY),
        &hex::encode(SECRET),
    ] {
        assert!(!dump.contains(secret));
    }
    let actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM kulamail_connection_audit ORDER BY id")
            .fetch_all(&shop.app)
            .await
            .unwrap();
    assert_eq!(
        actions,
        [
            "created",
            "tested",
            "tested",
            "webhook_secret_replaced",
            "activated"
        ]
    );
    assert!(
        sqlx::query("DELETE FROM kulamail_connection_audit")
            .execute(&shop.app)
            .await
            .is_err()
    );
}

/// A new key sends nothing until a test proves it, and it must belong to the same space.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k1_key_rotation_keeps_the_working_key(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let next = "ml_live_send_key_000002";
    shop.stub.add_key(
        "ml_live_other_space_001",
        "SENDING_ACCESS",
        "space_other",
        false,
    );
    assert_eq!(
        code_of(
            shop.kula
                .replace_send_key(shop.admin, shop.connection, "ml_live_other_space_001")
                .await
        ),
        "kulamail_space_mismatch"
    );
    shop.stub.add_key(next, "SENDING_ACCESS", SPACE, false);
    let view = shop
        .kula
        .replace_send_key(shop.admin, shop.connection, next)
        .await
        .unwrap();
    assert!(view.send_key_ready && view.send_key_waiting_for_test);

    let first = shop.order_mail("avant-rotation@example.invalid").await;
    shop.run(first).await.unwrap();
    assert_eq!(shop.stub.sends().last().unwrap().bearer, SEND_KEY);

    // A test that fails keeps the current key.
    shop.stub.script(SendAnswer::Refuse {
        status: 400,
        code: "domain_not_verified",
        retry_after: None,
    });
    assert!(shop.test().await.unwrap().send_key_waiting_for_test);
    let second = shop.order_mail("pendant-rotation@example.invalid").await;
    shop.run(second).await.unwrap();
    assert_eq!(shop.stub.sends().last().unwrap().bearer, SEND_KEY);

    assert!(!shop.test().await.unwrap().send_key_waiting_for_test);
    shop.stub.revoke_key(SEND_KEY);
    let third = shop.order_mail("apres-rotation@example.invalid").await;
    shop.run(third).await.unwrap();
    assert_eq!(shop.stub.sends().last().unwrap().bearer, next);
    assert_eq!(state(&shop.app, third).await.status, "sent");
}

/// A legal entity never sends through, or reads, the connection of another one.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k1_connections_are_isolated_by_entity(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO legal_entities SELECT (jsonb_populate_record(le, jsonb_build_object(
             'id', uuidv7(), 'name', 'Seconde société', 'legal_name', 'Seconde société', 'siren', '732829320',
             'siret', NULL, 'vat_number', NULL, 'code', 'second'))).*
         FROM legal_entities le WHERE id = $1 RETURNING id",
    )
    .bind(shop.entity)
    .fetch_one(&pool)
    .await
    .unwrap();
    // One space never serves two entities.
    assert_eq!(
        code_of(
            shop.kula
                .connect(shop.admin, other, Mode::Live, SEND_KEY)
                .await
        ),
        "kulamail_space_already_connected"
    );
    shop.stub.add_key(
        "ml_live_second_entity_1",
        "SENDING_ACCESS",
        "space_second",
        false,
    );
    let second = shop
        .kula
        .connect(shop.admin, other, Mode::Live, "ml_live_second_entity_1")
        .await
        .unwrap();
    assert_eq!(
        code_of(
            shop.kula
                .test(
                    shop.admin,
                    second.id,
                    shop.store,
                    None,
                    Some("a@example.invalid")
                )
                .await
        ),
        "store_outside_entity"
    );
    // Even the owner role cannot attach a message to another entity's connection.
    let email = shop.order_mail("isolation@example.invalid").await;
    let forged = sqlx::query(
        "INSERT INTO kulamail_deliveries (email_id, generation, connection_id, space_id, mode, idempotency_key)
         VALUES ($1, 1, $2, 'space_second', 'live', 'forged')",
    )
    .bind(email)
    .bind(second.id)
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        forged.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );
    // A connection cannot be moved to another entity, space or mode.
    for change in [
        "space_id = 'space_moved'",
        "mode = 'test'",
        "legal_entity_id = (SELECT id FROM legal_entities ORDER BY id DESC LIMIT 1)",
    ] {
        let sql = format!("UPDATE kulamail_connections SET {change} WHERE id = $1");
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(shop.connection)
                .execute(&pool)
                .await
                .is_err(),
            "{change}"
        );
    }
}

/// The optional key manages the domain and the webhook. It never sends.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k1_full_key_manages_domain_and_webhook_only(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let (kula, admin, id) = (&shop.kula, shop.admin, shop.connection);
    assert_eq!(code_of(kula.domains(id).await), "full_access_required");
    assert_eq!(
        code_of(kula.set_full_key(admin, id, Some(SEND_KEY)).await),
        "kulamail_full_key_required"
    );
    kula.set_full_key(admin, id, Some(FULL_KEY)).await.unwrap();

    assert_eq!(kula.domains(id).await.unwrap()[0].status, "missing");
    shop.stub.set_domains(vec![
        json!({"id": "dom_1", "domain": "kopang.test", "status": "PENDING"}),
        json!({"id": "dom_2", "domain": "autre.test", "status": "PENDING"}),
    ]);
    assert_eq!(kula.domains(id).await.unwrap()[0].status, "pending");
    let verified = kula.verify_domains(admin, id).await.unwrap();
    assert_eq!(
        (verified.len(), verified[0].status.as_str()),
        (1, "verified")
    );

    assert_eq!(
        code_of(
            kula.register_webhook(admin, id, "http://boutique.example")
                .await
        ),
        "invalid_callback_origin"
    );
    let view = kula.register_webhook(admin, id, ORIGIN).await.unwrap();
    assert!(view.webhook_registered && view.webhook_secret_stored);
    let endpoints = shop.stub.webhooks();
    assert_eq!(
        endpoints[0]["url"],
        json!(format!("{ORIGIN}{}", view.callback_path))
    );
    assert_eq!(
        endpoints[0]["eventTypes"],
        json!([
            "email.sent",
            "email.delivered",
            "email.bounced",
            "email.complained"
        ])
    );
    // Once a callback proved the secret, repairing keeps the endpoint and its secret.
    sqlx::query("UPDATE kulamail_connections SET last_callback_at = now() WHERE id = $1")
        .bind(id)
        .execute(&shop.app)
        .await
        .unwrap();
    kula.register_webhook(admin, id, ORIGIN).await.unwrap();
    assert_eq!(shop.stub.webhooks()[0]["id"], endpoints[0]["id"]);
    // Without the secret, the endpoint is replaced and never duplicated.
    sqlx::query("UPDATE kulamail_connections SET webhook_secret = NULL WHERE id = $1")
        .bind(id)
        .execute(&shop.app)
        .await
        .unwrap();
    kula.register_webhook(admin, id, ORIGIN).await.unwrap();
    assert_eq!(shop.stub.webhooks().len(), 1);
    assert_ne!(shop.stub.webhooks()[0]["id"], endpoints[0]["id"]);

    let email = shop.order_mail("cle-envoi@example.invalid").await;
    shop.run(email).await.unwrap();
    assert!(shop.stub.sends().iter().all(|r| r.bearer == SEND_KEY));
    assert!(
        !kula
            .set_full_key(admin, id, None)
            .await
            .unwrap()
            .full_key_stored
    );
}

/// The provider receives the same bytes as the capture transport, without any tracking.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k1_sealed_documents_and_texts_are_sent_unchanged(pool: PgPool) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let dir = std::env::temp_dir().join(format!("gelyan-p13e-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(dir.clone()));
    let shop = shop_on_smtp(&pool, Some(storage.clone()))
        .await
        .connect()
        .await;
    let (order_id, number, total) =
        place_bank_order(&shop.app, "facture@example.invalid", "v1.0-fr").await;
    let confirmation = intent_of(&shop.app, "order_confirmation", "order_id", order_id).await;
    shop.run(confirmation).await.unwrap();
    let sent = shop.stub.message_to("facture@example.invalid").json();
    let terms = sent["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["contentType"] == "text/plain")
        .expect("terms accepted at the sale");
    assert_eq!(
        STANDARD.decode(terms["content"].as_str().unwrap()).unwrap(),
        TERMS_V1.as_bytes()
    );
    assert!(sent["text"].as_str().unwrap().contains(&number));
    assert!(sent["html"].as_str().unwrap().contains(&number));
    assert_eq!(sent["track"], json!({"opens": false, "clicks": false}));

    pay_order(&shop.app, order_id, total, shop.admin).await;
    let invoice = invoice_of(&shop.app, order_id, shop.admin).await;
    render_pending(&shop.app, &storage, invoice.id).await;
    let email = intent_of(&shop.app, "invoice", "invoice_id", invoice.id).await;
    shop.run(email).await.unwrap();
    let request = shop.stub.sends().pop().unwrap();
    let body = request.json();
    let pdf = STANDARD
        .decode(body["attachments"][0]["content"].as_str().unwrap())
        .unwrap();
    let sealed: String = sqlx::query_scalar("SELECT pdf_sha256 FROM invoices WHERE id = $1")
        .bind(invoice.id)
        .fetch_one(&shop.app)
        .await
        .unwrap();
    assert_eq!(
        {
            use sha2::Digest;
            hex::encode(sha2::Sha256::digest(&pdf))
        },
        sealed,
        "byte-exact sealed PDF"
    );

    // Only random identifiers leave besides the message itself.
    let tags = body["tags"].as_object().unwrap();
    assert_eq!(tags.keys().collect::<Vec<_>>(), [CORRELATION_TAG]);
    let key = request.idempotency_key.unwrap();
    assert_eq!(key, format!("gelyan-{email}-1"));
    let row = shop.shown(email).await;
    assert_eq!(row.item.state, "accepted");
    assert!(row.provider_message_id.is_some());
    assert_eq!(row.provider_space.as_deref(), Some("Espace space_live"));
    assert_eq!(shop.smtp.sends(), 0);
    let _ = std::fs::remove_dir_all(dir);
}

/// The receipt sent is the one frozen when the customer confirmed.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k1_the_withdrawal_receipt_is_the_frozen_one(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let (case, email) = shop.receipt("accuse@example.invalid").await;
    shop.run(email).await.unwrap();
    let sent = shop.stub.message_to("accuse@example.invalid").json();
    let file = review::detail(&shop.app, case, None).await.unwrap();
    assert_eq!(sent["text"], json!(file.receipt_text));
    let frozen: String = sqlx::query_scalar(
        "SELECT durable_receipt_content ->> 'html' FROM withdrawal_requests WHERE id = $1",
    )
    .bind(case)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(sent["html"], json!(frozen));
    assert!(file.receipt_text.contains(&case.to_string()));
}

/// Demo mode answers before any network access, whatever is stored.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k1_demo_mode_never_reaches_the_provider(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let sent = shop.order_mail("avant-demo@example.invalid").await;
    shop.run(sent).await.unwrap();
    let calls = shop.stub.requests().len();

    let demo = Arc::new(KulamailService::new(
        shop.app.clone(),
        shop.config.clone(),
        KulamailClient::loopback_stub(&shop.stub.origin).unwrap(),
        true,
    ));
    let (admin, id) = (shop.admin, shop.connection);
    for refused in [
        code_of(demo.connect(admin, shop.entity, Mode::Live, SEND_KEY).await),
        code_of(demo.replace_send_key(admin, id, SEND_KEY).await),
        code_of(demo.set_full_key(admin, id, Some(FULL_KEY)).await),
        code_of(
            demo.test(admin, id, shop.store, None, Some("a@example.invalid"))
                .await,
        ),
        code_of(demo.activate(admin, id, true).await),
        code_of(demo.domains(id).await),
        code_of(demo.verify_domains(admin, id).await),
        code_of(demo.register_webhook(admin, id, ORIGIN).await),
        code_of(demo.check_now(sent).await),
    ] {
        assert_eq!(refused, "demo_mode_capture_only");
    }
    age(&pool, sent, "2 hours").await;
    assert_eq!(demo.sweep().await.unwrap(), 0);

    let capture = Arc::new(CaptureEmailTransport::new());
    let mail = Arc::new(service_with(
        &shop.app,
        shop.config.clone(),
        vec![
            capture.clone(),
            Arc::new(KulamailEmailTransport::new(demo.clone())),
        ],
        true,
        None,
    ));
    let email = shop.order_mail("demo@example.invalid").await;
    run_email_job(&mail, &shop.app, email).await.unwrap();
    assert_eq!(capture.messages().len(), 1);
    assert_eq!(shop.shown(email).await.item.state, "captured");
    assert_eq!(shop.stub.requests().len(), calls, "no request at all");
}

/// Upgrade with SMTP messages in every state: only the never-accepted ones change transport.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k1_messages_queued_under_smtp_survive_the_switch(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await;
    let relayed = shop.order_mail("remis@example.invalid").await;
    shop.run(relayed).await.unwrap();
    let refused = shop.order_mail("temporaire@example.invalid").await;
    shop.smtp
        .script(Err(EmailTransportError::transient("smtp_connect_failed")));
    assert!(shop.run(refused).await.is_err());
    let uncertain = shop.order_mail("incertain@example.invalid").await;
    shop.smtp
        .script(Err(EmailTransportError::uncertain("smtp_outcome_unknown")));
    shop.run(uncertain).await.unwrap();
    let waiting = shop.order_mail("attente@example.invalid").await;

    let shop = shop.connect().await;
    for email in [refused, waiting] {
        shop.run(email).await.unwrap();
        assert_eq!(shop.shown(email).await.item.state, "accepted");
    }
    // SMTP proves a handoff to the relay, nothing more.
    let item = shop.shown(relayed).await.item;
    assert_eq!((item.state.as_str(), item.unconfirmed), ("relayed", false));

    // The uncertain one is not moved to another provider without a decision.
    let sends = shop.stub.sends().len();
    shop.decide(uncertain, false, None).await.unwrap();
    shop.run(uncertain).await.unwrap();
    let row = state(&shop.app, uncertain).await;
    assert_eq!(
        (row.status.as_str(), row.failure_code.as_deref()),
        ("uncertain", Some("relay_changed"))
    );
    assert_eq!(shop.stub.sends().len(), sends);
    shop.decide(uncertain, true, None).await.unwrap();
    shop.run(uncertain).await.unwrap();
    assert_eq!(shop.shown(uncertain).await.item.state, "accepted");
    let decisions: Vec<(String, bool, Uuid)> = sqlx::query_as(
        "SELECT kind, relay_change, actor_id FROM mail_delivery_decisions WHERE email_id = $1 ORDER BY id",
    )
    .bind(uncertain)
    .fetch_all(&shop.app)
    .await
    .unwrap();
    assert_eq!(
        decisions,
        [
            ("retry".to_owned(), false, shop.admin),
            ("retry".to_owned(), true, shop.admin)
        ]
    );
}
