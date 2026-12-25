//! Regressions found by the second independent review of P1.3e (ids `P13E-…`).

use super::*;
use gelyan_core::privacy::handling::{self, Handler};
use gelyan_core::privacy::{
    CapabilityPurpose, PrivacyRequestInput, PrivacyRight, confirm_verification, export,
    submit_request,
};

use super::super::privacy_acceptance as privacy_kit;
use time::Duration as Span;

/// The worker dies after the handoff: its lease expires, its task is gone.
async fn kill_worker(shop: &Shop, email: Uuid) {
    let task = {
        let (mail, app) = (shop.mail.clone(), shop.app.clone());
        tokio::spawn(async move { run_email_job(&mail, &app, email).await })
    };
    shop.stub.held().await;
    task.abort();
    let _ = task.await;
    assert_eq!(state(&shop.app, email).await.status, "sending");
}

/// P13E-003: a proof received before the worker stopped settles the message. No second request.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_003_a_proved_receipt_is_never_sent_twice(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    for (kind, bounce, status, shown) in [
        ("email.delivered", None, "sent", "delivered"),
        ("email.bounced", Some("HARD"), "sent", "bounced"),
    ] {
        let address = format!("preuve-{shown}@example.invalid");
        let (_, email) = shop.receipt(&address).await;
        let guard = shop.stub.hold();
        kill_worker(&shop, email).await;
        let message = shop.stub.message_to(&address);
        drop(guard);
        shop.notify(
            &format!("evt-{shown}"),
            kind,
            &message,
            OffsetDateTime::now_utc(),
            bounce,
        )
        .await;
        let sends = shop.stub.sends().len();
        shop.run(email).await.unwrap();
        assert_eq!(state(&shop.app, email).await.status, status);
        assert_eq!(shop.shown(email).await.item.state, shown);
        assert!(shop.decide(email, false, None).await.is_err(), "no retry");
        assert_eq!(shop.stub.sends().len(), sends, "{shown}");
    }
}

/// P13E-006: after a temporary refusal by KulaMail, the message keeps its provider until
/// someone decides otherwise.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_006_an_attempted_message_keeps_its_provider(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let (_, email) = shop.receipt("route@example.invalid").await;
    shop.stub.script(SendAnswer::Refuse {
        status: 429,
        code: "rate_limited",
        retry_after: Some("1"),
    });
    assert!(shop.run(email).await.is_err());
    shop.choose(CONFIG_MAIL_TRANSPORT, "smtp").await.unwrap();
    shop.run(email).await.unwrap();
    assert_eq!(shop.smtp.sends.load(Ordering::SeqCst), 0);
    let shown = shop.shown(email).await;
    assert_eq!(shown.item.failure_code.as_deref(), Some("relay_changed"));
    assert!(shown.item.requires_relay_decision && shown.item.needs_attention);
    shop.decide(email, true, None).await.unwrap();
    shop.run(email).await.unwrap();
    assert_eq!(shop.smtp.sends.load(Ordering::SeqCst), 1);
    assert_eq!(shop.shown(email).await.item.state, "relayed");
}

/// P13E-031: an outage after an uncertain SMTP attempt does not erase the doubt.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_031_an_smtp_outage_keeps_the_doubt(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await;
    let email = shop.order_mail("doute@example.invalid").await;
    shop.smtp
        .script(Err(EmailTransportError::uncertain("smtp_outcome_unknown")));
    shop.run(email).await.unwrap();
    shop.decide(email, false, None).await.unwrap();
    shop.smtp
        .script(Err(EmailTransportError::transient("smtp_connect_failed")));
    assert!(shop.run(email).await.is_err());
    let shop = shop.connect().await;
    let sends = shop.stub.sends().len();
    shop.run(email).await.unwrap();
    let row = state(&shop.app, email).await;
    assert_eq!(
        (row.status.as_str(), row.failure_code.as_deref()),
        ("uncertain", Some("relay_changed"))
    );
    assert_eq!(shop.stub.sends().len(), sends, "nothing left");
    shop.decide(email, true, None).await.unwrap();
    shop.run(email).await.unwrap();
    assert_eq!(shop.stub.sends().len(), sends + 1);
    assert_eq!(shop.shown(email).await.item.state, "accepted");
}

/// P13E-007: an answer that comes back after the lease was lost belongs to its own request.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_007_a_late_answer_stays_on_its_own_request(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let address = "generation@example.invalid";
    let email = shop.order_mail(address).await;
    let guard = shop.stub.hold();
    let slow = {
        let (mail, app) = (shop.mail.clone(), shop.app.clone());
        tokio::spawn(async move { run_email_job(&mail, &app, email).await })
    };
    shop.stub.held().await;
    // Another worker took the lease over, found no way to repeat the request, and an operator
    // asked for a new one whose outcome is still unknown.
    let mut tx = pool.begin().await.unwrap();
    for sql in [
        "ALTER TABLE kulamail_deliveries DISABLE TRIGGER USER",
        "ALTER TABLE email_outbox DISABLE TRIGGER USER",
        "UPDATE async_jobs SET locked_at = now() + interval '1 second' WHERE job_type = 'email.deliver' AND status = 'processing'",
        "UPDATE kulamail_deliveries SET outcome_open = FALSE, abandoned = TRUE",
        "INSERT INTO kulamail_deliveries (email_id, generation, connection_id, space_id, mode, idempotency_key, request_digest)
         SELECT email_id, 2, connection_id, space_id, mode, idempotency_key || '-next', request_digest FROM kulamail_deliveries",
        "ALTER TABLE kulamail_deliveries ENABLE TRIGGER USER",
        "ALTER TABLE email_outbox ENABLE TRIGGER USER",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    tx.commit().await.unwrap();
    drop(guard);
    slow.await.unwrap().unwrap();
    let rows: Vec<(i32, Option<String>, bool)> = sqlx::query_as(
        "SELECT generation, provider_message_id, outcome_open FROM kulamail_deliveries
         WHERE email_id = $1 ORDER BY generation",
    )
    .bind(email)
    .fetch_all(&shop.app)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [
            (1, Some(shop.stub.message_to(address).id), false),
            (2, None, true)
        ]
    );
    assert_eq!(state(&shop.app, email).await.status, "sending");
}

/// P13E-013: a replay tells the current state without its date. A refusal dated afterwards wins.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_013_a_dated_refusal_wins_over_an_undated_state(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    for complaint_first in [false, true] {
        let address = format!("ordre-{complaint_first}@example.invalid");
        let (_, email) = shop.receipt(&address).await;
        shop.stub.script(SendAnswer::AcceptThenLose);
        assert!(shop.run(email).await.is_err());
        let message = shop.stub.message_to(&address);
        shop.stub
            .edit(&message.id, |m| m.status = "DELIVERED".into());
        // The answer is read after the provider recorded the refusal.
        let guard = shop.stub.hold();
        let task = {
            let (mail, app) = (shop.mail.clone(), shop.app.clone());
            tokio::spawn(async move { run_email_job(&mail, &app, email).await })
        };
        shop.stub.held().await;
        let refused_at = OffsetDateTime::now_utc();
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(guard);
        task.await.unwrap().unwrap();
        assert_eq!(shop.shown(email).await.item.state, "delivered");
        let (kind, state) = if complaint_first {
            ("email.complained", "complained")
        } else {
            ("email.bounced", "bounced")
        };
        shop.notify(
            &format!("evt-{state}"),
            kind,
            &message,
            refused_at,
            (!complaint_first).then_some("HARD"),
        )
        .await;
        let shown = shop.shown(email).await;
        assert_eq!(shown.item.state, state);
        assert!(shown.item.needs_attention);
    }
}

