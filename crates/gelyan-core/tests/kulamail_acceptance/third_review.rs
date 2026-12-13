//! Regressions found by the third independent review of P1.3e (ids `P13E-057` to `P13E-074`).

use super::second_review::{PrivacyCase, due_messages, hold_restored_mail, lookup_of};
use super::*;
use gelyan_core::privacy::handling;
use time::Duration as Span;

/// Owner-side fixture: change rows that the triggers protect.
async fn force(pool: &PgPool, table: &str, change: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "BEGIN; ALTER TABLE {table} DISABLE TRIGGER USER; {change};
         ALTER TABLE {table} ENABLE TRIGGER USER; COMMIT;"
    )))
    .execute(pool)
    .await
    .unwrap();
}

async fn extend(case: &PrivacyCase) -> Uuid {
    let revision = case.revision().await;
    handling::extend_deadline(&case.pool, case.handler, case.id, revision, 2, "Volume")
        .await
        .unwrap();
    case.message("privacy_response").await
}

async fn detail(case: &PrivacyCase) -> handling::RequestDetail {
    handling::get_request(&case.pool, case.handler, case.id)
        .await
        .unwrap()
}

/// P13E-057: the daily purge of the address does not hide a refusal while the request is open.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_057_a_purged_notice_can_still_be_refused(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    for closed in [false, true] {
        let address = format!("purge-{closed}@example.invalid");
        let case = PrivacyCase::open(&pool, &shop, &address).await;
        let original = case.due().await;
        let notice = extend(&case).await;
        case.send(notice).await.unwrap();
        case.notify(
            &shop,
            &format!("evt-{closed}-1"),
            "email.delivered",
            notice,
            false,
        )
        .await;
        assert!(case.due().await > original);
        age(&pool, notice, "2 days").await;
        sqlx::query("SELECT * FROM purge_email_outbox()")
            .execute(&shop.app)
            .await
            .unwrap();
        if closed {
            let revision = case.revision().await;
            handling::close_request(
                &case.pool,
                case.handler,
                case.id,
                revision,
                "refused",
                "Demande infondée",
            )
            .await
            .unwrap();
        }
        case.notify(
            &shop,
            &format!("evt-{closed}-2"),
            "email.bounced",
            notice,
            true,
        )
        .await;
        let (status, erased, idle): (Option<String>, bool, bool) = sqlx::query_as(
            "SELECT remote_status, request_digest IS NULL, next_check_at IS NULL
             FROM kulamail_deliveries WHERE email_id = $1",
        )
        .bind(notice)
        .fetch_one(&case.pool)
        .await
        .unwrap();
        assert!(
            erased && idle,
            "neither the address nor the lookups come back"
        );
        if closed {
            assert_eq!(
                status.as_deref(),
                Some("delivered"),
                "a closed request is over"
            );
        } else {
            assert_eq!(status.as_deref(), Some("bounced"));
            assert_eq!(case.due().await, original);
            assert!(detail(&case).await.extension_notice_refused);
        }
    }
}

/// P13E-062: a notice that KulaMail still holds, or whose delivery is only known after the
/// deadline, does not extend it.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_062_only_a_delivery_in_time_extends_the_deadline(pool: PgPool) {
    let shop = followed_shop(&pool).await;
    let case = PrivacyCase::open(&pool, &shop, "file@example.invalid").await;
    let original = case.due().await;
    let notice = extend(&case).await;
    case.send(notice).await.unwrap();
    assert_eq!(case.due().await, original);
    let shown = detail(&case).await;
    assert!(shown.extension_notice_pending && !shown.extension_notice_refused);
    case.notify(&shop, "evt-remis", "email.delivered", notice, false)
        .await;
    assert!(case.due().await > original);
    let shown = detail(&case).await;
    assert!(!shown.extension_notice_pending && !shown.extension_notice_refused);

    // The lookup tells « delivered » without a date, after the deadline.
    let case = PrivacyCase::open(&pool, &shop, "sans-date@example.invalid").await;
    let notice = extend(&case).await;
    case.send(notice).await.unwrap();
    force(
        &pool,
        "privacy_requests",
        &format!(
            "UPDATE privacy_requests SET response_due_at = now() WHERE id = '{}'",
            case.id
        ),
    )
    .await;
    let message = shop.stub.messages().pop().expect("stored by the provider");
    shop.stub
        .edit(&message.id, |m| m.status = "DELIVERED".into());
    let worker = KulamailService::new(
        case.pool.clone(),
        shop.config.clone(),
        KulamailClient::loopback_stub(&shop.stub.origin).unwrap(),
        false,
    );
    sqlx::query("UPDATE kulamail_deliveries SET next_check_at = now() WHERE email_id = $1")
        .bind(notice)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(worker.sweep().await.unwrap(), 1);
    let shown = detail(&case).await;
    assert_eq!(
        shown.messages.last().unwrap().delivery_status.as_deref(),
        Some("delivered")
    );
    assert!(shown.summary.overdue && shown.extension_notice_refused);
}

