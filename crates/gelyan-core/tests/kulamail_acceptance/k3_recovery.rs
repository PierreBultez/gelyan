use super::*;
use gelyan_core::mail::alert_receipts;
use gelyan_core::mail::kulamail::delivery::DecisionBasis::{
    ConfirmedAtProvider, NotReceivedByProvider, SuppressionLifted,
};

fn to(shop: &Shop, address: &str) -> Vec<Message> {
    let mut messages = shop.stub.messages();
    messages.retain(|m| m.json()["to"] == address);
    messages
}

/// The answer is lost after acceptance: the same request is repeated, and one message exists.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_a_lost_answer_is_replayed_without_a_duplicate(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let address = "perdue@example.invalid";
    let email = shop.order_mail(address).await;
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(shop.run(email).await.is_err(), "rescheduled");
    let row = state(&shop.app, email).await;
    assert_eq!(
        (row.status.as_str(), row.failure_category.as_deref()),
        ("pending", Some("uncertain"))
    );
    // The key is rotated in between: the request itself does not change.
    let next = "ml_live_send_key_000002";
    shop.stub.add_key(next, "SENDING_ACCESS", SPACE, false);
    shop.kula
        .replace_send_key(shop.admin, shop.connection, next)
        .await
        .unwrap();
    shop.test().await.unwrap();

    shop.run(email).await.unwrap();
    let requests: Vec<_> = shop
        .stub
        .sends()
        .into_iter()
        .filter(|r| r.json()["to"] == address)
        .collect();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, requests[1].body);
    assert_eq!(requests[0].idempotency_key, requests[1].idempotency_key);
    assert_eq!(requests[1].bearer, next);
    assert_eq!(to(&shop, address).len(), 1, "one message at the provider");
    assert_eq!(shop.shown(email).await.item.state, "accepted");
    assert_eq!(state(&shop.app, email).await.attempts, 2);
}

/// Outside the replay window, or when the content changed, only an operator can go on.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_an_unresolved_request_waits_for_a_decision(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let address = "fenetre@example.invalid";
    let email = shop.order_mail(address).await;
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(shop.run(email).await.is_err());
    age(&pool, email, "25 hours").await;
    shop.run(email).await.unwrap();
    let row = state(&shop.app, email).await;
    assert_eq!(
        (row.status.as_str(), row.failure_code.as_deref()),
        ("uncertain", Some("kulamail_replay_expired"))
    );
    assert_eq!(to(&shop, address).len(), 1);
    let detail = shop.shown(email).await;
    assert_eq!(detail.item.state, "to_check");
    assert_eq!(detail.actions.required_basis, Some(NotReceivedByProvider));
    assert!(detail.actions.check_at_provider && !detail.actions.can_check);

    // No blind resend, neither here nor through SMTP.
    assert_eq!(
        code_of(shop.decide(email, false, None).await),
        "provider_outcome_unresolved"
    );
    assert_eq!(
        code_of(shop.decide(email, false, Some(SuppressionLifted)).await),
        "provider_outcome_unresolved"
    );
    shop.choose(CONFIG_MAIL_TRANSPORT, "smtp").await.unwrap();
    assert_eq!(
        code_of(shop.decide(email, true, None).await),
        "provider_outcome_unresolved"
    );
    shop.choose(CONFIG_MAIL_TRANSPORT, "kulamail")
        .await
        .unwrap();

    // The operator checked: a new request, with a new key, and a dated decision.
    shop.decide(email, false, Some(NotReceivedByProvider))
        .await
        .unwrap();
    shop.run(email).await.unwrap();
    let keys: Vec<(String, bool)> = sqlx::query_as(
        "SELECT idempotency_key, abandoned FROM kulamail_deliveries WHERE email_id = $1 ORDER BY generation",
    )
    .bind(email)
    .fetch_all(&shop.app)
    .await
    .unwrap();
    assert_eq!(
        keys,
        [
            (format!("gelyan-{email}-1"), true),
            (format!("gelyan-{email}-2"), false)
        ]
    );
    assert!(
        shop.shown(email)
            .await
            .timeline
            .iter()
            .any(|f| f.source == "operator"
                && f.code == "new_request"
                && f.detail.as_deref() == Some("not_received_by_provider"))
    );

    // A changed sender name changes the request: it is not replayed under the same key.
    let changed = shop.order_mail("contenu@example.invalid").await;
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(shop.run(changed).await.is_err());
    shop.choose("sender_name", "Nouveau nom").await.unwrap();
    shop.run(changed).await.unwrap();
    let row = state(&shop.app, changed).await;
    assert_eq!(
        (row.status.as_str(), row.failure_code.as_deref()),
        ("uncertain", Some("kulamail_request_changed"))
    );
    assert_eq!(to(&shop, "contenu@example.invalid").len(), 1);
}