/// P13E-028: the handoff keeps the provider's date, and the alert does not start over.
/// P13E-051: the sent stage of a replay is shown.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_028_a_recovered_handoff_keeps_its_date(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let two_hours_ago = OffsetDateTime::now_utc() - Span::hours(2);
    for (address, by_callback) in [
        ("date-rejeu@example.invalid", false),
        ("date-retour@example.invalid", true),
    ] {
        let (_, email) = shop.receipt(address).await;
        shop.stub.script(SendAnswer::AcceptThenLose);
        assert!(shop.run(email).await.is_err());
        age(&pool, email, "2 hours").await;
        let message = shop.stub.message_to(address);
        shop.stub.edit(&message.id, |m| {
            m.created_at = two_hours_ago;
            m.status = "SENT".into();
        });
        if by_callback {
            let now = OffsetDateTime::now_utc();
            shop.notify("evt-sent", "email.sent", &message, now, None)
                .await;
        } else {
            shop.run(email).await.unwrap();
        }
        let shown = shop.shown(email).await;
        assert_eq!(shown.item.state, "sent", "{address}");
        let gap = shown.item.accepted_at.unwrap() - two_hours_ago;
        assert!(gap.abs() < Span::minutes(1), "{address}: {gap}");
        assert!(shown.item.unconfirmed && shown.item.needs_attention);
    }
}

/// P13E-011: nothing is followed again once the address was erased.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_011_a_late_event_does_not_reopen_an_erased_message(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let address = "oubli@example.invalid";
    let (order_id, ..) = place_bank_order(&shop.app, address, "v1.0-fr").await;
    let email = intent_of(&shop.app, "order_confirmation", "order_id", order_id).await;
    shop.run(email).await.unwrap();
    let message = shop.stub.message_to(address);
    force_anonymize_order(&pool, order_id).await;
    // That fixture bypasses the trigger of the orders that erases the copy of the address.
    sqlx::query(
        "UPDATE email_outbox_recipients SET recipient_email = NULL, erased_at = now() WHERE email_id = $1",
    )
    .bind(email)
    .execute(&pool)
    .await
    .unwrap();
    let now = OffsetDateTime::now_utc();
    shop.notify("evt-tard", "email.bounced", &message, now, Some("HARD"))
        .await;
    let shown = shop.shown(email).await;
    assert_eq!(shown.item.state, "accepted");
    assert!(
        !shown.item.needs_attention
            && shown.actions.close_bases.is_empty()
            && !shown.actions.can_retry
    );
    let unlinked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM kulamail_events WHERE dedupe_key = 'evt-tard' AND delivery_id IS NULL",
    )
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(unlinked, 1, "purged with the unlinked events");
}

/// A verified access and erasure request whose messages go through KulaMail.
pub(super) struct PrivacyCase {
    pub(super) pool: PgPool,
    mail: Arc<MailService>,
    storage: Arc<dyn MediaStorage>,
    pub(super) handler: Handler,
    pub(super) id: Uuid,
    key: gelyan_core::privacy::CapabilityKey,
}

impl PrivacyCase {
    pub(super) async fn open(owner: &PgPool, shop: &Shop, address: &str) -> Self {
        let pool = privacy_kit::connect_as_privacy(owner).await;
        let granted: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM privacy_access_grants)")
                .fetch_one(owner)
                .await
                .unwrap();
        if !granted {
            privacy_kit::grant(&pool, shop.admin).await;
        }
        let customer = privacy_kit::account(owner, address, "Léa", "Martin").await;
        let kula = Arc::new(KulamailService::new(
            pool.clone(),
            shop.config.clone(),
            KulamailClient::loopback_stub(&shop.stub.origin).unwrap(),
            false,
        ));
        let mail = Arc::new(service_with(
            &pool,
            shop.config.clone(),
            vec![Arc::new(KulamailEmailTransport::new(kula))],
            false,
            None,
        ));
        submit_request(
            &pool,
            PrivacyRequestInput {
                rights: vec![PrivacyRight::Access, PrivacyRight::Erasure],
                given_name: "Léa".into(),
                family_name: "Martin".into(),
                reply_email: address.into(),
                order_references: None,
                details: None,
            },
        )
        .await
        .unwrap();
        let id = privacy_kit::latest_request(owner, address).await;
        let challenge: Uuid = sqlx::query_scalar(
            "SELECT id FROM privacy_verification_challenges WHERE request_id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let key = shop.config.privacy_capability_key();
        confirm_verification(
            &pool,
            &key,
            &key.issue(CapabilityPurpose::Verify, challenge),
        )
        .await
        .unwrap();
        let handler = Handler {
            admin_id: shop.admin,
        };
        privacy_kit::approve_record(&pool, handler, id, "customer", customer).await;
        let dir = std::env::temp_dir().join(format!("gelyan-kula-privacy-{}", Uuid::now_v7()));
        Self {
            pool,
            mail,
            storage: Arc::new(LocalMediaStorage::new(dir)),
            handler,
            id,
            key,
        }
    }

    pub(super) async fn revision(&self) -> i32 {
        privacy_kit::revision(&self.pool, self.id).await
    }

    pub(super) async fn export(&self) -> Uuid {
        let revision = self.revision().await;
        export::prepare_export(
            &self.pool,
            self.storage.as_ref(),
            self.handler,
            self.id,
            revision,
        )
        .await
        .unwrap()
    }

    pub(super) async fn erase(&self) -> Result<serde_json::Value, GelyanError> {
        let revision = self.revision().await;
        handling::execute_erasure(&self.pool, self.handler, self.id, revision).await
    }

    pub(super) async fn message(&self, template: &str) -> Uuid {
        privacy_kit::latest_intent(&self.pool, template, self.id).await
    }

    pub(super) async fn send(&self, email: Uuid) -> Result<(), GelyanError> {
        run_email_job(&self.mail, &self.pool, email).await
    }

