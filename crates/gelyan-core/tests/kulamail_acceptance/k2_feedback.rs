use super::*;
use time::Duration as Span;

/// Every state of the specification, from the source that really reports it.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k2_each_state_comes_from_its_own_source(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let now = OffsetDateTime::now_utc();
    let mail = async |address: &str| {
        let email = shop.order_mail(address).await;
        assert_eq!(shop.shown(email).await.item.state, "waiting");
        shop.run(email).await.unwrap();
        assert_eq!(shop.shown(email).await.item.state, "accepted");
        (email, shop.stub.message_to(address))
    };

    let (delivered, message) = mail("livre@example.invalid").await;
    shop.notify("evt_1", "email.sent", &message, now, None)
        .await;
    assert_eq!(shop.shown(delivered).await.item.state, "sent");
    shop.notify(
        "evt_2",
        "email.delivered",
        &message,
        now + Span::SECOND,
        None,
    )
    .await;
    let item = shop.shown(delivered).await.item;
    assert_eq!(
        (item.state.as_str(), item.needs_attention),
        ("delivered", false)
    );

    for (n, kind, reason) in [
        (1, "HARD", "permanent"),
        (2, "SOFT", "transient"),
        (3, "BLOCKED", "blocked"),
    ] {
        let (email, message) = mail(&format!("rejet-{n}@example.invalid")).await;
        shop.notify(
            &format!("evt_b{n}"),
            "email.bounced",
            &message,
            now,
            Some(kind),
        )
        .await;
        let detail = shop.shown(email).await;
        assert_eq!(
            (
                detail.item.state.as_str(),
                detail.item.state_reason.as_deref()
            ),
            ("bounced", Some(reason))
        );
        assert!(
            detail.item.needs_attention
                && detail.actions.close_bases == [DecisionBasis::HandledOtherwise]
        );
        // A refused message is never sent again, whatever the operator confirms.
        assert!(!detail.actions.can_retry);
        assert_eq!(
            code_of(shop.decide(email, false, None).await),
            "already_sent"
        );
    }

    // A complaint can follow a delivery, and stays.
    shop.notify(
        "evt_3",
        "email.complained",
        &message,
        now + Span::HOUR,
        None,
    )
    .await;
    shop.notify("evt_4", "email.delivered", &message, now + Span::DAY, None)
        .await;
    let detail = shop.shown(delivered).await;
    assert_eq!(detail.item.state, "complained");
    assert!(detail.item.needs_attention);

    // Delayed, failed and suppressed have no callback: only the status API reports them.
    let (delayed, message) = mail("retard@example.invalid").await;
    shop.stub.edit(&message.id, |m| {
        m.status = "SENDING".into();
        m.events = vec![json!({"type": "DELAYED", "occurredAt": "2026-12-01T10:00:00Z"})];
    });
    shop.kula.check_now(delayed).await.unwrap();
    assert_eq!(shop.shown(delayed).await.item.state, "delayed");
    let (failed, message) = mail("echec@example.invalid").await;
    shop.stub.edit(&message.id, |m| m.status = "FAILED".into());
    shop.kula.check_now(failed).await.unwrap();
    let item = shop.shown(failed).await.item;
    assert_eq!(
        (item.state.as_str(), item.needs_attention),
        ("failed", true)
    );
    let (blocked, message) = mail("bloque@example.invalid").await;
    shop.stub
        .edit(&message.id, |m| m.status = "SUPPRESSED".into());
    shop.kula.check_now(blocked).await.unwrap();
    assert_eq!(shop.shown(blocked).await.item.state, "blocked");

    // The content endpoint is never called.
    assert!(
        shop.stub
            .requests()
            .iter()
            .all(|r| !r.path.contains("content"))
    );

    // The queue filters on the same states.
    let found = list_email_outbox(
        &shop.app,
        &EmailOutboxFilter {
            state: Some("bounced".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(found.total, 3);
    let waiting = list_email_outbox(
        &shop.app,
        &EmailOutboxFilter {
            attention: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(waiting.total, 6);
    shop.close(failed, DecisionBasis::HandledOtherwise)
        .await
        .unwrap();
    let closed = shop.shown(failed).await;
    assert_eq!(closed.item.state, "failed", "closing changes no fact");
    assert!(!closed.item.needs_attention);
    let last = closed.timeline.last().unwrap();
    assert_eq!(
        (
            last.source.as_str(),
            last.code.as_str(),
            last.detail.as_deref()
        ),
        ("operator", "close", Some("handled_otherwise"))
    );
}

/// Nothing is recorded before the signature, the endpoint, the space and the mode match.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k2_unverified_callbacks_leave_no_trace(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let email = shop.order_mail("signature@example.invalid").await;
    shop.run(email).await.unwrap();
    let message = shop.stub.message_to("signature@example.invalid");
    let token = shop.token().await;
    let now = OffsetDateTime::now_utc();
    let events = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM kulamail_events WHERE source = 'callback'",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let (header, body) = callback(
        SECRET,
        "evt_s",
        "email.bounced",
        (SPACE, true),
        &message,
        now,
        Some("HARD"),
    );
    let mut altered = body.clone();
    *altered.last_mut().unwrap() = b' ';
    let late = sign(SECRET, now.unix_timestamp() - 301, &body);
    let early = sign(SECRET, now.unix_timestamp() + 301, &body);
    let wrong = sign("whsec_another_secret_0001", now.unix_timestamp(), &body);
    for (who, signature, payload) in [
        (token, header.as_str(), &altered),
        (token, late.as_str(), &body),
        (token, early.as_str(), &body),
        (token, wrong.as_str(), &body),
        (token, "", &body),
        (Uuid::new_v4(), header.as_str(), &body),
    ] {
        assert_eq!(
            code_of(
                shop.kula
                    .receive_callback(who, signature, payload, now)
                    .await
            ),
            "unauthorized"
        );
    }
    for (space, live) in [("space_other", true), (SPACE, false)] {
        let (header, body) = callback(
            SECRET,
            "evt_m",
            "email.bounced",
            (space, live),
            &message,
            now,
            None,
        );
        assert_eq!(
            code_of(shop.kula.receive_callback(token, &header, &body, now).await),
            "callback_scope_mismatch"
        );
    }
    assert_eq!(events().await, 0);
    assert_eq!(shop.shown(email).await.item.state, "accepted");

    // Engagement events are acknowledged and not kept.
    let (header, body) = callback(
        SECRET,
        "evt_o",
        "email.opened",
        (SPACE, true),
        &message,
        now,
        None,
    );
    shop.kula
        .receive_callback(token, &header, &body, now)
        .await
        .unwrap();
    assert_eq!(events().await, 0);

    // A genuine one is accepted, without the address, subject or provider text.
    shop.notify("evt_s", "email.bounced", &message, now, Some("HARD"))
        .await;
    let stored: String = sqlx::query_scalar(
        "SELECT string_agg(to_jsonb(e)::text, '') || (SELECT string_agg(payload::text, '') FROM async_jobs)
         FROM kulamail_events e",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for private in [
        "signature@example.invalid",
        "mailbox of the customer",
        "Commande",
    ] {
        assert!(!stored.contains(private), "{private}");
    }
}

/// Duplicates and any arrival order give one chronology and the same final state.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k2_order_and_duplicates_do_not_change_the_result(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    // Provider times, after every acceptance of this test.
    let now = OffsetDateTime::now_utc() + Span::HOUR;
    let sequence = [
        ("sent", "email.sent", now),
        ("delivered", "email.delivered", now + Span::SECOND),
        ("complained", "email.complained", now + Span::MINUTE),
    ];
    let orders = [[0, 1, 2], [2, 1, 0], [1, 2, 0], [2, 0, 1]];
    for (n, order) in orders.into_iter().enumerate() {
        let address = format!("ordre-{n}@example.invalid");
        let email = shop.order_mail(&address).await;
        shop.run(email).await.unwrap();
        let message = shop.stub.message_to(&address);
        for index in order {
            let (name, kind, at) = sequence[index];
            for _ in 0..2 {
                shop.notify(&format!("evt_{n}_{name}"), kind, &message, at, None)
                    .await;
            }
        }
        let detail = shop.shown(email).await;
        assert_eq!(detail.item.state, "complained", "order {order:?}");
        let stages: Vec<&str> = detail
            .timeline
            .iter()
            .filter(|f| f.source == "provider")
            .map(|f| f.code.as_str())
            .collect();
        assert_eq!(stages, ["accepted", "sent", "delivered", "complained"]);
    }

    // The same callback received twice at once is recorded once.
    let email = shop.order_mail("simultane@example.invalid").await;
    shop.run(email).await.unwrap();
    let message = shop.stub.message_to("simultane@example.invalid");
    let (header, body) = callback(
        SECRET,
        "evt_twice",
        "email.delivered",
        (SPACE, true),
        &message,
        now,
        None,
    );
    let token = shop.token().await;
    let (a, b) = tokio::join!(
        shop.kula
            .receive_callback(token, &header, &body, OffsetDateTime::now_utc()),
        shop.kula
            .receive_callback(token, &header, &body, OffsetDateTime::now_utc())
    );
    a.unwrap();
    b.unwrap();
    let recorded: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM kulamail_events WHERE dedupe_key = 'evt_twice'),
                (SELECT count(*) FROM async_jobs WHERE job_type = $1 AND status = 'pending')",
    )
    .bind(JOB_TYPE_KULAMAIL_EVENT)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(recorded, (1, 1));
}

