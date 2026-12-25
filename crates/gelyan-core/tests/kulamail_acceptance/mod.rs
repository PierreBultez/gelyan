//! Sprint P1.3e — KulaMail delivery and recovery (K1–K3 of
//! `docs/specs/kulamail-integration.md`), against a local stand-in for the provider.

use super::*;
use gelyan_core::mail::kulamail::client::CORRELATION_TAG;
use gelyan_core::mail::kulamail::connection::{ConnectionView, StoreProof, store_proof};
use gelyan_core::mail::kulamail::delivery::{DecisionBasis, close_email};
use gelyan_core::mail::kulamail::feedback::process_event;
use gelyan_core::mail::kulamail::{
    JOB_TYPE_KULAMAIL_EVENT, KulamailClient, KulamailEmailTransport, KulamailService, Mode,
};
use gelyan_core::withdrawals::{Declaration, review, submit};

pub mod stub;
use stub::{Message, SendAnswer, Stub, callback, sign};

const SEND_KEY: &str = "ml_live_send_key_000001";
const FULL_KEY: &str = "ml_live_full_key_000001";
const SECRET: &str = "whsec_synthetic_secret_000001";
const SPACE: &str = "space_live";
const ORIGIN: &str = "https://boutique.example";

struct Shop {
    app: PgPool,
    admin: Uuid,
    entity: Uuid,
    store: Uuid,
    stub: Stub,
    kula: Arc<KulamailService>,
    mail: Arc<MailService>,
    config: Arc<ConfigService>,
    connection: Uuid,
    smtp: Arc<SpyTransport>,
}

fn code_of<T: std::fmt::Debug>(result: Result<T, GelyanError>) -> String {
    match result.expect_err("must be refused") {
        GelyanError::Conflict { code, .. }
        | GelyanError::Validation { code, .. }
        | GelyanError::ForbiddenCode { code, .. }
        | GelyanError::TooManyRequests { code, .. } => code,
        GelyanError::Unauthorized { .. } => "unauthorized".to_owned(),
        GelyanError::NotFound { .. } => "not_found".to_owned(),
        other => panic!("unexpected error: {other:?}"),
    }
}