    /// Same as [`Shop::notify`], with the role that sees privacy messages.
    pub(super) async fn notify(
        &self,
        shop: &Shop,
        event: &str,
        kind: &str,
        email: Uuid,
        hard: bool,
    ) {
        let id: String =
            sqlx::query_scalar("SELECT provider_message_id FROM email_outbox WHERE id = $1")
                .bind(email)
                .fetch_one(&self.pool)
                .await
                .unwrap();
        let message = shop
            .stub
            .messages()
            .into_iter()
            .find(|m| m.id == id)
            .unwrap();
        let (header, body) = callback(
            SECRET,
            event,
            kind,
            (SPACE, true),
            &message,
            OffsetDateTime::now_utc(),
            hard.then_some("HARD"),
        );
        shop.kula
            .receive_callback(
                shop.token().await,
                &header,
                &body,
                OffsetDateTime::now_utc(),
            )
            .await
            .unwrap();
        let recorded: Uuid =
            sqlx::query_scalar("SELECT id FROM kulamail_events WHERE dedupe_key = $1")
                .bind(event)
                .fetch_one(&self.pool)
                .await
                .unwrap();
        process_event(&self.pool, recorded).await.unwrap();
    }
}

/// P13E-001: the copy must have reached the requester before anything is erased.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_001_a_refused_link_never_allows_the_erasure(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    for (n, last) in ["bounced", "delivered", "downloaded"]
        .into_iter()
        .enumerate()
    {
        let case =
            PrivacyCase::open(&pool, &shop, &format!("effacement-{n}@example.invalid")).await;
        let export_id = case.export().await;
        let link = case.message("privacy_export_ready").await;
        case.send(link).await.unwrap();
        // Accepted by KulaMail, nothing known yet.
        assert_eq!(
            code_of(case.erase().await),
            "privacy_export_required_first",
            "{last}"
        );
        let kind = if last == "delivered" {
            "email.delivered"
        } else {
            "email.bounced"
        };
        case.notify(&shop, &format!("evt-{n}"), kind, link, last != "delivered")
            .await;
        // Same answer from the routine itself, whoever calls it.
        let direct =
            sqlx::query_scalar::<_, serde_json::Value>("SELECT privacy_execute_erasure($1, $2)")
                .bind(case.id)
                .bind(uuid::Uuid::nil())
                .fetch_one(&case.pool)
                .await;
        assert!(direct.is_err());
        if last == "downloaded" {
            let token = case.key.issue(CapabilityPurpose::Download, export_id);
            export::download_export(&case.pool, case.storage.as_ref(), &case.key, &token)
                .await
                .unwrap();
        }
        if last == "bounced" {
            assert_eq!(code_of(case.erase().await), "privacy_export_required_first");
        } else {
            case.erase().await.unwrap_or_else(|e| panic!("{last}: {e}"));
        }
    }
}

/// P13E-002: a refused extension notice restores the original deadline, and another dated
/// notice confirms the extension.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_002_a_refused_notice_restores_the_deadline(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let case = PrivacyCase::open(&pool, &shop, "delai@example.invalid").await;
    let original = case.due().await;
    let revision = case.revision().await;
    handling::extend_deadline(&case.pool, case.handler, case.id, revision, 2, "Volume")
        .await
        .unwrap();
    assert_eq!(case.due().await, original, "not notified yet");
    let notice = case.message("privacy_response").await;
    case.send(notice).await.unwrap();
    assert_eq!(case.due().await, original, "accepted, not delivered yet");
    case.notify(&shop, "evt-remis", "email.delivered", notice, false)
        .await;
    assert!(case.due().await > original);
    case.notify(&shop, "evt-delai", "email.bounced", notice, true)
        .await;
    assert_eq!(case.due().await, original);

    let detail = handling::get_request(&case.pool, case.handler, case.id)
        .await
        .unwrap();
    assert!(detail.extension_notice_refused);
    let hand = async |at| {
        let revision = case.revision().await;
        handling::record_extension_handoff(&case.pool, case.handler, case.id, revision, "post", at)
            .await
    };
    let now = OffsetDateTime::now_utc();
    assert_eq!(
        code_of(hand(now + Span::hours(1)).await),
        "invalid_handoff_date"
    );
    // A notice given too late confirms nothing: the alert and the original deadline stay.
    let mut owner = pool.begin().await.unwrap();
    for sql in [
        "ALTER TABLE privacy_requests DISABLE TRIGGER USER",
        "UPDATE privacy_requests SET response_due_at = now() - interval '1 minute'",
        "ALTER TABLE privacy_requests ENABLE TRIGGER USER",
    ] {
        sqlx::query(sql).execute(&mut *owner).await.unwrap();
    }
    owner.commit().await.unwrap();
    hand(now).await.unwrap();
    let detail = handling::get_request(&case.pool, case.handler, case.id)
        .await
        .unwrap();
    assert!(detail.extension_notice_refused && detail.summary.overdue);
    let mut owner = pool.begin().await.unwrap();
    for sql in [
        "ALTER TABLE privacy_requests DISABLE TRIGGER USER",
        "UPDATE privacy_requests SET response_due_at = received_at + interval '1 month'",
        "ALTER TABLE privacy_requests ENABLE TRIGGER USER",
    ] {
        sqlx::query(sql).execute(&mut *owner).await.unwrap();
    }
    owner.commit().await.unwrap();
    assert!(case.due().await > original);
    let detail = handling::get_request(&case.pool, case.handler, case.id)
        .await
        .unwrap();
    assert!(!detail.extension_notice_refused);
}

impl PrivacyCase {
    pub(super) async fn due(&self) -> OffsetDateTime {
        handling::get_request(&self.pool, self.handler, self.id)
            .await
            .unwrap()
            .summary
            .due_at
    }
}

/// P13E-042: an expired download link is not replayed, whatever the first attempt gave.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_042_an_expired_export_link_is_not_sent_again(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let case = PrivacyCase::open(&pool, &shop, "lien@example.invalid").await;
    case.export().await;
    let link = case.message("privacy_export_ready").await;
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(case.send(link).await.is_err());
    let sends = shop.stub.sends().len();
    let mut tx = pool.begin().await.unwrap();
    for sql in [
        "ALTER TABLE privacy_exports DISABLE TRIGGER USER",
        "UPDATE privacy_exports SET created_at = created_at - interval '25 hours', expires_at = expires_at - interval '25 hours'",
        "ALTER TABLE privacy_exports ENABLE TRIGGER USER",
    ] {
        sqlx::query(sql).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    case.send(link).await.unwrap();
    assert_eq!(shop.stub.sends().len(), sends);
    let row = state(&case.pool, link).await;
    assert_eq!(
        (row.status.as_str(), row.failure_code.as_deref()),
        ("uncertain", Some("link_expired"))
    );
    assert!(get_email_outbox_detail(&shop.app, link).await.is_err());
    assert_eq!(code_of(case.erase().await), "privacy_export_required_first");
}

/// Same shop, in an environment closed to customers (`open = false`) or not.
fn environment(shop: &Shop, open: bool) -> (Arc<KulamailService>, Arc<ConfigService>) {
    let config = Arc::new(ConfigService::clone(&shop.config).with_kulamail_test_spaces(!open));
    let kula = Arc::new(KulamailService::new(
        shop.app.clone(),
        config.clone(),
        KulamailClient::loopback_stub(&shop.stub.origin).unwrap(),
        false,
    ));
    (kula, config)
}