/// P13E-063, P13E-064: a simulated delivery allows nothing and is always told as such.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_063_a_simulated_delivery_proves_nothing(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let case = PrivacyCase::open(&pool, &shop, "simule@example.invalid").await;
    let original = case.due().await;
    let notice = extend(&case).await;
    case.send(notice).await.unwrap();
    case.export().await;
    let link = case.message("privacy_export_ready").await;
    case.send(link).await.unwrap();
    for (event, email) in [("evt-avis", notice), ("evt-lien", link)] {
        case.notify(&shop, event, "email.delivered", email, false)
            .await;
    }
    assert!(case.due().await > original);
    force(
        &pool,
        "kulamail_deliveries",
        "UPDATE kulamail_deliveries SET mode = 'test'",
    )
    .await;

    assert_eq!(case.due().await, original);
    assert_eq!(code_of(case.erase().await), "privacy_export_required_first");
    let shown = detail(&case).await;
    assert!(shown.extension_notice_refused);
    assert!(!shown.messages.is_empty() && shown.messages.iter().all(|m| m.simulated));
    let exported: serde_json::Value = sqlx::query_scalar("SELECT privacy_subject_messages($1, $2)")
        .bind(case.id)
        .bind(shop.admin)
        .fetch_one(&case.pool)
        .await
        .unwrap();
    let simulated = exported
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["simulated"] == true);
    assert_eq!(simulated.count(), 2, "{exported}");
}

/// P13E-058: an SMTP handoff cut by the backup does not move to KulaMail by a simple retry.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_058_a_restored_smtp_doubt_keeps_its_relay(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await;
    let email = shop.order_mail("coupure@example.invalid").await;
    shop.smtp.hang_after_send.store(true, Ordering::SeqCst);
    let task = {
        let (mail, app) = (shop.mail.clone(), shop.app.clone());
        tokio::spawn(async move { run_email_job(&mail, &app, email).await })
    };
    while shop.smtp.sends() == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    task.abort();
    let _ = task.await;
    assert_eq!(state(&shop.app, email).await.status, "sending");
    hold_restored_mail(&pool).await;

    let shop = shop.connect().await;
    let sends = shop.stub.sends().len();
    shop.decide(email, false, None).await.unwrap();
    shop.run(email).await.unwrap();
    assert_eq!(
        state(&shop.app, email).await.failure_code.as_deref(),
        Some("relay_changed")
    );
    assert_eq!(shop.stub.sends().len(), sends, "nothing left");
    shop.decide(email, true, None).await.unwrap();
    shop.run(email).await.unwrap();
    assert_eq!(shop.stub.sends().len(), sends + 1);
}