/// A seeded shop on SMTP, with a KulaMail space that nobody connected yet.
async fn shop_on_smtp(pool: &PgPool, media: Option<Arc<dyn MediaStorage>>) -> Shop {
    gelyan_core::install_test_catalog(pool).await.expect("seed");
    let app = connect_as_gelyan_app(pool).await;
    let admin = create_test_admin(pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let config = mail_config(&app, "smtp").await;
    set_mail_value(&app, CONFIG_MAIL_LINKS_BASE_URL, json!(ORIGIN)).await;
    let (store, entity): (Uuid, Uuid) = sqlx::query_as(
        "SELECT s.id, ch.legal_entity_id FROM stores s JOIN channels ch ON ch.id = s.channel_id
         ORDER BY s.id LIMIT 1",
    )
    .fetch_one(&app)
    .await
    .unwrap();
    let stub = Stub::start().await;
    stub.add_key(SEND_KEY, "SENDING_ACCESS", SPACE, false);
    stub.add_key(FULL_KEY, "FULL_ACCESS", SPACE, false);
    let kula = Arc::new(KulamailService::new(
        app.clone(),
        config.clone(),
        KulamailClient::loopback_stub(&stub.origin).unwrap(),
        false,
    ));
    let smtp = SpyTransport::new("smtp", "smtp:global:relay.example:587:starttls");
    let mail = Arc::new(service_with(
        &app,
        config.clone(),
        vec![
            smtp.clone(),
            Arc::new(KulamailEmailTransport::new(kula.clone())),
        ],
        false,
        media,
    ));
    Shop {
        app,
        admin,
        entity,
        store,
        stub,
        kula,
        mail,
        config,
        connection: Uuid::nil(),
        smtp,
    }
}

impl Shop {
    async fn choose(&self, path: &str, value: &str) -> Result<(), GelyanError> {
        self.config
            .update_values(
                Scope::Global,
                &[gelyan_core::ConfigValueUpdate {
                    module_id: MAIL_MODULE_ID.to_owned(),
                    path: path.to_owned(),
                    value: Some(json!(value)),
                    inherit: false,
                }],
            )
            .await
            .map(|_| ())
    }

    async fn test(&self) -> Result<ConnectionView, GelyanError> {
        self.kula
            .test(
                self.admin,
                self.connection,
                self.store,
                None,
                Some("controle@example.invalid"),
            )
            .await
    }

    /// Connect, test, activate and select KulaMail through the real services.
    async fn connect(mut self) -> Self {
        self.connection = self
            .kula
            .connect(self.admin, self.entity, Mode::Live, SEND_KEY)
            .await
            .expect("connect")
            .id;
        self.test().await.expect("test");
        self.kula
            .set_webhook_secret(self.admin, self.connection, SECRET)
            .await
            .expect("secret");
        self.kula
            .activate(self.admin, self.connection, false, None)
            .await
            .expect("activate");
        self.choose(CONFIG_MAIL_TRANSPORT, "kulamail")
            .await
            .expect("select KulaMail");
        self
    }

    async fn with_full_key(self) -> Self {
        self.kula
            .set_full_key(self.admin, self.connection, Some(FULL_KEY))
            .await
            .expect("full key");
        self
    }

    /// Close from the detail that is displayed now.
    async fn close(&self, email: Uuid, basis: DecisionBasis) -> Result<(), GelyanError> {
        let seen = self.shown(email).await.revision;
        close_email(&self.app, email, self.admin, basis, &seen).await
    }

    async fn order_mail(&self, address: &str) -> Uuid {
        let (order_id, ..) = place_bank_order(&self.app, address, "v1.0-fr").await;
        intent_of(&self.app, "order_confirmation", "order_id", order_id).await
    }

    async fn receipt(&self, address: &str) -> (Uuid, Uuid) {
        let receipt = submit(
            &self.app,
            Uuid::new_v4(),
            Declaration {
                given_name: "Léa".into(),
                family_name: "Martin".into(),
                submitted_order_reference: "Commande inconnue".into(),
                receipt_email: address.into(),
                requested_items: None,
                reason: None,
            },
        )
        .await
        .expect("declaration");
        let id = receipt.case_reference;
        (
            id,
            intent_of(&self.app, "withdrawal_acknowledgment", "withdrawal_id", id).await,
        )
    }

    async fn run(&self, email: Uuid) -> Result<(), GelyanError> {
        run_email_job(&self.mail, &self.app, email).await
    }

    async fn token(&self) -> Uuid {
        sqlx::query_scalar("SELECT endpoint_token FROM kulamail_connections WHERE id = $1")
            .bind(self.connection)
            .fetch_one(&self.app)
            .await
            .unwrap()
    }

    /// Deliver one signed callback, then run the jobs it queued.
    async fn notify(
        &self,
        event_id: &str,
        kind: &str,
        message: &Message,
        at: OffsetDateTime,
        bounce: Option<&str>,
    ) {
        let (header, body) = callback(SECRET, event_id, kind, (SPACE, true), message, at, bounce);
        self.kula
            .receive_callback(
                self.token().await,
                &header,
                &body,
                OffsetDateTime::now_utc(),
            )
            .await
            .expect("callback recorded");
        self.process_events().await;
    }

    async fn process_events(&self) {
        let jobs: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT id, (payload ->> 'event_id')::uuid FROM async_jobs
             WHERE job_type = $1 AND status = 'pending' ORDER BY created_at, id",
        )
        .bind(JOB_TYPE_KULAMAIL_EVENT)
        .fetch_all(&self.app)
        .await
        .unwrap();
        for (job, event) in jobs {
            process_event(&self.app, event).await.expect("event");
            sqlx::query("UPDATE async_jobs SET status = 'completed' WHERE id = $1")
                .bind(job)
                .execute(&self.app)
                .await
                .unwrap();
        }
    }

    async fn shown(&self, email: Uuid) -> gelyan_core::EmailOutboxDetail {
        get_email_outbox_detail(&self.app, email)
            .await
            .expect("detail")
    }

    async fn decide(
        &self,
        email: Uuid,
        accept_relay_change: bool,
        basis: Option<DecisionBasis>,
    ) -> Result<(), GelyanError> {
        retry_email_outbox(&self.app, email, self.admin, accept_relay_change, basis)
            .await
            .map(|_| ())
    }
}

/// Owner-side fixture: move a request back in time.
async fn age(pool: &PgPool, email: Uuid, interval: &str) {
    let mut tx = pool.begin().await.unwrap();
    for table in ["kulamail_deliveries", "email_outbox"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} DISABLE TRIGGER USER"
        )))
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE kulamail_deliveries SET first_attempt_at = first_attempt_at - interval '{interval}',
                next_check_at = next_check_at - interval '{interval}',
                last_checked_at = last_checked_at - interval '{interval}' WHERE email_id = $1"
    )))
    .bind(email)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE email_outbox SET accepted_at = accepted_at - interval '{interval}',
                last_attempt_at = last_attempt_at - interval '{interval}' WHERE id = $1"
    )))
    .bind(email)
    .execute(&mut *tx)
    .await
    .unwrap();
    for table in ["kulamail_deliveries", "email_outbox"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} ENABLE TRIGGER USER"
        )))
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
}

mod k1_connection;
mod k2_feedback;
mod k3_recovery;
mod review_fixes;
mod second_review;
mod third_review;