/// A worker that stops after the handoff is followed by a replay of the same request, and a
/// worker that lost its lease changes nothing.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_worker_crash_and_lost_lease(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let address = "arret@example.invalid";
    let email = shop.order_mail(address).await;
    let stale = claim_email_job(&shop.app, email).await.unwrap();

    // The provider has the message, the process dies before recording it.
    shop.run(email).await.unwrap();
    assert_eq!(state(&shop.app, email).await.status, "sent");
    let mut tx = pool.begin().await.unwrap();
    for sql in [
        "ALTER TABLE kulamail_deliveries DISABLE TRIGGER USER",
        "ALTER TABLE email_outbox DISABLE TRIGGER USER",
        "DELETE FROM kulamail_events",
        "UPDATE kulamail_deliveries SET provider_message_id = NULL, remote_status = NULL, remote_at = NULL, outcome_open = TRUE",
        "UPDATE email_outbox e SET status = 'sending', accepted_at = NULL, provider_message_id = NULL,
             locked_job_id = e.active_job_id, locked_at = now() WHERE transport_code = 'kulamail'",
        "UPDATE async_jobs SET status = 'processing', locked_at = now() - interval '1 hour' WHERE job_type = 'email.deliver'",
        "ALTER TABLE kulamail_deliveries ENABLE TRIGGER USER",
        "ALTER TABLE email_outbox ENABLE TRIGGER USER",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    tx.commit().await.unwrap();
    shop.run(email).await.unwrap();
    assert_eq!(state(&shop.app, email).await.status, "sent");
    assert_eq!(to(&shop, address).len(), 1);

    // The first owner wakes up with an expired lease.
    let sends = shop.stub.sends().len();
    let _ = MailJobHandler::new(shop.mail.clone()).handle(&stale).await;
    assert_eq!(shop.stub.sends().len(), sends);
    assert_eq!(state(&shop.app, email).await.status, "sent");
}

/// Quota, rate limit, refusals and redirects each have their own consequence.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_refusals_are_told_apart(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let refuse = |status, code, retry_after| SendAnswer::Refuse {
        status,
        code,
        retry_after,
    };

    // A daily limit may last for hours: the provider's delay is respected.
    let limited = shop.order_mail("limite@example.invalid").await;
    shop.stub
        .script(refuse(429, "daily_limit_exceeded", Some("7200")));
    assert!(shop.run(limited).await.is_err());
    let row = state(&shop.app, limited).await;
    assert_eq!(
        (row.status.as_str(), row.failure_code.as_deref()),
        ("pending", Some("kulamail_rate_limited"))
    );
    let (mail_wait, job_wait): (i64, i64) = sqlx::query_as(
        "SELECT extract(epoch FROM e.run_at - now())::bigint, extract(epoch FROM j.run_at - now())::bigint
         FROM email_outbox e JOIN async_jobs j ON j.id = e.active_job_id WHERE e.id = $1",
    )
    .bind(limited)
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert!(
        mail_wait > 7_100 && job_wait > 7_100,
        "{mail_wait} {job_wait}"
    );
    shop.run(limited).await.unwrap();
    assert_eq!(shop.shown(limited).await.item.state, "accepted");

    // An exhausted quota is final until the merchant acts; the same request then goes out.
    let quota = shop.order_mail("quota@example.invalid").await;
    shop.stub.script(refuse(402, "quota_exceeded", None));
    shop.run(quota).await.unwrap();
    let row = state(&shop.app, quota).await;
    assert_eq!(
        (row.status.as_str(), row.failure_code.as_deref()),
        ("failed", Some("kulamail_quota_exceeded"))
    );
    assert_eq!(shop.shown(quota).await.actions.required_basis, None);
    shop.decide(quota, false, None).await.unwrap();
    shop.run(quota).await.unwrap();
    assert_eq!(shop.shown(quota).await.item.state, "accepted");

    // A refused address is never tried again.
    let address = shop.order_mail("invalide@example.invalid").await;
    shop.stub.script(refuse(400, "invalid_to", None));
    shop.run(address).await.unwrap();
    assert!(!shop.shown(address).await.actions.can_retry);
    assert_eq!(
        code_of(shop.decide(address, false, None).await),
        "recipient_refused"
    );

    // A redirect is not followed: the key stays at the configured origin.
    let elsewhere = Stub::start().await;
    let moved = shop.order_mail("redirection@example.invalid").await;
    shop.stub.script(SendAnswer::Redirect(format!(
        "{}/v1/emails",
        elsewhere.origin
    )));
    assert!(shop.run(moved).await.is_err());
    assert!(elsewhere.requests().is_empty());

    // No provider text was stored or queued.
    let dump: String = sqlx::query_scalar(
        "SELECT string_agg(to_jsonb(e)::text, '') || (SELECT string_agg(to_jsonb(j)::text, '') FROM async_jobs j)
         FROM email_outbox e",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!dump.contains("private@example.invalid"));
    assert_eq!(shop.smtp.sends(), 0, "no SMTP fallback");
}

