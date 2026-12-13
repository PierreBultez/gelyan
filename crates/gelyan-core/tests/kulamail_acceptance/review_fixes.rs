//! Regressions found by the independent review of P1.3e (ids of the pull request).

use super::*;

async fn age_all(pool: &PgPool, emails: &[Uuid], interval: &str) {
    for email in emails {
        age(pool, *email, interval).await;
    }
}

/// R03: a replay may return a message whose outcome is already known. Its id is kept.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r03_a_replay_keeps_the_known_outcome(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    for (status, state_shown) in [
        ("BOUNCED", "bounced"),
        ("COMPLAINED", "complained"),
        ("FAILED", "failed"),
        ("CANCELLED", "cancelled"),
        ("DELIVERED", "delivered"),
        ("SOMETHING_NEW", "accepted"),
    ] {
        let address = format!("rejeu-{}@example.invalid", state_shown);
        let email = shop.order_mail(&address).await;
        shop.stub.script(SendAnswer::AcceptThenLose);
        assert!(shop.run(email).await.is_err());
        let message = shop.stub.message_to(&address);
        shop.stub.edit(&message.id, |m| m.status = status.into());
        shop.run(email).await.unwrap();
        assert_eq!(state(&shop.app, email).await.status, "sent", "{status}");
        let shown = shop.shown(email).await;
        assert_eq!(shown.item.state, state_shown, "{status}");
        assert_eq!(
            shown.provider_message_id.as_deref(),
            Some(message.id.as_str())
        );
        if status == "BOUNCED" {
            assert_eq!(shown.item.state_reason, None);
            // The callback that arrives later brings the reason, with its own earlier date.
            shop.notify(
                "evt-motif",
                "email.bounced",
                &message,
                message.created_at,
                Some("HARD"),
            )
            .await;
            let shown = shop.shown(email).await;
            assert_eq!(shown.item.state_reason.as_deref(), Some("permanent"));
        }
    }
}

/// R05: an address is proved before it is saved. A refused one changes nothing.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r05_a_new_sender_is_proved_before_it_is_saved(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let try_sender = async |address: &str| {
        shop.kula
            .test(
                shop.admin,
                shop.connection,
                shop.store,
                Some(address),
                Some("controle@example.invalid"),
            )
            .await
    };
    assert_eq!(
        code_of(try_sender("pas une adresse").await),
        "invalid_sender_email"
    );
    shop.stub.script(SendAnswer::Refuse {
        status: 400,
        code: "domain_not_verified",
        retry_after: None,
    });
    try_sender("refusee@autre.example").await.unwrap();
    assert_eq!(
        code_of(
            shop.choose(CONFIG_MAIL_SENDER_EMAIL, "refusee@autre.example")
                .await
        ),
        "kulamail_not_ready"
    );
    let view = try_sender("Nouvelle@boutique.example").await.unwrap();
    assert_eq!(
        view.last_test.unwrap().sender_email,
        "nouvelle@boutique.example"
    );
    let sent = shop.stub.sends().pop().unwrap().json();
    assert!(
        sent["from"]
            .as_str()
            .unwrap()
            .contains("Nouvelle@boutique.example")
    );
    assert!(store_is_ready(&shop.app, shop.store).await);
    shop.choose(CONFIG_MAIL_SENDER_EMAIL, "nouvelle@boutique.example")
        .await
        .unwrap();
    assert!(store_is_ready(&shop.app, shop.store).await);
}