const TEST_KEY: &str = "ml_test_send_key_000001";
const TEST_SPACE: &str = "space_test";

/// P13E-004: a shop open to customers never sends through a test space.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_004_a_test_space_only_serves_a_closed_shop(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await;
    shop.stub
        .add_key(TEST_KEY, "SENDING_ACCESS", TEST_SPACE, true);
    let (closed, closed_config) = environment(&shop, false);
    let id = closed
        .connect(shop.admin, shop.entity, Mode::Test, TEST_KEY)
        .await
        .unwrap()
        .id;
    closed
        .test(shop.admin, id, shop.store, None, None)
        .await
        .unwrap();
    assert!(closed.overview().await.unwrap().test_spaces_allowed);
    assert_eq!(
        code_of(shop.kula.activate(shop.admin, id, true, None).await),
        "kulamail_test_space_refused"
    );
    closed.activate(shop.admin, id, true, None).await.unwrap();
    // Opening the shop: the selection is refused, and so is every message of a copied setting.
    assert_eq!(
        code_of(shop.choose(CONFIG_MAIL_TRANSPORT, "kulamail").await),
        "kulamail_test_space_refused"
    );
    let email = shop.order_mail("ouverte@example.invalid").await;
    let replayed = shop.order_mail("reprise@example.invalid").await;
    set_mail_value(&shop.app, CONFIG_MAIL_TRANSPORT, json!("kulamail")).await;
    let preproduction = Arc::new(service_with(
        &shop.app,
        closed_config,
        vec![Arc::new(KulamailEmailTransport::new(closed))],
        false,
        None,
    ));
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(
        run_email_job(&preproduction, &shop.app, replayed)
            .await
            .is_err()
    );
    let sends = shop.stub.sends().len();
    for id in [email, replayed] {
        shop.run(id).await.unwrap();
        let shown = shop.shown(id).await;
        assert_eq!(
            shown.item.failure_code.as_deref(),
            Some("kulamail_test_space_refused")
        );
        assert!(shown.item.needs_attention);
    }
    assert_eq!(shop.stub.sends().len(), sends);
    assert!(shop.shown(replayed).await.item.simulated);
}

/// P13E-005: a key that the provider refuses proves no sender any more.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_005_a_revoked_key_proves_nothing(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let proof = || store_proof(&shop.app, shop.store);
    shop.stub.revoke_key(SEND_KEY);
    assert_eq!(code_of(shop.test().await), "kulamail_invalid_key");
    assert_eq!(proof().await.unwrap(), StoreProof::Refused);
    let view = shop.kula.connection(shop.connection).await.unwrap();
    assert!(view.send_key_refused && view.senders.iter().all(|s| !s.tested));
    // A store in service accepts an unrelated change; choosing KulaMail again is refused.
    shop.choose("reply_to", "contact@kopang.test")
        .await
        .unwrap();
    shop.choose(CONFIG_MAIL_TRANSPORT, "smtp").await.unwrap();
    assert_eq!(
        code_of(shop.choose(CONFIG_MAIL_TRANSPORT, "kulamail").await),
        "kulamail_not_ready"
    );
    // A working key restores the proof, whichever way it comes back.
    shop.stub.add_key(SEND_KEY, "SENDING_ACCESS", SPACE, false);
    let view = shop.test().await.unwrap();
    assert!(!view.send_key_refused);
    shop.choose(CONFIG_MAIL_TRANSPORT, "kulamail")
        .await
        .unwrap();
    assert_eq!(proof().await.unwrap(), StoreProof::Ready);
}

/// Counter-review D3: a refusal met by a customer message counts as much as one met by a test.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_005_a_key_refused_to_the_worker_proves_nothing(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let email = shop.order_mail("cle@example.invalid").await;
    shop.stub.revoke_key(SEND_KEY);
    shop.run(email).await.unwrap();
    assert_eq!(
        state(&shop.app, email).await.failure_code.as_deref(),
        Some("kulamail_invalid_key")
    );
    assert!(
        shop.kula
            .connection(shop.connection)
            .await
            .unwrap()
            .send_key_refused
    );
    // The privacy worker has its own role: it records the refusal too.
    sqlx::query("UPDATE kulamail_connections SET refused_key_revision = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let case = PrivacyCase::open(&pool, &shop, "cle-rgpd@example.invalid").await;
    case.export().await;
    let link = case.message("privacy_export_ready").await;
    case.send(link).await.unwrap();
    assert!(
        shop.kula
            .connection(shop.connection)
            .await
            .unwrap()
            .send_key_refused
    );
    shop.choose(CONFIG_MAIL_TRANSPORT, "smtp").await.unwrap();
    assert_eq!(
        code_of(shop.choose(CONFIG_MAIL_TRANSPORT, "kulamail").await),
        "kulamail_not_ready"
    );
}

/// P13E-008, P13E-009: the facts decide which reasons close a message.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_008_the_reason_to_close_follows_the_facts(pool: PgPool) {
    use DecisionBasis::{ConfirmedAtProvider, HandledOtherwise};
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let refuse = || {
        shop.stub.script(SendAnswer::Refuse {
            status: 402,
            code: "quota_exceeded",
            retry_after: None,
        });
    };
    let (_, receipt) = shop.receipt("quota@example.invalid").await;
    refuse();
    shop.run(receipt).await.unwrap();
    for basis in [ConfirmedAtProvider, HandledOtherwise] {
        assert_eq!(code_of(shop.close(receipt, basis).await), "not_closable");
    }
    assert!(shop.shown(receipt).await.item.needs_attention);

    let order = shop.order_mail("commande@example.invalid").await;
    refuse();
    shop.run(order).await.unwrap();
    assert_eq!(
        shop.shown(order).await.actions.close_bases,
        [HandledOtherwise]
    );
    assert_eq!(
        code_of(shop.close(order, ConfirmedAtProvider).await),
        "decision_not_applicable"
    );
    let decisions: i64 = sqlx::query_scalar("SELECT count(*) FROM mail_delivery_decisions")
        .fetch_one(&shop.app)
        .await
        .unwrap();
    assert_eq!(decisions, 0);
    shop.close(order, HandledOtherwise).await.unwrap();

    // Really uncertain: both are possible for an order, one for a receipt.
    for receipt in [false, true] {
        let address = format!("incertain-{receipt}@example.invalid");
        let email = if receipt {
            shop.receipt(&address).await.1
        } else {
            shop.order_mail(&address).await
        };
        shop.stub.script(SendAnswer::AcceptThenLose);
        assert!(shop.run(email).await.is_err());
        age(&pool, email, "25 hours").await;
        shop.run(email).await.unwrap();
        let bases = shop.shown(email).await.actions.close_bases;
        assert_eq!(bases.contains(&HandledOtherwise), !receipt);
        assert!(bases.contains(&ConfirmedAtProvider));
    }
}