/// P13E-059: the late answer of an older test does not bring a refused key back, in use or not.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_059_a_late_answer_does_not_restore_a_refused_key(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    shop.choose(CONFIG_MAIL_TRANSPORT, "smtp").await.unwrap();
    for waiting in [false, true] {
        let key = if waiting {
            let key = "ml_live_send_key_000002";
            shop.stub.add_key(key, "SENDING_ACCESS", SPACE, false);
            shop.kula
                .replace_send_key(shop.admin, shop.connection, key)
                .await
                .unwrap();
            key
        } else {
            SEND_KEY
        };
        let before = shop.stub.sends().len();
        shop.stub
            .script(SendAnswer::AcceptSlowly(Duration::from_millis(600)));
        let slow = {
            let (kula, admin, id, store) =
                (shop.kula.clone(), shop.admin, shop.connection, shop.store);
            tokio::spawn(async move {
                kula.test(admin, id, store, None, Some("controle@example.invalid"))
                    .await
            })
        };
        while shop.stub.sends().len() == before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        shop.stub.revoke_key(key);
        // Met by another sender: the key is refused for all of them.
        let refused = shop
            .kula
            .test(
                shop.admin,
                shop.connection,
                shop.store,
                Some("autre@example.invalid"),
                Some("controle@example.invalid"),
            )
            .await;
        assert_eq!(code_of(refused), "kulamail_invalid_key");
        let view = slow.await.unwrap().unwrap();
        if waiting {
            assert!(
                view.send_key_waiting_for_test,
                "a refused key is not promoted"
            );
            assert!(view.senders.iter().all(|s| !s.tested_with_waiting_key));
        } else {
            assert!(view.send_key_refused && view.senders.iter().all(|s| !s.tested));
            assert!(
                shop.choose(CONFIG_MAIL_TRANSPORT, "kulamail")
                    .await
                    .is_err()
            );
        }
        // A test started after the refusal does.
        shop.stub.add_key(key, "SENDING_ACCESS", SPACE, false);
        let view = shop.test().await.unwrap();
        assert!(!view.send_key_refused && !view.send_key_waiting_for_test);
        assert!(view.senders.iter().any(|s| s.tested));
    }
}

/// P13E-060: the sheet is one snapshot. A complaint recorded while it is read is not covered by
/// the decision taken on it.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_060_a_sheet_is_one_snapshot(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let address = "instantane@example.invalid";
    let email = shop.order_mail(address).await;
    shop.run(email).await.unwrap();
    let message = shop.stub.message_to(address);
    let now = OffsetDateTime::now_utc();
    shop.notify("evt-rejet", "email.bounced", &message, now, Some("HARD"))
        .await;
    // Received now, applied between two reads of the sheet.
    let (header, body) = callback(
        SECRET,
        "evt-plainte",
        "email.complained",
        (SPACE, true),
        &message,
        now,
        None,
    );
    shop.kula
        .receive_callback(shop.token().await, &header, &body, now)
        .await
        .unwrap();
    let event: Uuid =
        sqlx::query_scalar("SELECT id FROM kulamail_events WHERE dedupe_key = 'evt-plainte'")
            .fetch_one(&shop.app)
            .await
            .unwrap();
    // The state is read first. The timeline is read last, and waits here for the operators.
    let mut other = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE admin_users IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *other)
        .await
        .unwrap();
    let sheet = {
        let app = shop.app.clone();
        tokio::spawn(async move { get_email_outbox_detail(&app, email).await })
    };
    tokio::time::sleep(Duration::from_millis(400)).await;
    process_event(&shop.app, event).await.unwrap();
    other.commit().await.unwrap();
    let shown = sheet.await.unwrap().unwrap();
    assert_eq!(shop.shown(email).await.item.state, "complained");
    assert_eq!(shown.item.state, "bounced");
    assert!(shown.timeline.iter().all(|fact| fact.code != "complained"));
    let basis = DecisionBasis::HandledOtherwise;
    assert_eq!(
        code_of(close_email(&shop.app, email, shop.admin, basis, &shown.revision).await),
        "delivery_changed"
    );
}

/// P13E-065: the retention removes the oldest facts first, never only the refusal.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_065_a_purge_keeps_the_last_refusal(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    for code in ["domain_not_verified", "quota_exceeded"] {
        shop.stub.script(SendAnswer::Refuse {
            status: 400,
            code,
            retry_after: None,
        });
        shop.test().await.unwrap();
    }
    let ready = async || store_proof(&shop.app, shop.store).await.unwrap() == StoreProof::Ready;
    assert!(!ready().await);
    sqlx::query("UPDATE kulamail_sender_tests SET started_at = started_at - interval '401 days'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("SELECT purge_kulamail_data()")
        .execute(&shop.app)
        .await
        .unwrap();
    assert!(!ready().await, "still refused");
    let left: Vec<String> =
        sqlx::query_scalar("SELECT outcome FROM kulamail_sender_tests ORDER BY id")
            .fetch_all(&shop.app)
            .await
            .unwrap();
    assert_eq!(
        left,
        ["accepted", "refused"],
        "the last proof and its refusal"
    );
}