/// R06: the proof concerns the key in use and the latest refusal of the sender.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r06_a_proof_is_bound_to_the_key_and_can_be_lost(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let try_sender = async |address: Option<&str>| {
        shop.kula
            .test(
                shop.admin,
                shop.connection,
                shop.store,
                address,
                Some("controle@example.invalid"),
            )
            .await
            .unwrap()
    };
    let other = "deux@boutique.example";
    let next = "ml_live_send_key_000002";
    shop.stub.add_key(next, "SENDING_ACCESS", SPACE, false);
    shop.kula
        .replace_send_key(shop.admin, shop.connection, next)
        .await
        .unwrap();

    // The new key is proved for another address only: the sender in use keeps the old key.
    let view = try_sender(Some(other)).await;
    assert!(view.send_key_waiting_for_test);
    assert!(view.senders[0].tested && !view.senders[0].tested_with_waiting_key);
    assert!(store_is_ready(&shop.app, shop.store).await);
    let view = try_sender(None).await;
    assert!(!view.send_key_waiting_for_test);
    assert!(store_is_ready(&shop.app, shop.store).await);

    // A later refusal that concerns the sender withdraws its proof; a quota does not.
    shop.choose(CONFIG_MAIL_TRANSPORT, "smtp").await.unwrap();
    for (code, status, accepted) in [
        ("quota_exceeded", 402, true),
        ("domain_not_verified", 400, false),
    ] {
        shop.stub.script(SendAnswer::Refuse {
            status,
            code,
            retry_after: None,
        });
        try_sender(None).await;
        let chosen = shop.choose(CONFIG_MAIL_TRANSPORT, "kulamail").await;
        assert_eq!(chosen.is_ok(), accepted, "{code}");
        shop.choose(CONFIG_MAIL_TRANSPORT, "smtp").await.unwrap();
    }
    // A proof obtained with a former key no longer counts.
    let third = "ml_live_send_key_000003";
    shop.stub.add_key(third, "SENDING_ACCESS", SPACE, false);
    shop.kula
        .replace_send_key(shop.admin, shop.connection, third)
        .await
        .unwrap();
    assert!(!try_sender(None).await.send_key_waiting_for_test);
    assert_eq!(
        code_of(
            shop.config
                .update_values(
                    Scope::Global,
                    &[CONFIG_MAIL_TRANSPORT, CONFIG_MAIL_SENDER_EMAIL].map(|path| {
                        gelyan_core::ConfigValueUpdate {
                            module_id: MAIL_MODULE_ID.to_owned(),
                            path: path.to_owned(),
                            value: Some(json!(if path == CONFIG_MAIL_TRANSPORT {
                                "kulamail"
                            } else {
                                other
                            })),
                            inherit: false,
                        }
                    }),
                )
                .await
        ),
        "kulamail_not_ready"
    );
}

/// R07: the retirement decides on the status read under the activation lock.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r07_a_connection_activated_meanwhile_is_not_retired(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    shop.stub.add_key(
        "ml_live_send_key_00000b",
        "SENDING_ACCESS",
        "space_b",
        false,
    );
    let b = shop
        .kula
        .connect(
            shop.admin,
            shop.entity,
            Mode::Live,
            "ml_live_send_key_00000b",
        )
        .await
        .unwrap()
        .id;
    shop.kula
        .test(
            shop.admin,
            b,
            shop.store,
            None,
            Some("controle@example.invalid"),
        )
        .await
        .unwrap();
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('gelyan:kulamail-activation', 0))")
        .execute(&mut *lock)
        .await
        .unwrap();
    // Both wait on the lock; activation is first in its queue.
    let wait_for = async |waiting: i64| {
        loop {
            let n: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks l JOIN pg_database d ON d.oid = l.database
                 WHERE d.datname = current_database() AND l.locktype = 'advisory' AND NOT l.granted",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if n == waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (kula, admin, first) = (shop.kula.clone(), shop.admin, shop.connection);
    let activate = tokio::spawn(async move { kula.activate(admin, b, false, Some(first)).await });
    wait_for(1).await;
    let kula = shop.kula.clone();
    let retire = tokio::spawn(async move { kula.retire(admin, b).await });
    wait_for(2).await;
    lock.commit().await.unwrap();
    activate.await.unwrap().expect("activated");
    assert_eq!(code_of(retire.await.unwrap()), "connection_in_use");
    assert!(store_is_ready(&shop.app, shop.store).await);
    // A second retirement of the former connection changes and audits nothing.
    assert_eq!(
        code_of(shop.kula.retire(admin, shop.connection).await),
        "connection_retired"
    );
}

/// R08: after a repair, one endpoint remains and its secret verifies a callback.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r08_a_repair_always_ends_with_a_working_webhook(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let (kula, admin, id) = (&shop.kula, shop.admin, shop.connection);
    let message = shop.stub.message_to("controle@example.invalid");
    let token = shop.token().await;
    let proves = async |event: &str| {
        let secret = shop.stub.webhook_secret();
        let now = OffsetDateTime::now_utc();
        let (header, body) = callback(
            &secret,
            event,
            "email.sent",
            (SPACE, true),
            &message,
            now,
            None,
        );
        kula.receive_callback(token, &header, &body, now).await
    };
    kula.register_webhook(admin, id, ORIGIN, false)
        .await
        .unwrap();
    proves("evt-1").await.expect("signed with the new secret");

    // A wrong secret was pasted: the repair replaces the endpoint.
    kula.set_webhook_secret(admin, id, "whsec_wrong_paste_000000001")
        .await
        .unwrap();
    assert!(proves("evt-2").await.is_err());
    kula.register_webhook(admin, id, ORIGIN, false)
        .await
        .unwrap();
    proves("evt-3").await.expect("repaired");
    assert_eq!(shop.stub.webhooks().len(), 1);

    // Another public address replaces the former one.
    let moved = "https://www.boutique.example";
    // It may serve another copy of this shop, so its removal is confirmed first (N03).
    assert_eq!(
        code_of(kula.register_webhook(admin, id, moved, false).await),
        "webhook_address_in_use"
    );
    assert_eq!(shop.stub.webhooks().len(), 1);
    proves("evt-3b")
        .await
        .expect("the former address still works");
    let view = kula.register_webhook(admin, id, moved, true).await.unwrap();
    assert_eq!(view.callback_origin.as_deref(), Some(moved));
    proves("evt-4").await.expect("moved");
    let endpoints = shop.stub.webhooks();
    assert_eq!(endpoints.len(), 1);
    assert!(endpoints[0]["url"].as_str().unwrap().starts_with(moved));

    // A refused creation leaves the working endpoint and its secret in place.
    shop.stub.refuse_webhook_creation();
    assert!(
        kula.register_webhook(admin, id, ORIGIN, true)
            .await
            .is_err()
    );
    assert_eq!(shop.stub.webhooks().len(), 1);
    proves("evt-5").await.expect("unchanged");

    // N02: a secret proved earlier, then renewed at the provider, is replaced by a repair.
    shop.stub.renew_webhook_secret();
    assert!(proves("evt-6").await.is_err());
    kula.register_webhook(admin, id, moved, false)
        .await
        .unwrap();
    proves("evt-7").await.expect("repaired after a renewal");
}