/// P13E-010: a decision covers what the operator saw, nothing that came later.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_010_a_stale_screen_closes_nothing(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let address = "perime@example.invalid";
    let email = shop.order_mail(address).await;
    shop.run(email).await.unwrap();
    let now = OffsetDateTime::now_utc();
    let message = shop.stub.message_to(address);
    shop.notify("evt-1", "email.bounced", &message, now, Some("HARD"))
        .await;
    let seen = shop.shown(email).await.revision;
    shop.notify("evt-2", "email.complained", &message, now, None)
        .await;
    let basis = DecisionBasis::HandledOtherwise;
    assert_eq!(
        code_of(close_email(&shop.app, email, shop.admin, basis, &seen).await),
        "delivery_changed"
    );
    assert!(shop.shown(email).await.item.needs_attention);
    shop.close(email, basis).await.unwrap();
    assert!(!shop.shown(email).await.item.needs_attention);
}

/// P13E-014, P13E-019, P13E-022, P13E-047: one registration at a time, and no endpoint is left
/// behind without its secret.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_014_webhook_registrations_do_not_cross(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let (admin, id) = (shop.admin, shop.connection);
    let origin = "https://api.example.test";
    let register = || {
        let kula = shop.kula.clone();
        tokio::spawn(async move { kula.register_webhook(admin, id, origin, false).await })
    };
    let guard = shop.stub.hold();
    let first = register();
    shop.stub.held().await;
    assert_eq!(code_of(register().await.unwrap()), "webhook_repair_running");
    // A secret typed by hand meanwhile wins, and the new endpoint is removed.
    shop.kula
        .set_webhook_secret(admin, id, SECRET)
        .await
        .unwrap();
    drop(guard);
    assert_eq!(code_of(first.await.unwrap()), "connection_changed");
    assert!(shop.stub.webhooks().is_empty());

    // A worker stopped while it held the reservation blocks nobody for long.
    sqlx::query(
        "UPDATE kulamail_connections SET webhook_lease = uuidv7(), webhook_lease_until = now() - interval '1 second'",
    )
    .execute(&shop.app)
    .await
    .unwrap();
    register().await.unwrap().unwrap();
    assert_eq!(shop.stub.webhooks().len(), 1);

    // The storage refuses the new endpoint: the provider keeps the former one only.
    let before = shop.stub.webhooks();
    sqlx::query(
        "ALTER TABLE kulamail_connection_audit ADD CONSTRAINT broken CHECK (action <> 'webhook_registered') NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(register().await.unwrap().is_err());
    assert_eq!(shop.stub.webhooks(), before);

    // A proof signed with a former secret does not validate the one in use.
    shop.kula
        .set_webhook_secret(admin, id, SECRET)
        .await
        .unwrap();
    let last = shop.test().await.unwrap();
    assert_eq!(last.last_test.unwrap().callback_at, None);
    let message = shop.stub.messages().pop().unwrap();
    let now = OffsetDateTime::now_utc();
    shop.notify("evt-preuve", "email.sent", &message, now, None)
        .await;
    let current = async || {
        let view = shop.kula.connection(id).await.unwrap();
        let test = view.last_test.unwrap();
        (test.callback_at.is_some(), test.callback_current)
    };
    assert_eq!(current().await, (true, true));
    shop.kula
        .set_webhook_secret(admin, id, "whsec_another_secret_0001")
        .await
        .unwrap();
    assert_eq!(current().await, (true, false));
}

/// P13E-020: an administrator retires the connection they saw, never another one.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_020_an_activation_names_what_it_replaces(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    shop.stub.add_key(
        "ml_live_send_key_000002",
        "SENDING_ACCESS",
        "space_2",
        false,
    );
    let other = shop
        .kula
        .connect(
            shop.admin,
            shop.entity,
            Mode::Live,
            "ml_live_send_key_000002",
        )
        .await
        .unwrap()
        .id;
    let recipient = Some("controle@example.invalid");
    shop.kula
        .test(shop.admin, other, shop.store, None, recipient)
        .await
        .unwrap();
    for seen in [None, Some(other)] {
        assert_eq!(
            code_of(shop.kula.activate(shop.admin, other, false, seen).await),
            "connection_changed"
        );
    }
    assert!(store_is_ready(&shop.app, shop.store).await);
    shop.kula
        .activate(shop.admin, other, false, Some(shop.connection))
        .await
        .unwrap();
}

/// P13E-048: a space stays with its legal entity while a retired connection still follows it.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_048_a_followed_space_keeps_its_entity(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await;
    let draft = shop
        .kula
        .connect(shop.admin, shop.entity, Mode::Live, SEND_KEY)
        .await
        .unwrap()
        .id;
    shop.kula.retire(shop.admin, draft).await.unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO legal_entities SELECT (jsonb_populate_record(e, jsonb_build_object(
             'id', uuidv7(), 'code', 'autre', 'legal_name', 'Autre société', 'siren', '552100554', 'siret', '55210055400013',
             'vat_number', NULL))).* FROM legal_entities e WHERE e.id = $1 RETURNING id",
    )
    .bind(shop.entity)
    .fetch_one(&pool)
    .await
    .unwrap();
    let connect = |entity| shop.kula.connect(shop.admin, entity, Mode::Live, SEND_KEY);
    assert_eq!(
        code_of(connect(other).await),
        "kulamail_space_already_connected"
    );
    connect(shop.entity).await.unwrap();
}

/// Accepted messages whose status is due now.
pub(super) async fn due_messages(pool: &PgPool, shop: &Shop, n: usize) -> Vec<Uuid> {
    let mut emails = Vec::new();
    for i in 0..n {
        let email = shop.order_mail(&format!("suivi-{i}@example.invalid")).await;
        shop.run(email).await.unwrap();
        age(pool, email, "2 hours").await;
        emails.push(email);
    }
    emails
}

pub(super) type Lookup = (i32, bool, Option<OffsetDateTime>, bool);

pub(super) async fn lookup_of(app: &PgPool, email: Uuid) -> Lookup {
    sqlx::query_as(
        "SELECT checks, next_check_at <= now(), last_checked_at, check_claimed_until IS NULL
         FROM kulamail_deliveries WHERE email_id = $1",
    )
    .bind(email)
    .fetch_one(app)
    .await
    .unwrap()
}