/// A callback can overtake the answer, and one about an unknown message is never guessed.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k2_early_and_unknown_events(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let now = OffsetDateTime::now_utc();
    let email = shop.order_mail("course@example.invalid").await;
    // The provider accepted; the answer is lost; its callback is the first news.
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(shop.run(email).await.is_err());
    assert_eq!(state(&shop.app, email).await.status, "pending");
    let message = shop.stub.message_to("course@example.invalid");
    shop.notify("evt_c", "email.delivered", &message, now, None)
        .await;
    let row = state(&shop.app, email).await;
    assert_eq!((row.status.as_str(), row.failure_code), ("sent", None));
    assert_eq!(shop.shown(email).await.item.state, "delivered");
    // The job that was waiting has nothing left to do.
    shop.run(email).await.unwrap();
    assert_eq!(shop.stub.sends().len(), 2, "the test and one request");

    // Same address, other message: kept apart.
    let mut foreign = message.clone();
    foreign.id = "msg_unknown".into();
    let mut body = foreign.json();
    body["tags"] = json!({});
    foreign.body = serde_json::to_vec(&body).unwrap();
    shop.notify(
        "evt_u",
        "email.complained",
        &foreign,
        now + Span::HOUR,
        None,
    )
    .await;
    assert_eq!(shop.shown(email).await.item.state, "delivered");
    let linked: Option<Uuid> =
        sqlx::query_scalar("SELECT delivery_id FROM kulamail_events WHERE dedupe_key = 'evt_u'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(linked.is_none());
    // It is dropped after a week, and the linked ones stay.
    sqlx::query("ALTER TABLE kulamail_events DISABLE TRIGGER USER")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE kulamail_events SET received_at = now() - interval '8 days'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("SELECT purge_kulamail_data()")
        .execute(&shop.app)
        .await
        .unwrap();
    let kept: Vec<String> =
        sqlx::query_scalar("SELECT event_type FROM kulamail_events ORDER BY event_type")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(kept, ["delivered"]);
}