/// N01: a refused diagnostic test blocks a new choice, never a store already in service.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn n01_a_refused_test_keeps_a_store_in_service(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    shop.stub.script(SendAnswer::Refuse {
        status: 400,
        code: "domain_not_verified",
        retry_after: None,
    });
    shop.kula
        .test(
            shop.admin,
            shop.connection,
            shop.store,
            None,
            Some("controle@example.invalid"),
        )
        .await
        .unwrap();
    let proof = || store_proof(&shop.app, shop.store);
    assert_eq!(proof().await.unwrap(), StoreProof::Refused);
    // Another mail setting is still saved, and messages still leave.
    shop.choose(
        gelyan_core::mail::CONFIG_MAIL_SENDER_NAME,
        "Nouvelle enseigne",
    )
    .await
    .unwrap();
    let email = shop.order_mail("cliente@example.invalid").await;
    shop.run(email).await.unwrap();
    assert_eq!(
        code_of(
            shop.choose(CONFIG_MAIL_SENDER_EMAIL, "autre@boutique.example")
                .await
        ),
        "kulamail_not_ready"
    );
    // With its own transport and sender, the store is not concerned by a global change, until
    // it inherits the unproved sender.
    let own = async |inherit: bool| {
        let updates = [
            (CONFIG_MAIL_TRANSPORT, "kulamail"),
            (CONFIG_MAIL_SENDER_EMAIL, "no-reply@kopang.test"),
        ]
        .map(|(path, value)| gelyan_core::ConfigValueUpdate {
            module_id: MAIL_MODULE_ID.to_owned(),
            path: path.to_owned(),
            value: (!inherit).then(|| json!(value)),
            inherit,
        });
        shop.config
            .update_values(Scope::Store(shop.store), &updates)
            .await
    };
    own(false).await.unwrap();
    shop.choose(CONFIG_MAIL_SENDER_EMAIL, "autre@boutique.example")
        .await
        .unwrap();
    assert_eq!(code_of(own(true).await), "kulamail_not_ready");
    assert_eq!(proof().await.unwrap(), StoreProof::Refused);
    // A sender never accepted with the key in use holds no proof at all.
    sqlx::query("DELETE FROM kulamail_sender_tests WHERE outcome = 'accepted'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(proof().await.unwrap(), StoreProof::Missing);
}