/// P13E-023, P13E-025, P13E-026: one budget per key, real waiting times, and a date only for a
/// lookup that happened.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_025_lookups_share_one_budget(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let emails = due_messages(&pool, &shop, 3).await;
    let untouched = (0, true, None, true);

    // The provider asks to slow down: the operator learns it, with the real delay.
    shop.stub.set_failing(Some((429, Some("600"))));
    let wait = |error: GelyanError| match error {
        GelyanError::TooManyRequests {
            code,
            retry_after_secs,
            ..
        } => (code, retry_after_secs.unwrap()),
        other => panic!("{other:?}"),
    };
    let first = wait(shop.kula.check_now(emails[0]).await.unwrap_err());
    assert_eq!(first, ("kulamail_rate_limited".to_owned(), 600));
    shop.stub.set_failing(None);
    let calls = shop.stub.lookups().len();
    let (code, seconds) = wait(shop.kula.check_now(emails[1]).await.unwrap_err());
    assert_eq!(code, "checks_paused");
    assert!((590..=600).contains(&seconds), "{seconds}");
    let (code, seconds) = wait(shop.kula.check_now(emails[0]).await.unwrap_err());
    assert_eq!(code, "checked_recently");
    // Every known constraint counts, not only the one of this message.
    assert!((590..=600).contains(&seconds), "{seconds}");
    assert_eq!(shop.stub.lookups().len(), calls);
    assert_eq!(lookup_of(&shop.app, emails[1]).await, untouched);

    // The daily budget covers the sweep and the operators.
    sqlx::query(
        "UPDATE kulamail_lookup_budgets SET paused_until = NULL, lookups_today = 5000, last_lookup_at = now()",
    )
    .execute(&shop.app)
    .await
    .unwrap();
    assert_eq!(shop.kula.sweep().await.unwrap(), 0);
    let (code, _) = wait(shop.kula.check_now(emails[1]).await.unwrap_err());
    assert_eq!(code, "checks_daily_limit");
    assert_eq!(shop.stub.lookups().len(), calls);
    assert_eq!(lookup_of(&shop.app, emails[1]).await, untouched);

    // A spent second is told apart, and two workers share the rest.
    sqlx::query(
        "UPDATE kulamail_lookup_budgets SET lookups_today = 0, lookups_this_second = 5,
                last_lookup_at = now() + interval '2 seconds'",
    )
    .execute(&shop.app)
    .await
    .unwrap();
    let (code, _) = wait(shop.kula.check_now(emails[1]).await.unwrap_err());
    assert_eq!(code, "checks_busy");
    sqlx::query("UPDATE kulamail_lookup_budgets SET last_lookup_at = NULL")
        .execute(&shop.app)
        .await
        .unwrap();
    due_messages(&pool, &shop, 7).await;
    let (a, b) = tokio::join!(shop.kula.sweep(), shop.kula.sweep());
    assert_eq!(a.unwrap() + b.unwrap(), 10);
    assert_eq!(shop.stub.lookups().len(), calls + 10);
    let spent: i32 = sqlx::query_scalar("SELECT lookups_today FROM kulamail_lookup_budgets")
        .fetch_one(&shop.app)
        .await
        .unwrap();
    assert_eq!(spent, 10);
}

/// P13E-012: the key, the address and the pause are read again right before each request.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_012_an_erased_address_stops_a_running_lookup(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let address = "recherche@example.invalid";
    let email = shop.order_mail(address).await;
    shop.stub.script(SendAnswer::AcceptThenLose);
    assert!(shop.run(email).await.is_err());
    let guard = shop.stub.hold();
    let check = {
        let kula = shop.kula.clone();
        tokio::spawn(async move { kula.check_now(email).await })
    };
    shop.stub.held().await;
    sqlx::query(
        "UPDATE email_outbox_recipients SET recipient_email = NULL, erased_at = now() WHERE email_id = $1",
    )
    .bind(email)
    .execute(&pool)
    .await
    .unwrap();
    drop(guard);
    assert_eq!(code_of(check.await.unwrap()), "recipient_erased");
    assert_eq!(shop.stub.lookups().len(), 1, "the search only");
}

/// P13E-045, P13E-046: one sweep is queued, and a stopped
/// worker loses nothing.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_046_a_stopped_sweep_loses_no_lookup(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let emails = due_messages(&pool, &shop, 2).await;
    sqlx::query("UPDATE kulamail_deliveries SET checks = 4")
        .execute(&shop.app)
        .await
        .unwrap();
    let guard = shop.stub.hold();
    let sweep = {
        let kula = shop.kula.clone();
        tokio::spawn(async move { kula.sweep().await })
    };
    shop.stub.held().await;
    sweep.abort();
    let _ = sweep.await;
    drop(guard);
    let mut left = Vec::new();
    for email in &emails {
        left.push(lookup_of(&shop.app, *email).await);
    }
    left.sort_by_key(|row| row.3);
    assert!(matches!(left[0], (4, true, Some(_), false)), "{left:?}");
    assert_eq!(left[1], (4, true, None, true));
    sqlx::query("UPDATE kulamail_deliveries SET check_claimed_until = now() WHERE check_claimed_until IS NOT NULL")
        .execute(&shop.app)
        .await
        .unwrap();
    assert_eq!(shop.kula.sweep().await.unwrap(), 2);

    // Two schedulers at once queue one sweep, and another one only after it ends.
    let insert = "INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
                  VALUES ('default', 'mail.kulamail_sweep', '{}', 1) ON CONFLICT DO NOTHING";
    let mut counts = Vec::new();
    for finish in [false, false, true] {
        if finish {
            sqlx::query("UPDATE async_jobs SET status = 'completed', completed_at = now() WHERE job_type = 'mail.kulamail_sweep'")
                .execute(&shop.app)
                .await
                .unwrap();
        }
        counts.push(
            sqlx::query(insert)
                .execute(&shop.app)
                .await
                .unwrap()
                .rows_affected(),
        );
    }
    assert_eq!(counts, [1, 0, 1]);
}

/// P13E-027: the status and the delay announced before a truncated body still count.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_027_a_truncated_refusal_keeps_its_meaning(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let email = shop.order_mail("tronque@example.invalid").await;
    shop.stub.script(SendAnswer::Truncated {
        status: 429,
        retry_after: "900",
    });
    assert!(shop.run(email).await.is_err());
    let row = shop.shown(email).await.item;
    assert_eq!(row.failure_code.as_deref(), Some("kulamail_rate_limited"));
    let wait = row.next_attempt_at.unwrap() - OffsetDateTime::now_utc();
    assert!(wait > Span::minutes(14), "{wait}");
}

/// P13E-015: the time limit covers every request, and a slow connection does not hold
/// the others back.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_015_a_sweep_ends_on_time(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let emails = due_messages(&pool, &shop, 4).await;
    // The second lookup would end after 12 s: the sweep cuts it at 9 s. The last tenth of the
    // limit gives the message back, so it leaves a loaded database one second to write.
    shop.stub.slow_lookups(Some(Duration::from_secs(6)));
    let started = std::time::Instant::now();
    let checked = shop
        .kula
        .sweep_within(Duration::from_secs(10))
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(11));
    assert_eq!((checked, shop.stub.lookups().len()), (1, 2));
    // The interrupted one comes back later, uncounted. The others are still due.
    let mut rows = Vec::new();
    for email in &emails {
        let (checks, due, seen, free) = lookup_of(&shop.app, *email).await;
        assert!(free);
        rows.push((checks, due, seen.is_some()));
    }
    rows.sort();
    assert_eq!(
        rows,
        [
            (0, false, true),
            (0, true, false),
            (0, true, false),
            (1, false, true)
        ]
    );
}