async fn followed_shop(pool: &PgPool) -> Shop {
    shop_on_smtp(pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await
}

/// P13E-066: an erasure, or the removal of the key, stops a lookup that waits for its turn.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_066_a_waiting_lookup_reads_the_follow_up_again(pool: PgPool) {
    let shop = followed_shop(&pool).await;
    let emails = due_messages(&pool, &shop, 2).await;
    for (email, change, code) in [
        (
            emails[0],
            "UPDATE kulamail_deliveries SET request_digest = NULL, next_check_at = NULL WHERE email_id = $1",
            "recipient_erased",
        ),
        (
            emails[1],
            "UPDATE kulamail_connections SET full_key = NULL, full_key_fingerprint = NULL
             WHERE id = (SELECT connection_id FROM kulamail_deliveries WHERE email_id = $1)",
            "checks_busy",
        ),
    ] {
        let mut other = shop.app.begin().await.unwrap();
        sqlx::query("SELECT key_fingerprint FROM kulamail_lookup_budgets FOR UPDATE")
            .execute(&mut *other)
            .await
            .unwrap();
        let check = {
            let kula = shop.kula.clone();
            tokio::spawn(async move { kula.check_now(email).await })
        };
        tokio::time::sleep(Duration::from_millis(400)).await;
        sqlx::query(sqlx::AssertSqlSafe(change))
            .bind(email)
            .execute(&shop.app)
            .await
            .unwrap();
        other.commit().await.unwrap();
        assert_eq!(code_of(check.await.unwrap()), code);
        assert!(shop.stub.lookups().is_empty(), "{code}");
        let spent: i32 = sqlx::query_scalar("SELECT lookups_today FROM kulamail_lookup_budgets")
            .fetch_one(&shop.app)
            .await
            .unwrap();
        assert_eq!(spent, 0, "nothing was asked, nothing is spent");
    }
}

/// P13E-068: the limits follow the key, whatever connection holds it.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_068_a_reconnected_space_keeps_the_budget_of_its_key(pool: PgPool) {
    let shop = followed_shop(&pool).await;
    let email = due_messages(&pool, &shop, 1).await[0];
    sqlx::query(
        "UPDATE kulamail_lookup_budgets SET lookups_today = 5000, last_lookup_at = now(),
                paused_until = now() + interval '10 minutes', refused_until = now() + interval '1 hour'",
    )
    .execute(&shop.app)
    .await
    .unwrap();
    shop.choose(CONFIG_MAIL_TRANSPORT, "smtp").await.unwrap();
    shop.kula.retire(shop.admin, shop.connection).await.unwrap();
    let next = shop
        .kula
        .connect(shop.admin, shop.entity, Mode::Live, SEND_KEY)
        .await
        .unwrap()
        .id;
    assert_ne!(next, shop.connection);
    shop.kula
        .set_full_key(shop.admin, next, Some(FULL_KEY))
        .await
        .unwrap();
    let rows: Vec<(i32, bool, bool)> = sqlx::query_as(
        "SELECT lookups_today, paused_until > now(), refused_until IS NULL FROM kulamail_lookup_budgets",
    )
    .fetch_all(&shop.app)
    .await
    .unwrap();
    // The provider accepts the key again: its refusal is lifted, its rate limit is not.
    assert_eq!(rows, [(5000, true, true)]);
    assert_eq!(code_of(shop.kula.check_now(email).await), "checks_paused");
    assert!(shop.stub.lookups().is_empty());
}

/// P13E-069: the time limit covers the waits on the database too.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_069_a_locked_row_does_not_hold_the_sweep(pool: PgPool) {
    let shop = followed_shop(&pool).await;
    let email = due_messages(&pool, &shop, 1).await[0];
    let guard = shop.stub.hold();
    let sweep = {
        let kula = shop.kula.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let checked = kula.sweep_within(Duration::from_millis(600)).await;
            (checked, started.elapsed())
        })
    };
    shop.stub.held().await;
    let mut other = shop.app.begin().await.unwrap();
    sqlx::query("SELECT id FROM kulamail_deliveries WHERE email_id = $1 FOR UPDATE")
        .bind(email)
        .execute(&mut *other)
        .await
        .unwrap();
    drop(guard);
    tokio::time::sleep(Duration::from_millis(1_600)).await;
    other.commit().await.unwrap();
    let (checked, elapsed) = sweep.await.unwrap();
    assert_eq!(checked.unwrap(), 0);
    assert!(elapsed < Duration::from_millis(1_000), "{elapsed:?}");
    // Its claim ends by itself, then the message is looked up.
    assert_eq!(lookup_of(&shop.app, email).await.0, 0, "not counted");
    sqlx::query("UPDATE kulamail_deliveries SET check_claimed_until = now() WHERE check_claimed_until IS NOT NULL")
        .execute(&shop.app)
        .await
        .unwrap();
    age(&pool, email, "10 minutes").await;
    assert_eq!(shop.kula.sweep().await.unwrap(), 1);
}