/// A blocked address is shown as blocked, and a new request needs its own confirmation.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_a_blocked_receipt_is_handled_by_a_person(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let (case, email) = shop.receipt("bloquee@example.invalid").await;
    shop.stub.script(SendAnswer::Suppress);
    shop.run(email).await.unwrap();
    let detail = shop.shown(email).await;
    assert_eq!(detail.item.state, "blocked");
    assert_eq!(detail.item.context.kind, "withdrawal");
    assert_eq!(detail.item.context.withdrawal_id, Some(case));
    assert_eq!(detail.actions.required_basis, Some(SuppressionLifted));
    assert_eq!(
        code_of(shop.decide(email, false, None).await),
        "suppression_must_be_lifted"
    );
    let file = review::detail(&shop.app, case, None).await.unwrap();
    assert!(file.summary.receipt_needs_attention);
    let filed_at = file.receipt.confirmed_at;

    // The merchant hands the receipt over another way, at its real date.
    for (means, at, evidence) in [
        ("fax", OffsetDateTime::now_utc(), "Recommandé"),
        ("post", filed_at - Duration::from_secs(60), "Recommandé"),
        (
            "post",
            OffsetDateTime::now_utc() + Duration::from_secs(3_600),
            "Recommandé",
        ),
        ("post", OffsetDateTime::now_utc(), "  "),
    ] {
        assert_eq!(
            code_of(
                review::record_handoff(&shop.app, case, None, shop.admin, means, at, evidence)
                    .await
            ),
            "invalid_withdrawal"
        );
    }
    // The form states a minute, here the one of the filing.
    let handed =
        filed_at.replace_time(time::Time::from_hms(filed_at.hour(), filed_at.minute(), 0).unwrap());
    review::record_handoff(
        &shop.app,
        case,
        None,
        shop.admin,
        "post",
        handed,
        "Recommandé 1A 000",
    )
    .await
    .unwrap();
    let file = review::detail(&shop.app, case, None).await.unwrap();
    assert_eq!(
        file.receipt.confirmed_at, filed_at,
        "the filing time is unchanged"
    );
    assert_eq!(file.handoffs.len(), 1);
    assert_eq!(file.handoffs[0].channel, "post");
    assert!(!file.summary.receipt_needs_attention);
    assert_eq!(file.summary.receipt_state.as_deref(), Some("blocked"));
    let timeline = shop.shown(email).await.timeline;
    assert!(timeline.iter().any(|f| f.code == "handed_over"));
    // Evidence is neither rewritten nor removed by the application.
    for sql in [
        "UPDATE withdrawal_receipt_handoffs SET evidence = 'x'",
        "DELETE FROM withdrawal_receipt_handoffs",
    ] {
        assert!(sqlx::query(sql).execute(&shop.app).await.is_err());
    }
}