/// P13E-029: the case shows the same receipt state after the queue is purged.
/// P13E-032: the access export tells the handoff state, whatever the transport proved.
/// P13E-041, P13E-052: a decision to take is not a slow queue, nor a planned retry.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_029_a_purge_keeps_the_receipt_state(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await;
    let (smtp_case, smtp) = shop.receipt("smtp@example.invalid").await;
    shop.run(smtp).await.unwrap();
    let shop = shop.connect().await;
    let mut cases = vec![(smtp_case, "relayed")];
    for state in ["blocked", "delivered", "complained", "bounced"] {
        let address = format!("purge-{state}@example.invalid");
        let (case, email) = shop.receipt(&address).await;
        if state == "blocked" {
            shop.stub.script(SendAnswer::Suppress);
        }
        shop.run(email).await.unwrap();
        if state != "blocked" {
            let message = shop.stub.message_to(&address);
            let now = OffsetDateTime::now_utc();
            let reason = (state == "bounced").then_some("HARD");
            shop.notify(
                &format!("evt-{state}"),
                &format!("email.{state}"),
                &message,
                now,
                reason,
            )
            .await;
        }
        cases.push((case, state));
    }
    let health = mail_delivery_health(&shop.app).await.unwrap();
    assert_eq!(
        (health.status, health.sending),
        (MailHealthStatus::Degraded, MailHealthStatus::Ok)
    );
    let shown = async || {
        let mut states = Vec::new();
        for (case, _) in &cases {
            let file = review::detail(&shop.app, *case, None)
                .await
                .unwrap()
                .summary;
            states.push((*case, file.receipt_state.unwrap()));
        }
        states
    };
    let before = shown().await;
    for ((_, expected), (_, state)) in cases.iter().zip(&before) {
        assert_eq!(expected, state);
    }
    let mut tx = pool.begin().await.unwrap();
    for sql in [
        "ALTER TABLE email_outbox DISABLE TRIGGER USER",
        "UPDATE email_outbox SET created_at = created_at - interval '1200 days',
                updated_at = updated_at - interval '1200 days', accepted_at = accepted_at - interval '1200 days'",
        "ALTER TABLE email_outbox ENABLE TRIGGER USER",
    ] {
        sqlx::query(sql).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    for _ in 0..2 {
        sqlx::query("SELECT purge_email_outbox()")
            .execute(&shop.app)
            .await
            .unwrap();
    }
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM email_outbox WHERE template_id = 'withdrawal_acknowledgment'",
    )
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(left, 0);
    assert_eq!(shown().await, before);

    let (case, email) = shop.receipt("reprise@example.invalid").await;
    shop.stub.script(SendAnswer::Refuse {
        status: 429,
        code: "rate_limited",
        retry_after: None,
    });
    assert!(shop.run(email).await.is_err());
    let summary = review::detail(&shop.app, case, None).await.unwrap().summary;
    assert!(summary.receipt_retrying && !summary.receipt_needs_attention);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_032_the_export_tells_every_handoff(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let case = PrivacyCase::open(&pool, &shop, "copie@example.invalid").await;
    let revision = case.revision().await;
    handling::extend_deadline(&case.pool, case.handler, case.id, revision, 1, "Volume")
        .await
        .unwrap();
    let notice = case.message("privacy_response").await;
    shop.stub.script(SendAnswer::Refuse {
        status: 402,
        code: "quota_exceeded",
        retry_after: None,
    });
    case.send(notice).await.unwrap();
    let messages: serde_json::Value = sqlx::query_scalar("SELECT privacy_subject_messages($1, $2)")
        .bind(case.id)
        .bind(shop.admin)
        .fetch_one(&case.pool)
        .await
        .unwrap();
    let of = |template: &str| {
        messages
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["message"] == template)
            .unwrap()
            .clone()
    };
    let refused = of("privacy_response");
    assert_eq!(refused["state"], "failed");
    assert!(refused["state_at"].is_string() && refused["delivery_status"].is_null());
    assert!(refused["handed_over_at"].is_null());
    assert_eq!(of("privacy_verification")["state"], "waiting");
    assert!(!messages.to_string().contains("provider_message_id"));
}

/// P13E-030: only the proof that an open connection relies on outlives the retention.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p13e_030_obsolete_sender_tests_are_purged(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    shop.stub.script(SendAnswer::Refuse {
        status: 400,
        code: "domain_not_verified",
        retry_after: None,
    });
    shop.test().await.unwrap();
    shop.test().await.unwrap();
    // The key was replaced since: another revision proves the sender now.
    shop.stub
        .add_key("ml_live_send_key_000009", "SENDING_ACCESS", SPACE, false);
    shop.kula
        .replace_send_key(shop.admin, shop.connection, "ml_live_send_key_000009")
        .await
        .unwrap();
    shop.test().await.unwrap();
    shop.test().await.unwrap();
    let purge = async || {
        sqlx::query("SELECT purge_kulamail_data()")
            .execute(&shop.app)
            .await
            .unwrap();
        sqlx::query_as::<_, (i32, String)>(
            "SELECT key_revision, outcome FROM kulamail_sender_tests ORDER BY id",
        )
        .fetch_all(&shop.app)
        .await
        .unwrap()
    };
    assert_eq!(purge().await.len(), 5, "nothing is old yet");
    sqlx::query("UPDATE kulamail_sender_tests SET started_at = started_at - interval '401 days'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(purge().await, [(2, "accepted".to_owned())]);
    assert!(store_is_ready(&shop.app, shop.store).await);
}

/// Counter-review D6: a doubt that an operator settled does not come back with a later refusal.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn counter_d6_a_settled_doubt_stays_settled(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await;
    let email = shop.order_mail("tranche@example.invalid").await;
    shop.smtp
        .script(Err(EmailTransportError::uncertain("smtp_outcome_unknown")));
    shop.run(email).await.unwrap();
    shop.decide(email, true, None).await.unwrap();
    shop.smtp
        .script(Err(EmailTransportError::transient("smtp_connect_failed")));
    assert!(shop.run(email).await.is_err());
    let unresolved: bool =
        sqlx::query_scalar("SELECT outcome_unresolved FROM email_outbox WHERE id = $1")
            .bind(email)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!unresolved);
}

/// Counter-review D5: a lookup waits for the settlement of the same message, without a deadlock.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn counter_d5_a_lookup_and_a_settlement_do_not_block_each_other(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let email = due_messages(&pool, &shop, 1).await[0];
    // The lookup claimed the message and waits for the budget, held for a moment.
    let mut first = shop.app.begin().await.unwrap();
    sqlx::query("SELECT key_fingerprint FROM kulamail_lookup_budgets FOR UPDATE")
        .execute(&mut *first)
        .await
        .unwrap();
    let lookup = tokio::spawn({
        let kula = shop.kula.clone();
        async move { kula.check_now(email).await }
    });
    let pause = || tokio::time::sleep(std::time::Duration::from_millis(400));
    pause().await;
    // Meanwhile the settlement takes the delivery, then its event needs the connection.
    let mut settling = shop.app.begin().await.unwrap();
    sqlx::query("SELECT id FROM kulamail_deliveries WHERE email_id = $1 FOR UPDATE")
        .bind(email)
        .execute(&mut *settling)
        .await
        .unwrap();
    first.commit().await.unwrap();
    pause().await;
    sqlx::query("SELECT id FROM kulamail_connections WHERE id = $1 FOR KEY SHARE")
        .bind(shop.connection)
        .execute(&mut *settling)
        .await
        .unwrap();
    settling.commit().await.unwrap();
    lookup.await.unwrap().unwrap();
}