/// The callback is processed while the worker still waits for the answer.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k2_a_callback_races_the_answer(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let address = "pendant@example.invalid";
    let email = shop.order_mail(address).await;
    shop.stub
        .script(SendAnswer::AcceptSlowly(Duration::from_millis(400)));
    let callback = async {
        while !shop.stub.sends().iter().any(|r| r.json()["to"] == address) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let message = shop.stub.message_to(address);
        shop.notify(
            "evt_race",
            "email.delivered",
            &message,
            message.created_at + Span::SECOND,
            None,
        )
        .await;
        // The worker owns the row until it records the answer itself.
        assert_eq!(state(&shop.app, email).await.status, "sending");
    };
    let (sent, ()) = tokio::join!(shop.run(email), callback);
    sent.unwrap();
    let detail = shop.shown(email).await;
    assert_eq!(
        (detail.item.status.as_str(), detail.item.state.as_str()),
        ("sent", "delivered")
    );
    let stages: Vec<&str> = detail
        .timeline
        .iter()
        .filter(|f| f.source == "provider")
        .map(|f| f.code.as_str())
        .collect();
    assert_eq!(stages, ["accepted", "delivered"]);
}

/// Facts recorded by the provider cannot be rewritten, even by the owner.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k2_sql_invariants(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let email = shop.order_mail("invariants@example.invalid").await;
    shop.run(email).await.unwrap();
    let message = shop.stub.message_to("invariants@example.invalid");
    shop.notify(
        "evt_i",
        "email.delivered",
        &message,
        OffsetDateTime::now_utc(),
        None,
    )
    .await;
    for (sql, why) in [
        ("UPDATE kulamail_deliveries SET remote_status = 'sent'", "no regression"),
        ("UPDATE kulamail_deliveries SET provider_message_id = 'msg_other'", "one provider id"),
        ("UPDATE kulamail_deliveries SET idempotency_key = 'other'", "one key"),
        ("UPDATE kulamail_deliveries SET outcome_open = TRUE", "a settled request stays settled"),
        ("UPDATE kulamail_events SET occurred_at = now()", "events are immutable"),
        ("UPDATE kulamail_events SET delivery_id = NULL", "a link is final"),
        ("UPDATE kulamail_connections SET status = 'draft'", "no way back to draft"),
        ("UPDATE kulamail_connections SET send_key_revision = 0", "revisions only grow"),
        (
            "INSERT INTO mail_delivery_decisions (email_id, actor_id, kind)
             SELECT e.id, a.id, 'close' FROM email_outbox e, admin_users a LIMIT 1",
            "a closed message has a reason",
        ),
        (
            "INSERT INTO kulamail_events (connection_id, source, dedupe_key, event_type, provider_message_id, occurred_at)
             SELECT connection_id, 'callback', 'evt_i', 'sent', 'x', now() FROM kulamail_events LIMIT 1",
            "one event per provider id",
        ),
    ] {
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&pool)
                .await
                .is_err(),
            "{why}"
        );
    }
    for sql in [
        "DELETE FROM kulamail_events",
        "DELETE FROM kulamail_deliveries",
        "DELETE FROM mail_delivery_decisions",
        "UPDATE mail_delivery_decisions SET kind = 'retry'",
        "SELECT privacy_subject_messages(uuidv7(), uuidv7())",
        "SELECT privacy_subject_handoffs(uuidv7(), uuidv7())",
    ] {
        let refused = sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&shop.app)
            .await
            .unwrap_err();
        assert_eq!(
            refused.as_database_error().unwrap().code().as_deref(),
            Some("42501"),
            "{sql}"
        );
    }
}