/// Without any callback, the alert stays open and an exact lookup settles the message.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_a_missing_callback_is_reconciled(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let (case, email) = shop.receipt("silence@example.invalid").await;
    shop.run(email).await.unwrap();
    assert_eq!(alert_receipts(&shop.app).await.unwrap(), 0);
    assert_eq!(
        mail_delivery_health(&shop.app).await.unwrap().status,
        MailHealthStatus::Ok
    );
    age(&pool, email, "2 hours").await;
    let health = mail_delivery_health(&shop.app).await.unwrap();
    assert_eq!(health.unconfirmed_receipts, 1);
    assert_ne!(health.status, MailHealthStatus::Ok);
    assert_eq!(alert_receipts(&shop.app).await.unwrap(), 1);
    let item = shop.shown(email).await.item;
    assert_eq!(item.state, "accepted", "still exactly what is known");
    assert!(item.unconfirmed && item.needs_attention);
    let page = review::list(
        &shop.app,
        &review::Filter {
            receipt_failed: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(page.iter().any(|s| s.id == case));

    // Without the optional key, nothing is looked up.
    let calls = shop.stub.requests().len();
    assert_eq!(shop.kula.sweep().await.unwrap(), 0);
    assert_eq!(
        code_of(shop.kula.check_now(email).await),
        "full_access_required"
    );
    assert_eq!(shop.stub.requests().len(), calls);

    let shop = shop.with_full_key().await;
    let message = shop.stub.message_to("silence@example.invalid");
    shop.stub.edit(&message.id, |m| {
        m.status = "DELIVERED".into();
        m.facts
            .insert("sentAt".into(), json!("2026-12-01T10:00:01Z"));
        m.facts
            .insert("deliveredAt".into(), json!("2026-12-01T10:00:02Z"));
    });
    assert_eq!(shop.kula.sweep().await.unwrap(), 1);
    assert_eq!(shop.shown(email).await.item.state, "delivered");
    assert_eq!(
        shop.kula.sweep().await.unwrap(),
        0,
        "a settled message is not polled"
    );
    assert_eq!(
        mail_delivery_health(&shop.app)
            .await
            .unwrap()
            .unconfirmed_receipts,
        0
    );
    assert_eq!(
        code_of(shop.kula.check_now(email).await),
        "checked_recently"
    );
    let file = review::detail(&shop.app, case, None).await.unwrap();
    assert_eq!(file.summary.receipt_state.as_deref(), Some("delivered"));
    assert!(
        file.email_history
            .iter()
            .any(|e| e.status == "remote_delivered" && e.occurred_at.is_some())
    );
}

/// Without a provider id, only one exact match settles the case.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_correlation_needs_exactly_one_match(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let lose = async |address: &str| {
        let email = shop.order_mail(address).await;
        shop.stub.script(SendAnswer::AcceptThenLose);
        assert!(shop.run(email).await.is_err());
        (email, shop.stub.message_to(address).id)
    };
    let (none, id) = lose("aucun@example.invalid").await;
    shop.stub.forget(&id);
    shop.kula.check_now(none).await.unwrap();
    let (several, id) = lose("plusieurs@example.invalid").await;
    shop.stub.duplicate(&id);
    shop.kula.check_now(several).await.unwrap();
    for (email, code) in [(none, "no_match"), (several, "several_matches")] {
        let detail = shop.shown(email).await;
        assert_eq!(detail.last_check_code.as_deref(), Some(code));
        assert_eq!(state(&shop.app, email).await.status, "pending");
        assert!(detail.provider_message_id.is_none());
    }
    let (one, id) = lose("unique@example.invalid").await;
    shop.kula.check_now(one).await.unwrap();
    let detail = shop.shown(one).await;
    assert_eq!(detail.item.status, "sent");
    assert_eq!(detail.provider_message_id, Some(id));

    // A refused key pauses every lookup of the connection.
    let paused = shop.order_mail("pause@example.invalid").await;
    shop.run(paused).await.unwrap();
    age(&pool, paused, "1 hour").await;
    age(&pool, none, "1 hour").await;
    shop.stub.set_failing(Some((429, Some("3600"))));
    shop.kula.sweep().await.unwrap();
    let calls = shop.stub.requests().len();
    shop.stub.set_failing(None);
    assert_eq!(shop.kula.sweep().await.unwrap(), 0);
    assert_eq!(shop.stub.requests().len(), calls);
}