/// Counter-review D7: an erased message leaves the lookups of its connection to the others.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn counter_d7_an_erased_message_does_not_hold_the_others(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None)
        .await
        .connect()
        .await
        .with_full_key()
        .await;
    let emails = due_messages(&pool, &shop, 3).await;
    sqlx::query(
        "UPDATE kulamail_deliveries SET request_digest = NULL,
                next_check_at = next_check_at - interval '1 day' WHERE email_id = $1",
    )
    .bind(emails[0])
    .execute(&shop.app)
    .await
    .unwrap();
    assert_eq!(shop.kula.sweep().await.unwrap(), 2);
    let left: Option<OffsetDateTime> =
        sqlx::query_scalar("SELECT next_check_at FROM kulamail_deliveries WHERE email_id = $1")
            .bind(emails[0])
            .fetch_one(&shop.app)
            .await
            .unwrap();
    assert_eq!(left, None);
}

/// Runs the data changes of the real restore script.
pub(super) async fn hold_restored_mail(pool: &PgPool) {
    let script = include_str!("../../../../scripts/hold-restored-mail.sql");
    let changes = &script[script.find("DELETE FROM async_jobs").unwrap()..];
    let changes = &changes[..changes.find("COMMIT;").unwrap()];
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("BEGIN; {changes} COMMIT;")))
        .execute(pool)
        .await
        .unwrap();
}

/// Counter-review D1: after a restore, an invoice sealed again and a pending refund wait for an
/// operator. Runs the data changes of the real script.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn counter_d1_a_restored_shop_repeats_no_invoice_and_no_refund(pool: PgPool) {
    let dir = std::env::temp_dir().join(format!("gelyan-restore-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(dir));
    let shop = shop_on_smtp(&pool, Some(storage.clone()))
        .await
        .connect()
        .await;
    let (order, _, total) = place_bank_order(&shop.app, "facture@example.invalid", "v1.0-fr").await;
    pay_order(&shop.app, order, total, shop.admin).await;
    let invoice = invoice_of(&shop.app, order, shop.admin).await;
    for kind in ["payment.execute_refund", "stripe.execute_refund"] {
        sqlx::query("INSERT INTO async_jobs (job_type, payload) VALUES ($1, '{}')")
            .bind(kind)
            .execute(&shop.app)
            .await
            .unwrap();
    }
    hold_restored_mail(&pool).await;

    render_pending(&shop.app, &storage, invoice.id).await;
    let email = intent_of(&shop.app, "invoice", "invoice_id", invoice.id).await;
    let row = state(&shop.app, email).await;
    assert_eq!(
        (row.status.as_str(), row.failure_code.as_deref()),
        ("failed", Some("restored_from_backup"))
    );
    assert!(claim_email_job(&shop.app, email).await.is_none());
    let active: (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE queue = 'default'), count(*) FILTER (WHERE queue = 'restored')
         FROM async_jobs WHERE job_type LIKE '%execute_refund' AND status = 'pending'",
    )
    .fetch_one(&shop.app)
    .await
    .unwrap();
    assert_eq!(active, (0, 2));
    let sends = shop.stub.sends().len();
    // The operator found no trace of it: one decision sends it once.
    shop.decide(email, false, None).await.unwrap();
    shop.run(email).await.unwrap();
    assert_eq!(shop.stub.sends().len(), sends + 1);
}

/// P14H-009: after a restore, the refund and label queues are released by separate family-scoped
/// commands; a cross-family id modifies zero rows, and the correct command affects exactly one.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p14h_009_restore_release_commands_are_family_scoped(pool: PgPool) {
    let mut refund_ids = Vec::new();
    for kind in ["payment.execute_refund", "stripe.execute_refund"] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO async_jobs (job_type, payload) VALUES ($1, '{}') RETURNING id",
        )
        .bind(kind)
        .fetch_one(&pool)
        .await
        .unwrap();
        refund_ids.push(id);
    }
    let label_id: Uuid = sqlx::query_scalar(
        "INSERT INTO async_jobs (job_type, payload)
         VALUES ('shipping.create_label', '{}') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    hold_restored_mail(&pool).await;
    let held: (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE job_type IN ('payment.execute_refund', 'stripe.execute_refund')),
                count(*) FILTER (WHERE job_type = 'shipping.create_label')
           FROM async_jobs WHERE queue = 'restored'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(held, (2, 1), "both families are held in the restored queue");

    // The refund command must ignore the label job, and the label command must ignore refunds.
    let refund_release = "UPDATE async_jobs SET queue = 'default', run_at = now()
                           WHERE id = $1 AND queue = 'restored'
                             AND job_type IN ('payment.execute_refund', 'stripe.execute_refund')
                           RETURNING id";
    let label_release = "UPDATE async_jobs SET queue = 'default', run_at = now()
                          WHERE id = $1 AND queue = 'restored'
                            AND job_type = 'shipping.create_label'
                          RETURNING id";
    for refund_id in &refund_ids {
        let cross: Option<Uuid> = sqlx::query_scalar(label_release)
            .bind(refund_id)
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert!(cross.is_none(), "label command must not release a refund");
    }
    let cross: Option<Uuid> = sqlx::query_scalar(refund_release)
        .bind(label_id)
        .fetch_optional(&pool)
        .await
        .unwrap();
    assert!(
        cross.is_none(),
        "refund command must not release a label job"
    );
    let still_held: (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE job_type IN ('payment.execute_refund', 'stripe.execute_refund')),
                count(*) FILTER (WHERE job_type = 'shipping.create_label')
           FROM async_jobs WHERE queue = 'restored'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(still_held, (2, 1), "cross-family commands changed nothing");

    // Correct commands release exactly their own family.
    for refund_id in &refund_ids {
        let released: Option<Uuid> = sqlx::query_scalar(refund_release)
            .bind(refund_id)
            .fetch_optional(&pool)
            .await
            .unwrap();
        assert_eq!(released, Some(*refund_id));
    }
    let released_label: Option<Uuid> = sqlx::query_scalar(label_release)
        .bind(label_id)
        .fetch_optional(&pool)
        .await
        .unwrap();
    assert_eq!(released_label, Some(label_id));
    let queues: (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE queue = 'default'),
                count(*) FILTER (WHERE queue = 'restored')
           FROM async_jobs WHERE id = ANY($1)",
    )
    .bind(
        refund_ids
            .iter()
            .copied()
            .chain(std::iter::once(label_id))
            .collect::<Vec<_>>(),
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(queues, (3, 0));
}