/// R09: a pause gives the claimed messages back, and a new key resumes the exhausted ones.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r09_a_paused_sweep_consumes_nothing(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let mut emails = Vec::new();
    for i in 0..3 {
        let email = shop.order_mail(&format!("pause{i}@example.invalid")).await;
        shop.run(email).await.unwrap();
        emails.push(email);
    }
    let checks = async || -> Vec<(i32, bool)> {
        sqlx::query_as(
            "SELECT checks, next_check_at IS NULL FROM kulamail_deliveries ORDER BY checks",
        )
        .fetch_all(&shop.app)
        .await
        .unwrap()
    };
    let unpause = async || {
        sqlx::query("UPDATE kulamail_lookup_budgets SET paused_until = NULL, refused_until = NULL")
            .execute(&shop.app)
            .await
            .unwrap();
    };
    age_all(&pool, &emails, "1 hour").await;
    for (status, after) in [
        (429, [(0, false), (0, false), (0, false)]),
        (401, [(0, false), (0, false), (0, false)]),
        // An outage counts for the message that was looked up, not for the others.
        (500, [(0, false), (0, false), (1, false)]),
    ] {
        shop.stub.set_failing(Some((status, None)));
        let calls = shop.stub.requests().len();
        shop.kula.sweep().await.unwrap();
        assert_eq!(shop.stub.requests().len(), calls + 1, "{status}");
        assert_eq!(checks().await, after, "{status}");
        assert_eq!(shop.kula.sweep().await.unwrap(), 0, "paused");
        unpause().await;
    }
    for _ in 0..20 {
        age_all(&pool, &emails, "50 hours").await;
        shop.kula.sweep().await.unwrap();
        unpause().await;
    }
    assert!(checks().await.iter().all(|(_, over)| *over), "exhausted");

    shop.stub.set_failing(None);
    for email in &emails {
        // Keep them inside the provider's retention.
        age(&pool, *email, "-900 hours").await;
    }
    shop.kula
        .set_full_key(shop.admin, shop.connection, Some(FULL_KEY))
        .await
        .unwrap();
    assert_eq!(shop.kula.sweep().await.unwrap(), 3);
}

/// R11 and R12: a retired connection accepts no change and stays listed until its keys go.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn r11_r12_a_retired_connection_is_listed_and_frozen(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let (admin, id) = (shop.admin, shop.connection);
    shop.choose(CONFIG_MAIL_TRANSPORT, "smtp").await.unwrap();
    let audited = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM kulamail_connection_audit")
            .fetch_one(&shop.app)
            .await
            .unwrap()
    };
    // The connection is retired while the provider answers: nothing is written.
    for step in 0..3 {
        let before = audited().await;
        let gate = shop.stub.hold();
        let kula = shop.kula.clone();
        let pending = tokio::spawn(async move {
            match step {
                0 => kula.replace_send_key(admin, id, SEND_KEY).await,
                1 => kula.set_full_key(admin, id, Some(FULL_KEY)).await,
                _ => kula.register_webhook(admin, id, ORIGIN, false).await,
            }
        });
        shop.stub.held().await;
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("ALTER TABLE kulamail_connections DISABLE TRIGGER USER")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE kulamail_connections SET status = 'retired', retired_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(gate);
        assert_eq!(code_of(pending.await.unwrap()), "connection_changed");
        assert_eq!(audited().await, before);
        sqlx::query(
            "UPDATE kulamail_connections SET status = 'active', retired_at = NULL WHERE id = $1",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("ALTER TABLE kulamail_connections ENABLE TRIGGER USER")
            .execute(&pool)
            .await
            .unwrap();
    }
    assert!(
        shop.stub.webhooks().is_empty(),
        "the orphan endpoint was removed"
    );

    shop.kula.retire(admin, id).await.unwrap();
    let listed = shop.kula.overview().await.unwrap().connections;
    assert_eq!(listed.len(), 1);
    assert!(listed[0].status == "retired" && listed[0].retired_at.is_some());
    sqlx::query("UPDATE kulamail_connections SET retired_at = now() - interval '31 days'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("SELECT purge_kulamail_data()")
        .execute(&shop.app)
        .await
        .unwrap();
    assert!(
        shop.kula.overview().await.unwrap().connections.is_empty(),
        "nothing left to announce"
    );
}