/// A late proof settles the message: what the operator confirmed stays in the journal.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_late_proof_wins_over_uncertainty(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let address = "tardif@example.invalid";
    let email = shop.order_mail(address).await;
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(shop.run(email).await.is_err());
    age(&pool, email, "25 hours").await;
    shop.run(email).await.unwrap();
    close_email(&shop.app, email, shop.admin, ConfirmedAtProvider)
        .await
        .unwrap();
    let detail = shop.shown(email).await;
    assert_eq!(detail.item.state, "to_check");
    assert!(!detail.item.needs_attention);
    let message = shop.stub.message_to(address);
    shop.notify(
        "evt_late",
        "email.delivered",
        &message,
        OffsetDateTime::now_utc(),
        None,
    )
    .await;
    assert_eq!(shop.shown(email).await.item.state, "delivered");
    assert_eq!(
        code_of(shop.decide(email, false, None).await),
        "already_sent"
    );
}

/// Erasure and revoked entitlement stop the replay, the lookup and the manual retry.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_erased_and_archived_records_are_not_contacted(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let address = "efface@example.invalid";
    let (order_id, ..) = place_bank_order(&shop.app, address, "v1.0-fr").await;
    let email = intent_of(&shop.app, "order_confirmation", "order_id", order_id).await;
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(shop.run(email).await.is_err());
    force_anonymize_order(&pool, order_id).await;
    let calls = shop.stub.requests().len();
    shop.run(email).await.unwrap();
    assert_eq!(recipient_copy(&shop.app, email).await, None);
    assert_eq!(shop.stub.requests().len(), calls);
    assert_eq!(
        code_of(shop.kula.check_now(email).await),
        "recipient_erased"
    );
    age(&pool, email, "2 hours").await;
    assert_eq!(shop.kula.sweep().await.unwrap(), 0);
    assert_eq!(shop.stub.requests().len(), calls);

    // A new declaration keeps its own right to a receipt.
    let (_, receipt) = shop.receipt(address).await;
    shop.run(receipt).await.unwrap();
    assert_eq!(shop.shown(receipt).await.item.state, "accepted");
    assert_eq!(to(&shop, address).len(), 2);
}

/// A personal link is neither replayed after it expires nor visible to the ordinary role.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_an_expired_personal_link_is_not_sent_again(pool: PgPool) {
    use gelyan_core::privacy::{PrivacyRequestInput, PrivacyRight, submit_request};
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let privacy = super::super::privacy_acceptance::connect_as_privacy(&pool).await;
    let kula = Arc::new(KulamailService::new(
        privacy.clone(),
        shop.config.clone(),
        KulamailClient::loopback_stub(&shop.stub.origin).unwrap(),
        false,
    ));
    let mail = Arc::new(service_with(
        &privacy,
        shop.config.clone(),
        vec![Arc::new(KulamailEmailTransport::new(kula.clone()))],
        false,
        None,
    ));
    let address = "droits@example.invalid";
    submit_request(
        &privacy,
        PrivacyRequestInput {
            rights: vec![PrivacyRight::Access],
            given_name: "Léa".into(),
            family_name: "Martin".into(),
            reply_email: address.into(),
            order_references: None,
            details: None,
        },
    )
    .await
    .unwrap();
    let email: Uuid = sqlx::query_scalar(
        "SELECT id FROM email_outbox WHERE template_id = 'privacy_verification'",
    )
    .fetch_one(&privacy)
    .await
    .unwrap();
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(run_email_job(&mail, &privacy, email).await.is_err());
    let calls = shop.stub.sends().len();

    for sql in [
        "ALTER TABLE privacy_verification_challenges DISABLE TRIGGER USER",
        "UPDATE privacy_verification_challenges SET issued_at = issued_at - interval '31 minutes',
             expires_at = expires_at - interval '31 minutes'",
        "ALTER TABLE privacy_verification_challenges ENABLE TRIGGER USER",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    run_email_job(&mail, &privacy, email).await.unwrap();
    assert_eq!(
        shop.stub.sends().len(),
        calls,
        "an expired link never leaves"
    );
    assert_eq!(state(&privacy, email).await.status, "uncertain");

    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM kulamail_deliveries")
        .fetch_one(&shop.app)
        .await
        .unwrap();
    assert_eq!(visible, 0, "privacy messages stay out of the ordinary role");
    assert!(get_email_outbox_detail(&shop.app, email).await.is_err());
}