/// P13E-070: an outage met by an older lookup does not shorten a longer pause.
/// P13E-071: the refusal of a replaced key does not pause its successor.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_070_a_late_failure_only_concerns_its_own_key(pool: PgPool) {
    let shop = followed_shop(&pool).await;
    let emails = due_messages(&pool, &shop, 3).await;
    shop.stub.set_failing(Some((500, None)));
    let late = |email| {
        let kula = shop.kula.clone();
        tokio::spawn(async move { kula.check_now(email).await })
    };
    let guard = shop.stub.hold();
    let task = late(emails[0]);
    shop.stub.held().await;
    sqlx::query("UPDATE kulamail_lookup_budgets SET paused_until = now() + interval '3 hours'")
        .execute(&shop.app)
        .await
        .unwrap();
    drop(guard);
    let _ = task.await.unwrap();
    let left: i64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM paused_until - now())::bigint FROM kulamail_lookup_budgets",
    )
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert!(left > 3 * 3_600 - 60, "{left}");
    sqlx::query("UPDATE kulamail_lookup_budgets SET paused_until = NULL")
        .execute(&shop.app)
        .await
        .unwrap();

    // The old key is refused while the new one is stored.
    shop.stub.set_failing(None);
    shop.stub.slow_lookups(Some(Duration::from_millis(700)));
    shop.stub.revoke_key(FULL_KEY);
    let calls = shop.stub.lookups().len();
    let task = late(emails[1]);
    while shop.stub.lookups().len() == calls {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let successor = "ml_live_full_key_000002";
    shop.stub.add_key(successor, "FULL_ACCESS", SPACE, false);
    shop.kula
        .set_full_key(shop.admin, shop.connection, Some(successor))
        .await
        .unwrap();
    assert_eq!(code_of(task.await.unwrap()), "kulamail_invalid_key");
    shop.stub.slow_lookups(None);
    shop.kula.check_now(emails[2]).await.unwrap();
}

/// P13E-067, P13E-074: the case itself lists the messages held by a restore and every request
/// made to KulaMail. Nobody else sees them, and the export never tells the references.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_067_a_held_privacy_message_is_decided_in_its_case(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let case = PrivacyCase::open(&pool, &shop, "dossier@example.invalid").await;
    let notice = extend(&case).await;
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(case.send(notice).await.is_err());
    hold_restored_mail(&pool).await;

    let shown = detail(&case).await;
    let held = shown.messages.last().unwrap();
    assert!(held.can_retry && shown.extension_notice_refused);
    let [reference] = shown.provider_references.as_slice() else {
        panic!("{:?}", shown.provider_references);
    };
    assert_eq!(reference.message, "privacy_response");
    assert_eq!(reference.provider_message_id, None, "the answer was lost");
    let body = shop.stub.messages().pop().unwrap().json();
    assert_eq!(body["tags"][CORRELATION_TAG], json!(reference.tracking_tag));

    let retry = async |revision, message| {
        handling::retry_message(&case.pool, case.handler, case.id, revision, message).await
    };
    let revision = case.revision().await;
    assert_eq!(code_of(retry(revision, Uuid::nil()).await), "not_found");
    assert_eq!(
        code_of(retry(revision - 1, held.id).await),
        "privacy_request_changed"
    );
    retry(revision, held.id).await.unwrap();
    let sends = shop.stub.sends().len();
    case.send(notice).await.unwrap();
    assert_eq!(shop.stub.sends().len(), sends + 1);
    let shown = detail(&case).await;
    assert!(shown.messages.iter().all(|m| !m.can_retry));
    assert_eq!(shown.provider_references.len(), 2, "one per request");
    assert!(shown.provider_references[1].provider_message_id.is_some());
    assert!(shown.extension_notice_pending);
    assert!(shown.summary.due_at - OffsetDateTime::now_utc() < Span::days(32));
}