/// Review R01: closing a message covers what was known then, not a refusal learned later.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k2_a_refusal_after_a_close_reopens_the_alert(pool: PgPool) {
    use gelyan_core::mail::health::alert_receipts;
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    for lost in [true, false] {
        let address = format!("clos-{lost}@example.invalid");
        let (case, email) = shop.receipt(&address).await;
        if lost {
            shop.stub.script(SendAnswer::AcceptThenLose);
            let _ = shop.run(email).await;
            age(&pool, email, "25 hours").await;
        }
        shop.run(email).await.unwrap();
        if !lost {
            age(&pool, email, "2 hours").await;
        }
        assert_eq!(alert_receipts(&shop.app).await.unwrap(), 1);
        let close = || shop.close(email, DecisionBasis::ConfirmedAtProvider);
        close().await.unwrap();
        assert_eq!(alert_receipts(&shop.app).await.unwrap(), 0);

        let message = shop.stub.message_to(&address);
        for (event, kind, reason) in [
            ("bounced", "email.bounced", Some("HARD")),
            ("complained", "email.complained", None),
        ] {
            let now = OffsetDateTime::now_utc();
            shop.notify(&format!("evt-{lost}-{event}"), kind, &message, now, reason)
                .await;
            let shown = shop.shown(email).await;
            assert_eq!(shown.item.state, event);
            // The refusal contradicts the confirmation: only the case records another handoff.
            assert!(shown.item.needs_attention && shown.actions.close_bases.is_empty());
            assert_eq!(code_of(close().await), "not_closable");
            assert_eq!(alert_receipts(&shop.app).await.unwrap(), 1);
        }
        review::record_handoff(
            &shop.app,
            case,
            None,
            shop.admin,
            "post",
            OffsetDateTime::now_utc(),
            "Recommandé 1A 000",
        )
        .await
        .unwrap();
        assert_eq!(alert_receipts(&shop.app).await.unwrap(), 0);
    }
}

/// Review R02: a late outcome of an earlier request is shown, whatever the new request gave.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_a_late_outcome_of_an_earlier_request_is_shown(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    for (refused, kind, state) in [
        (true, "bounced", "bounced"),
        (false, "bounced", "bounced"),
        (true, "delivered", "delivered"),
        (false, "delivered", "delivered"),
    ] {
        let address = format!("tardif-{refused}-{kind}@example.invalid");
        let (_, email) = shop.receipt(&address).await;
        shop.stub.script(SendAnswer::AcceptThenLose);
        let _ = shop.run(email).await;
        let first = shop.stub.message_to(&address);
        age(&pool, email, "25 hours").await;
        shop.run(email).await.unwrap();
        shop.decide(email, false, Some(DecisionBasis::NotReceivedByProvider))
            .await
            .unwrap();
        if refused {
            shop.stub.script(SendAnswer::Refuse {
                status: 402,
                code: "quota_exceeded",
                retry_after: None,
            });
        }
        shop.run(email).await.unwrap();
        shop.notify(
            &format!("evt-{refused}-{kind}"),
            &format!("email.{kind}"),
            &first,
            OffsetDateTime::now_utc(),
            (kind == "bounced").then_some("HARD"),
        )
        .await;
        let shown = shop.shown(email).await;
        assert_eq!(shown.item.state, state, "{address}");
        assert_eq!(shown.item.needs_attention, kind == "bounced", "{address}");
    }
}

/// Review R10: a receipt still queued after 15 minutes is in the periodic alert, and cannot be
/// closed because it will still be sent.
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn k3_an_old_queued_receipt_is_alerted(pool: PgPool) {
    let shop = shop_on_smtp(&pool, None).await.connect().await;
    let (_, email) = shop.receipt("attente@example.invalid").await;
    shop.stub.script(SendAnswer::Refuse {
        status: 429,
        code: "daily_limit_exceeded",
        retry_after: Some("80000"),
    });
    let _ = shop.run(email).await;
    let alerts = || gelyan_core::mail::health::alert_receipts(&shop.app);
    assert_eq!(alerts().await.unwrap(), 0);
    let mut tx = pool.begin().await.unwrap();
    for sql in [
        "ALTER TABLE email_outbox DISABLE TRIGGER USER",
        "UPDATE email_outbox SET created_at = created_at - interval '2 hours'",
        "ALTER TABLE email_outbox ENABLE TRIGGER USER",
    ] {
        sqlx::query(sql).execute(&mut *tx).await.unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(alerts().await.unwrap(), 1);
    let shown = shop.shown(email).await;
    assert!(shown.item.needs_attention && shown.actions.close_bases.is_empty());
    assert!(
        shop.close(email, DecisionBasis::HandledOtherwise)
            .await
            .is_err()
    );
}

async fn store_is_ready(pool: &PgPool, store: Uuid) -> bool {
    store_proof(pool, store).await.unwrap() == StoreProof::Ready
}
