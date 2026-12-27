//! Sprint P1.3a — Transactional emails: SQL invariants (E1), real delivery flows through the
//! worker lease (E1), captured-message verification (E2) and real SMTP exchanges against a
//! loopback service.
//!
//! Every business operation runs under the least-privilege runtime role **`gelyan_app`**
//! (pool configured with `SET ROLE gelyan_app`). The migrator pool is only used for fixtures
//! a runtime path can never produce (aged rows, a crashed worker's lease, a tampered file).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use gelyan_core::accounting::facturx::{FacturxRenderHandler, recover_unsealed_documents};
use gelyan_core::mail::contract::{
    CONTRACT_INFO_TEXT_V1, ContractDocumentKind, WITHDRAWAL_FORM_TEXT_V1, load_contract_document,
    register_contract_document, sha256_hex,
};
use gelyan_core::mail::outbox::{
    EmailIntent, EmailTemplateId, JOB_TYPE_EMAIL_DELIVER, RecipientRole, enqueue_email_tx,
    stable_message_id,
};
use gelyan_core::mail::render::{format_datetime_display, synthetic_context};
use gelyan_core::mail::service::subject_of;
use gelyan_core::mail::settings::{
    CONFIG_MAIL_LINKS_BASE_URL, CONFIG_MAIL_LOCALE, CONFIG_MAIL_SENDER_EMAIL,
    CONFIG_MAIL_SMTP_HOST, CONFIG_MAIL_SMTP_PASSWORD, CONFIG_MAIL_SMTP_USERNAME,
    CONFIG_MAIL_TRANSPORT, MAIL_MODULE_ID, MailSettings, SmtpSecurity,
};
use gelyan_core::mail::smtp::{SmtpEmailTransport, SmtpProfile, SmtpProfileSource};
use gelyan_core::mail::templates::{MailTemplateVariant, MailTemplates};
use gelyan_core::mail::{
    ContractDocumentRef, MailHealthStatus, MailJobHandler, MailService, WithdrawalDestination,
    core_mail_config_section_with_metadata, mail_delivery_health, resolve_mail_settings,
};
use gelyan_core::{
    AsyncJobHandler, AsyncWorker, ClaimedAsyncJob, ConfigService, ConfirmBankTransferInput,
    CreateAdminInput, CreateShipmentInput, EmailOutboxFilter, IssueInvoiceInput, LocalMediaStorage,
    MasterKey, PlaceOrderInput, ShipmentStatus, ShipmentTrackInput, TransitionShipmentInput,
    WorkerConfig, WorkerStepOutcome, add_cart_item, complete_job, confirm_bank_transfer,
    create_admin_user, create_shipment, fail_job, get_email_outbox_detail, issue_invoice,
    list_email_outbox, place_order, retry_email_outbox, transition_shipment,
};
use gelyan_ext::{
    CaptureEmailTransport, EmailMessage, EmailRoute, EmailSendReceipt, EmailTransport,
    EmailTransportError, GelyanBuilder, MediaStorage,
};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{Address, GelyanError, Money, Scope};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

const TERMS_V1: &str = "Conditions générales de vente Kopang — version v1.0-fr\n\nArticle 1 — Objet : vente à distance de vêtements.\n";
const TERMS_V2: &str = "Conditions générales de vente Kopang — version v2.0-fr\n\nArticle 1 — Objet : vente à distance de vêtements et d'accessoires.\n";

// ============================================================================
// Fixtures
// ============================================================================

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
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

fn fr_addr() -> Address {
    Address {
        first_name: "Camille".to_owned(),
        last_name: "Dupont".to_owned(),
        company: None,
        street_line1: "14 Rue de Rivoli".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75004".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    }
}

async fn create_test_admin(pool: &PgPool) -> Uuid {
    create_admin_user(
        pool,
        &CreateAdminInput {
            email: format!("admin-{}@example.test", Uuid::now_v7()),
            password: "StrongPassword123!".to_owned(),
            first_name: "Admin".to_owned(),
            last_name: "Test".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("create admin")
    .id
}

async fn set_mail_value(app: &PgPool, path: &str, value: serde_json::Value) {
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

/// Config service with the mail section and a sender; `transport` selects the transport code.
async fn mail_config(app: &PgPool, transport: &str) -> Arc<ConfigService> {
    let svc = ConfigService::new_with_metadata(
        app.clone(),
        MasterKey::generate(),
        vec![core_mail_config_section_with_metadata()],
    )
    .expect("config service");
    set_mail_value(app, CONFIG_MAIL_SENDER_EMAIL, json!("no-reply@kopang.test")).await;
    set_mail_value(app, CONFIG_MAIL_TRANSPORT, json!(transport)).await;
    Arc::new(svc)
}

fn service_with(
    app: &PgPool,
    config: Arc<ConfigService>,
    transports: Vec<Arc<dyn EmailTransport>>,
    demo_mode: bool,
    media: Option<Arc<dyn MediaStorage>>,
) -> MailService {
    let mut builder = GelyanBuilder::new();
    for t in transports {
        builder = builder.with_email_transport(t);
    }
    let registry = Arc::new(builder.build().expect("registry"));
    MailService::new(app.clone(), config, registry, demo_mode, media)
}

async fn register_terms(app: &PgPool, version: &str, text: &str) -> ContractDocumentRef {
    register_contract_document(app, ContractDocumentKind::Terms, version, text)
        .await
        .expect("register terms")
}

async fn first_physical_product(app: &PgPool) -> Uuid {
    sqlx::query_scalar(
        r#"SELECT p.id FROM products p
           JOIN inventory_items ii ON ii.product_id = p.id
           WHERE p.status = 'active' AND p.product_type = 'simple' AND ii.quantity - ii.reserved_qty >= 5
           ORDER BY p.id ASC LIMIT 1"#,
    )
    .fetch_one(app)
    .await
    .expect("physical product")
}

/// Place a bank-transfer order (pending payment at placement time).
async fn place_bank_order(app: &PgPool, email: &str, terms_version: &str) -> (Uuid, String, Money) {
    let product_id = first_physical_product(app).await;
    let out = add_cart_item(app, None, None, product_id, Decimal::ONE, json!({}))
        .await
        .expect("add cart item");
    place_bank_order_from_cart(app, email, terms_version, out).await
}

async fn place_bank_order_from_cart(
    app: &PgPool,
    email: &str,
    terms_version: &str,
    out: gelyan_core::cart::CartWithToken,
) -> (Uuid, String, Money) {
    let cart_token = out.cart_token.expect("cart token");
    let total = out.cart.grand_total;
    let placed = place_order(
        app,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token,
            customer_email: email.to_owned(),
            customer_first_name: "Camille".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: fr_addr(),
            shipping_address: Some(fr_addr()),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: terms_version.to_owned(),
            expected_grand_total: total,
        },
        &BankTransferProvider::demo(),
    )
    .await
    .expect("place order");
    (placed.order_id, placed.order_number, placed.grand_total)
}

async fn pay_order(app: &PgPool, order_id: Uuid, total: Money, admin_id: Uuid) {
    confirm_bank_transfer(
        app,
        order_id,
        &ConfirmBankTransferInput {
            received_amount: total,
            bank_reference: Some(format!("VIR-{order_id}")),
            received_at: None,
            comment: None,
            admin_id: Some(admin_id),
        },
    )
    .await
    .expect("confirm payment");
}

async fn intent_of(app: &PgPool, template: &str, key: &str, id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT id FROM email_outbox WHERE template_id = $1 AND payload->>$2 = $3")
        .bind(template)
        .bind(key)
        .bind(id.to_string())
        .fetch_one(app)
        .await
        .expect("delivery intent")
}

/// Claim the intent's active `email.deliver` job exactly as the worker does (attempts + 1,
/// a fresh `locked_at` lease token), regardless of `run_at` so that tests need not wait.
async fn claim_email_job(app: &PgPool, email_id: Uuid) -> Option<ClaimedAsyncJob> {
    let row: Option<(
        Uuid,
        String,
        String,
        serde_json::Value,
        i32,
        i32,
        OffsetDateTime,
    )> = sqlx::query_as(
        r#"UPDATE async_jobs SET status = 'processing', attempts = attempts + 1, locked_at = now()
               WHERE id = (SELECT active_job_id FROM email_outbox WHERE id = $1)
                 AND status IN ('pending', 'processing')
               RETURNING id, queue, job_type, payload, attempts, max_attempts, locked_at"#,
    )
    .bind(email_id)
    .fetch_optional(app)
    .await
    .expect("claim email job");
    row.map(
        |(id, queue, job_type, payload, attempts, max_attempts, locked_at)| ClaimedAsyncJob {
            id,
            queue,
            job_type,
            payload,
            attempts,
            max_attempts,
            locked_at,
        },
    )
}

/// Claim + handle + settle one job like `AsyncWorker::process_one`.
async fn run_email_job(
    service: &Arc<MailService>,
    app: &PgPool,
    email_id: Uuid,
) -> Result<(), GelyanError> {
    let job = claim_email_job(app, email_id).await.expect("an active job");
    let result = MailJobHandler::new(service.clone()).handle(&job).await;
    match &result {
        Ok(()) => {
            complete_job(app, &job).await.expect("complete job");
        }
        Err(err) => {
            fail_job(app, &job, &err.to_string(), 30, 3_600)
                .await
                .expect("fail job");
        }
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
struct State {
    status: String,
    attempts: i32,
    attempt_base: i32,
    failure_category: Option<String>,
    failure_code: Option<String>,
    smtp_reply_code: Option<i32>,
    accepted_at: Option<OffsetDateTime>,
    last_attempt_at: Option<OffsetDateTime>,
    transport_code: Option<String>,
    relay_id: Option<String>,
    run_at: OffsetDateTime,
}

async fn state(app: &PgPool, email_id: Uuid) -> State {
    sqlx::query_as(
        r#"SELECT status, attempts, attempt_base, failure_category, failure_code, smtp_reply_code,
                  accepted_at, last_attempt_at, transport_code, relay_id, run_at
           FROM email_outbox WHERE id = $1"#,
    )
    .bind(email_id)
    .fetch_one(app)
    .await
    .expect("outbox state")
}

async fn recipient_copy(app: &PgPool, email_id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT recipient_email FROM email_outbox_recipients WHERE email_id = $1")
        .bind(email_id)
        .fetch_one(app)
        .await
        .expect("recipient copy")
}

async fn job_status(app: &PgPool, email_id: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT status FROM async_jobs WHERE job_type = $1 AND payload->>'email_id' = $2 ORDER BY created_at",
    )
    .bind(JOB_TYPE_EMAIL_DELIVER)
    .bind(email_id.to_string())
    .fetch_all(app)
    .await
    .expect("job status")
}

/// Hook run inside the spy transport's `resolve_route` (between preparation and handoff).
type Hook =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

/// Spy transport recording every route resolution and handoff, with scripted outcomes.
struct SpyTransport {
    code: &'static str,
    relay: Mutex<String>,
    outcomes: Mutex<VecDeque<Result<(), EmailTransportError>>>,
    resolves: AtomicUsize,
    sends: AtomicUsize,
    sent: Mutex<Vec<(String, EmailMessage)>>,
    on_resolve: Mutex<Option<Hook>>,
    hang_after_send: AtomicBool,
}

impl SpyTransport {
    fn new(code: &'static str, relay: &str) -> Arc<Self> {
        Arc::new(Self {
            code,
            relay: Mutex::new(relay.to_owned()),
            outcomes: Mutex::new(VecDeque::new()),
            resolves: AtomicUsize::new(0),
            sends: AtomicUsize::new(0),
            sent: Mutex::new(Vec::new()),
            on_resolve: Mutex::new(None),
            hang_after_send: AtomicBool::new(false),
        })
    }
    fn script(&self, outcome: Result<(), EmailTransportError>) {
        self.outcomes.lock().unwrap().push_back(outcome);
    }
    fn set_relay(&self, relay: &str) {
        *self.relay.lock().unwrap() = relay.to_owned();
    }
    fn sends(&self) -> usize {
        self.sends.load(Ordering::SeqCst)
    }
    fn resolves(&self) -> usize {
        self.resolves.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl EmailTransport for SpyTransport {
    fn code(&self) -> &'static str {
        self.code
    }
    async fn resolve_route(&self, _scope: Scope) -> Result<EmailRoute, EmailTransportError> {
        self.resolves.fetch_add(1, Ordering::SeqCst);
        let hook = self.on_resolve.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook().await;
        }
        Ok(EmailRoute::new(self.relay.lock().unwrap().clone()))
    }
    async fn send(
        &self,
        route: &EmailRoute,
        message: &EmailMessage,
    ) -> Result<EmailSendReceipt, EmailTransportError> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        self.sent
            .lock()
            .unwrap()
            .push((route.relay_id().to_owned(), message.clone()));
        if self.hang_after_send.load(Ordering::SeqCst) {
            // The relay accepted; the worker dies before recording the outcome.
            std::future::pending::<()>().await;
        }
        let outcome = self.outcomes.lock().unwrap().pop_front().unwrap_or(Ok(()));
        outcome.map(|()| EmailSendReceipt::accepted(None))
    }
}

fn synthetic_intent(seeded: &gelyan_core::SeedSummary, order_id: Uuid, email: &str) -> EmailIntent {
    EmailIntent {
        template: EmailTemplateId::OrderConfirmation,
        recipient_role: RecipientRole::OrderContact,
        recipient_email: email.to_owned(),
        legal_entity_id: seeded.legal_entity_id,
        channel_id: seeded.channel_id,
        store_id: seeded.store_id,
        payload: json!({ "order_id": order_id }),
        event_id: order_id,
        message_id: stable_message_id("order-confirmation", order_id, "http://127.0.0.1:4200"),
    }
}

async fn enqueue(app: &PgPool, intent: &EmailIntent) -> Option<Uuid> {
    let mut tx = app.begin().await.expect("begin");
    let id = enqueue_email_tx(&mut tx, intent).await.expect("enqueue");
    tx.commit().await.expect("commit");
    id
}

/// Owner-side fixture: rewrite delivery state that only time or a crash could produce.
async fn force_state(pool: &PgPool, email_id: Uuid, set_clause: &str) {
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("ALTER TABLE email_outbox DISABLE TRIGGER trg_email_outbox_intent_guard")
        .execute(&mut *tx)
        .await
        .expect("disable guard");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE email_outbox SET {set_clause} WHERE id = $1"
    )))
    .bind(email_id)
    .execute(&mut *tx)
    .await
    .expect("force state");
    sqlx::query("ALTER TABLE email_outbox ENABLE TRIGGER trg_email_outbox_intent_guard")
        .execute(&mut *tx)
        .await
        .expect("enable guard");
    tx.commit().await.expect("commit");
}

/// Owner-side fixture: anonymize an order as the GDPR archive job would after retention.
async fn force_anonymize_order(pool: &PgPool, order_id: Uuid) {
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .expect("disable order triggers");
    sqlx::query(
        r#"UPDATE orders SET anonymized_at = now(),
               contract_snapshot = '{"anonymized": true}'::jsonb,
               customer_email = 'anonymized@invalid',
               customer_first_name = 'ANONYMIZED', customer_last_name = 'ANONYMIZED',
               billing_address_snapshot = '{"anonymized": true}'::jsonb,
               shipping_address_snapshot = '{"anonymized": true}'::jsonb,
               buyer_company_name = NULL, buyer_siren = NULL, buyer_vat_number = NULL,
               tracking_token_hash = NULL, pickup_point_snapshot = NULL,
               extension_data = '{}'::jsonb
           WHERE id = $1"#,
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .expect("anonymize order");
    sqlx::query("ALTER TABLE orders ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .expect("enable order triggers");
    tx.commit().await.expect("commit");
}

async fn wait_until(mut check: impl FnMut() -> bool) {
    for _ in 0..500 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not reached within 5 s");
}

// ============================================================================
// T1 — SQL invariants under `gelyan_app` (E1: rollback, replay, explicit transitions,
//      row invariants, erasable copy, immutable contract documents)
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t1_sql_invariants_under_gelyan_app(pool: PgPool) {
    let seeded = gelyan_core::seed_baseline(&pool).await.expect("seed");
    let app = connect_as_gelyan_app(&pool).await;
    let intent = synthetic_intent(&seeded, Uuid::now_v7(), "lea@example.invalid");

    // (a) Rollback sends nothing: intent, copy and job share the business transaction.
    {
        let mut tx = app.begin().await.expect("begin");
        assert!(
            enqueue_email_tx(&mut tx, &intent)
                .await
                .expect("enqueue")
                .is_some()
        );
        tx.rollback().await.expect("rollback");
    }
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM email_outbox")
        .fetch_one(&app)
        .await
        .expect("count");
    let jobs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM async_jobs WHERE job_type = $1")
        .bind(JOB_TYPE_EMAIL_DELIVER)
        .fetch_one(&app)
        .await
        .expect("jobs");
    assert_eq!(
        (rows, jobs),
        (0, 0),
        "a rollback leaves no intent and no job"
    );

    // (b) Commit then replay: one logical message, one job, identifiers only, no address.
    let id = enqueue(&app, &intent).await.expect("first enqueue");
    assert_eq!(
        enqueue(&app, &intent).await,
        None,
        "a replayed event is a no-op"
    );
    assert_eq!(job_status(&app, id).await, vec!["pending".to_owned()]);
    let payload: serde_json::Value =
        sqlx::query_scalar("SELECT payload FROM async_jobs WHERE job_type = $1")
            .bind(JOB_TYPE_EMAIL_DELIVER)
            .fetch_one(&app)
            .await
            .expect("job payload");
    assert_eq!(payload, json!({ "email_id": id }));
    let address_columns: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM information_schema.columns WHERE table_name = 'email_outbox' AND column_name LIKE '%email%' AND column_name <> 'id'",
    )
    .fetch_one(&app)
    .await
    .expect("columns");
    assert_eq!(
        address_columns, 0,
        "the minimal intent never stores an address"
    );
    assert_eq!(
        recipient_copy(&app, id).await.as_deref(),
        Some("lea@example.invalid")
    );

    // (c) One active delivery job per intent, enforced by the database.
    let second_job = sqlx::query(
        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts) VALUES ('default', $1, jsonb_build_object('email_id', $2::uuid), 5)",
    )
    .bind(JOB_TYPE_EMAIL_DELIVER)
    .bind(id)
    .execute(&app)
    .await;
    assert!(
        second_job.is_err(),
        "a second active job for one intent is refused"
    );

    let upd = |sql: &'static str| {
        let app = app.clone();
        async move {
            sqlx::query(sql)
                .bind(id)
                .execute(&app)
                .await
                .map(|r| r.rows_affected())
        }
    };
    // (d) Identity and attempt limit are immutable.
    assert!(
        upd("UPDATE email_outbox SET message_id = 'x' WHERE id = $1")
            .await
            .is_err()
    );
    assert!(
        upd("UPDATE email_outbox SET payload = '{}' WHERE id = $1")
            .await
            .is_err()
    );
    assert!(
        upd("UPDATE email_outbox SET max_attempts = 20 WHERE id = $1")
            .await
            .is_err()
    );
    assert!(
        upd("UPDATE email_outbox SET store_id = gen_random_uuid() WHERE id = $1")
            .await
            .is_err()
    );

    // (e) Explicit transitions and row invariants.
    assert!(
        upd("UPDATE email_outbox SET status = 'sent', accepted_at = now() WHERE id = $1")
            .await
            .is_err(),
        "pending -> sent is not a transition"
    );
    assert!(
        upd("UPDATE email_outbox SET status = 'in_progress' WHERE id = $1")
            .await
            .is_err(),
        "in progress without a lease"
    );
    assert!(
        upd("UPDATE email_outbox SET status = 'failed' WHERE id = $1")
            .await
            .is_err(),
        "pending -> failed without a claim"
    );
    assert_eq!(upd("UPDATE email_outbox SET status = 'in_progress', locked_job_id = gen_random_uuid(), locked_at = now() WHERE id = $1").await.expect("claim"), 1);
    assert!(
        upd("UPDATE email_outbox SET status = 'sending' WHERE id = $1")
            .await
            .is_err(),
        "a handoff must count an attempt through a recorded relay"
    );
    assert!(upd("UPDATE email_outbox SET status = 'sending', attempts = 2, last_attempt_at = now(), relay_id = 'r', transport_code = 'capture' WHERE id = $1").await.is_err(), "one attempt at a time");
    assert!(
        upd("UPDATE email_outbox SET attempts = 1 WHERE id = $1")
            .await
            .is_err(),
        "an attempt is only counted by a handoff"
    );
    assert_eq!(upd("UPDATE email_outbox SET status = 'sending', attempts = 1, last_attempt_at = now(), relay_id = 'r', transport_code = 'capture' WHERE id = $1").await.expect("handoff"), 1);
    assert!(upd("UPDATE email_outbox SET status = 'sent', locked_job_id = NULL, locked_at = NULL WHERE id = $1").await.is_err(), "sent requires a confirmed acceptance");
    assert!(upd("UPDATE email_outbox SET status = 'failed', locked_job_id = NULL, locked_at = NULL WHERE id = $1").await.is_err(), "failed requires a fixed code");
    assert!(upd("UPDATE email_outbox SET status = 'pending', locked_job_id = NULL, locked_at = NULL, attempts = 0 WHERE id = $1").await.is_err(), "counters never decrease");
    assert!(
        upd("UPDATE email_outbox SET failure_code = 'Relay said: hi!' WHERE id = $1")
            .await
            .is_err(),
        "no free text diagnostic"
    );
    assert_eq!(upd("UPDATE email_outbox SET status = 'failed', failure_category = 'permanent', failure_code = 'smtp_rejected', smtp_reply_code = 550, locked_job_id = NULL, locked_at = NULL WHERE id = $1").await.expect("fail"), 1);
    assert!(
        upd("UPDATE email_outbox SET status = 'pending' WHERE id = $1")
            .await
            .is_err(),
        "a manual retry restarts the budget"
    );
    assert_eq!(upd("UPDATE email_outbox SET status = 'pending', attempt_base = attempts, failure_category = NULL, failure_code = NULL, smtp_reply_code = NULL WHERE id = $1").await.expect("retry"), 1);
    assert_eq!(upd("UPDATE email_outbox SET status = 'in_progress', locked_job_id = gen_random_uuid(), locked_at = now() WHERE id = $1").await.expect("claim"), 1);
    assert_eq!(upd("UPDATE email_outbox SET status = 'sending', attempts = 2, last_attempt_at = now() WHERE id = $1").await.expect("handoff"), 1);
    assert_eq!(upd("UPDATE email_outbox SET status = 'sent', accepted_at = now(), locked_job_id = NULL, locked_at = NULL WHERE id = $1").await.expect("sent"), 1);
    assert!(
        upd("UPDATE email_outbox SET status = 'pending', attempt_base = attempts WHERE id = $1")
            .await
            .is_err(),
        "a sent email is frozen"
    );
    assert!(
        upd("DELETE FROM email_outbox WHERE id = $1").await.is_err(),
        "gelyan_app cannot delete intents"
    );

    // (f) The private copy can be erased, never replaced or deleted by the runtime.
    let copy = |sql: &'static str| {
        let app = app.clone();
        async move { sqlx::query(sql).bind(id).execute(&app).await }
    };
    assert!(copy("UPDATE email_outbox_recipients SET recipient_email = 'other@example.invalid' WHERE email_id = $1").await.is_err());
    assert!(
        copy("DELETE FROM email_outbox_recipients WHERE email_id = $1")
            .await
            .is_err()
    );
    copy("UPDATE email_outbox_recipients SET recipient_email = NULL, erased_at = now() WHERE email_id = $1")
        .await
        .expect("erase");
    assert!(copy("UPDATE email_outbox_recipients SET recipient_email = 'lea@example.invalid', erased_at = NULL WHERE email_id = $1").await.is_err(), "an erased copy never comes back");

    // (g) Contract documents are immutable evidence with a verified digest.
    let bad = sqlx::query(
        "INSERT INTO contract_documents (kind, version, content_text, content_sha256) VALUES ('terms', 'x', 'texte', repeat('0', 64))",
    )
    .execute(&app)
    .await;
    assert!(
        bad.is_err(),
        "a digest that does not match the text is refused"
    );
    let reference = register_terms(&app, "v-test", TERMS_V1).await;
    assert_eq!(reference.sha256, sha256_hex(TERMS_V1));
    for sql in [
        "UPDATE contract_documents SET content_text = 'autre' WHERE version = 'v-test'",
        "DELETE FROM contract_documents WHERE version = 'v-test'",
    ] {
        assert!(sqlx::query(sql).execute(&app).await.is_err(), "{sql}");
    }
}

// ============================================================================
// T1b — Housekeeping windows are fixed in SQL; dedup proof survives copy erasure
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t1b_purge_uses_fixed_windows_and_keeps_dedup_proof(pool: PgPool) {
    let seeded = gelyan_core::seed_baseline(&pool).await.expect("seed");
    let app = connect_as_gelyan_app(&pool).await;

    let recent_sent = synthetic_intent(&seeded, Uuid::now_v7(), "recent@example.invalid");
    let old_sent = synthetic_intent(&seeded, Uuid::now_v7(), "old@example.invalid");
    let old_failed = synthetic_intent(&seeded, Uuid::now_v7(), "failed@example.invalid");
    let recent_failed = synthetic_intent(&seeded, Uuid::now_v7(), "keep@example.invalid");
    let ancient = synthetic_intent(&seeded, Uuid::now_v7(), "ancient@example.invalid");
    let mut ids = Vec::new();
    for intent in [
        &recent_sent,
        &old_sent,
        &old_failed,
        &recent_failed,
        &ancient,
    ] {
        ids.push(enqueue(&app, intent).await.expect("enqueue"));
    }
    let sent = |days: i32| {
        format!(
            "status = 'sent', attempts = 1, last_attempt_at = now() - interval '{days} days', \
             accepted_at = now() - interval '{days} days', transport_code = 'capture', relay_id = 'capture', \
             updated_at = now() - interval '{days} days'"
        )
    };
    let failed = |days: i32| {
        format!(
            "status = 'failed', failure_category = 'permanent', failure_code = 'smtp_rejected', \
             updated_at = now() - interval '{days} days'"
        )
    };
    force_state(&pool, ids[0], &sent(1)).await;
    force_state(&pool, ids[1], &sent(31)).await;
    force_state(&pool, ids[2], &failed(91)).await;
    force_state(&pool, ids[3], &failed(10)).await;
    force_state(&pool, ids[4], &sent(401)).await;
    sqlx::query("UPDATE email_outbox_recipients SET recipient_email = NULL, erased_at = now() WHERE email_id = $1")
        .bind(ids[4])
        .execute(&app)
        .await
        .expect("erase ancient copy");

    // The runtime role cannot choose the window.
    assert!(
        sqlx::query("SELECT purge_email_outbox(0)")
            .execute(&app)
            .await
            .is_err(),
        "no caller-supplied retention"
    );
    assert!(
        sqlx::query("SELECT purge_sent_email_outbox(0)")
            .execute(&app)
            .await
            .is_err(),
        "the old parameterised purge is gone"
    );
    let (erased, purged): (i64, i64) =
        sqlx::query_as("SELECT erased_recipients, purged_intents FROM purge_email_outbox()")
            .fetch_one(&app)
            .await
            .expect("purge under gelyan_app");
    assert_eq!((erased, purged), (2, 1));

    assert_eq!(
        recipient_copy(&app, ids[0]).await.as_deref(),
        Some("recent@example.invalid"),
        "recent delivery keeps its copy"
    );
    assert_eq!(
        recipient_copy(&app, ids[1]).await,
        None,
        "copy erased 30 days after acceptance"
    );
    assert_eq!(
        recipient_copy(&app, ids[2]).await,
        None,
        "copy erased 90 days after the last change"
    );
    assert_eq!(
        recipient_copy(&app, ids[3]).await.as_deref(),
        Some("keep@example.invalid")
    );
    let remaining: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM email_outbox ORDER BY id")
        .fetch_all(&app)
        .await
        .expect("remaining");
    assert!(
        !remaining.contains(&ids[4]),
        "minimal intent deleted after 400 days"
    );
    assert!(remaining.contains(&ids[1]) && remaining.contains(&ids[2]));

    // The minimal intent still deduplicates a replayed event after its copy is erased.
    assert_eq!(
        enqueue(&app, &old_sent).await,
        None,
        "replay after erasure creates nothing"
    );
    assert_eq!(enqueue(&app, &old_failed).await, None);
}

// ============================================================================
// T2 — E2: order confirmation carries the FROZEN contract documents; unpaid transfer
//      wording; one real attempt and a confirmed acceptance; no other intents.
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t2_order_confirmation_delivers_frozen_contract_documents(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let terms_v1 = register_terms(&app, "v1.0-fr", TERMS_V1).await;

    let (order_id, order_number, _total) =
        place_bank_order(&app, "camille@example.invalid", "v1.0-fr").await;

    let templates: Vec<String> = sqlx::query_scalar("SELECT template_id FROM email_outbox")
        .fetch_all(&app)
        .await
        .expect("intents");
    assert_eq!(
        templates,
        vec!["order_confirmation".to_owned()],
        "checkout enqueues only the confirmation (no tracking link, no reset)"
    );
    let email_id = intent_of(&app, "order_confirmation", "order_id", order_id).await;
    let job_payload: serde_json::Value =
        sqlx::query_scalar("SELECT payload FROM async_jobs WHERE job_type = $1")
            .bind(JOB_TYPE_EMAIL_DELIVER)
            .fetch_one(&app)
            .await
            .expect("job");
    assert_eq!(
        job_payload,
        json!({ "email_id": email_id }),
        "the job carries identifiers only"
    );

    // The sale-time references are frozen in the contract snapshot.
    let snapshot: serde_json::Value =
        sqlx::query_scalar("SELECT contract_snapshot FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_one(&app)
            .await
            .expect("snapshot");
    let docs = &snapshot["contract_documents"];
    assert_eq!(docs["terms"]["sha256"], json!(terms_v1.sha256));
    assert_eq!(
        docs["contract_information"]["sha256"],
        json!(sha256_hex(&format!(
            "{CONTRACT_INFO_TEXT_V1}{}",
            gelyan_core::mail::contract::GUARANTEE_TEXT
        )))
    );
    assert_eq!(
        docs["withdrawal_form"]["sha256"],
        json!(sha256_hex(WITHDRAWAL_FORM_TEXT_V1))
    );

    // The merchant publishes a new CGV version: reusing the old version name is refused,
    // the new text gets its own version, and the earlier sale keeps its own text.
    let reused =
        register_contract_document(&app, ContractDocumentKind::Terms, "v1.0-fr", TERMS_V2).await;
    assert!(
        matches!(reused, Err(GelyanError::Conflict { ref code, .. }) if code == "contract_document_version_reused"),
        "{reused:?}"
    );
    let terms_v2 = register_terms(&app, "v2.0-fr", TERMS_V2).await;
    assert_ne!(terms_v1.sha256, terms_v2.sha256);

    let capture = Arc::new(CaptureEmailTransport::new());
    let config = mail_config(&app, "capture").await;
    let service = Arc::new(service_with(
        &app,
        config.clone(),
        vec![capture.clone()],
        true,
        None,
    ));
    run_email_job(&service, &app, email_id)
        .await
        .expect("dispatch");

    let messages = capture.messages();
    assert_eq!(messages.len(), 1);
    let msg = &messages[0];
    assert_eq!(msg.to, "camille@example.invalid");
    assert!(msg.from.contains("no-reply@kopang.test"));
    assert!(
        msg.subject
            .starts_with(&format!("Confirmation de votre commande {order_number}"))
    );
    let text = &msg.text_body;
    let html = msg.html_body.as_deref().expect("html part");
    assert!(
        text.contains("État du paiement : Virement bancaire en attente"),
        "{text}"
    );
    assert!(text.contains("aucun paiement n'a encore été enregistré"));
    assert!(
        !text.contains("Payé") && !html.contains("Payé"),
        "an unpaid transfer is never « payé »"
    );
    assert!(text.contains("€"));
    // Weekday computed in the legal entity's timezone (2026-10-19 is a Monday).
    let (created_at, tz): (OffsetDateTime, String) = sqlx::query_as(
        "SELECT o.created_at, le.timezone FROM orders o JOIN legal_entities le ON le.id = o.legal_entity_id WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_one(&app)
    .await
    .expect("created at");
    assert!(text.contains(&format_datetime_display(created_at, &tz)));
    // Durable medium: full contract information and model withdrawal form, plus the terms text.
    assert!(
        text.contains(CONTRACT_INFO_TEXT_V1.trim()),
        "contract information reproduced"
    );
    assert!(
        text.contains(WITHDRAWAL_FORM_TEXT_V1.trim()),
        "model form reproduced"
    );
    assert!(text.contains(&terms_v1.sha256));
    assert!(html.contains("Formulaire") || html.contains("formulaire"));
    assert_eq!(msg.attachments.len(), 2);
    assert_eq!(
        msg.attachments[1].bytes(),
        gelyan_core::mail::contract::GUARANTEE_PDF
    );
    assert_eq!(
        msg.attachments[1].content_type().as_str(),
        "application/pdf"
    );
    assert_eq!(docs["guarantee_pdf"]["version"], "ue-2025-1960-fr-v1");
    assert!(text.contains("europa.eu/youreurope/garanties"));
    let att = &msg.attachments[0];
    assert_eq!(att.filename(), "conditions-generales-v1.0-fr.txt");
    assert_eq!(att.content_type().as_str(), "text/plain");
    assert_eq!(
        att.bytes(),
        TERMS_V1.as_bytes(),
        "the sale-time text, not the new version"
    );
    // No operational online function configured: no link announced.
    assert!(!text.contains("utilisez la fonction de rétractation en ligne"));
    assert!(text.contains("toute déclaration dénuée d'ambiguïté"));
    assert!(!html.contains("<img") && !html.contains("<script"));

    // One real attempt, confirmed acceptance, relay recorded.
    let s = state(&app, email_id).await;
    assert_eq!(s.status, "sent");
    assert_eq!(s.attempts, 1, "exactly one real attempt");
    assert!(s.accepted_at.is_some() && s.last_attempt_at.is_some());
    assert_eq!(s.transport_code.as_deref(), Some("capture"));
    assert_eq!(s.relay_id.as_deref(), Some("capture"));
    assert_eq!(s.failure_code, None);

    // A new sale under v2 freezes v2, and an operational withdrawal URL is announced.
    let (order2, _n2, _t2) = place_bank_order(&app, "lea@example.invalid", "v2.0-fr").await;
    let email2 = intent_of(&app, "order_confirmation", "order_id", order2).await;
    let service2 = Arc::new(
        service_with(&app, config.clone(), vec![capture.clone()], true, None)
            .with_withdrawal_destination(WithdrawalDestination::External(
                "https://retractation.kopang.example/renoncer".to_owned(),
            )),
    );
    run_email_job(&service2, &app, email2)
        .await
        .expect("dispatch v2");
    let msg2 = capture.messages().pop().expect("second message");
    assert_eq!(msg2.attachments[0].bytes(), TERMS_V2.as_bytes());
    assert!(
        msg2.text_body
            .contains("https://retractation.kopang.example/renoncer")
    );
    assert!(
        unescape_html(&msg2.html_body.unwrap())
            .contains("href=\"https://retractation.kopang.example/renoncer\"")
    );
    // The first sale still resolves to its own text.
    let reference: ContractDocumentRef =
        serde_json::from_value(docs["terms"].clone()).expect("ref");
    let doc = load_contract_document(&app, ContractDocumentKind::Terms, &reference)
        .await
        .expect("load")
        .expect("doc");
    assert_eq!(doc.content_text, TERMS_V1);

    // A sale whose terms text was never registered fails visibly instead of sending.
    let (order3, _n3, _t3) = place_bank_order(&app, "noel@example.invalid", "v9-non-publiee").await;
    let email3 = intent_of(&app, "order_confirmation", "order_id", order3).await;
    let before = capture.len();
    run_email_job(&service, &app, email3)
        .await
        .expect("final failure acknowledges the job");
    let s3 = state(&app, email3).await;
    assert_eq!(
        (s3.status.as_str(), s3.failure_code.as_deref(), s3.attempts),
        ("failed", Some("contract_documents_missing"), 0)
    );
    assert_eq!(capture.len(), before);
}

// ============================================================================
// T3 — E2: one dispatch notice per physical shipment; carrier label and number only
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t3_shipment_dispatch_one_notice_per_shipment(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let admin_id = create_test_admin(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let (order_id, order_number, total) =
        place_bank_order(&app, "lea@example.invalid", "v1.0-fr").await;
    pay_order(&app, order_id, total, admin_id).await;

    let draft = create_shipment(
        &app,
        order_id,
        &CreateShipmentInput {
            items: None,
            source_code: None,
            carrier_code: Some("colissimo".to_owned()),
            method_code: None,
            mark_as_shipped: false,
            tracks: vec![ShipmentTrackInput {
                carrier_code: "colissimo".to_owned(),
                tracking_number: "6A12345678901".to_owned(),
                tracking_url: Some("https://suivi.evil.example/colis?id=1".to_owned()),
            }],
            comment: None,
            actor_admin_id: Some(admin_id),
            actor_name: Some("Admin Test".to_owned()),
        },
    )
    .await
    .expect("create draft shipment");
    let count = |app: PgPool| async move {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM email_outbox WHERE template_id = 'shipment_tracking'",
        )
        .fetch_one(&app)
        .await
        .expect("count")
    };
    assert_eq!(
        count(app.clone()).await,
        0,
        "no notice for a draft shipment"
    );

    transition_shipment(
        &app,
        draft.id,
        &TransitionShipmentInput {
            status: ShipmentStatus::Shipped,
            delivered_at: None,
            comment: None,
            actor_admin_id: Some(admin_id),
            actor_name: Some("Admin Test".to_owned()),
        },
    )
    .await
    .expect("mark shipped");
    assert_eq!(count(app.clone()).await, 1);
    let email_id = intent_of(&app, "shipment_tracking", "shipment_id", draft.id).await;

    let capture = Arc::new(CaptureEmailTransport::new());
    let service = Arc::new(service_with(
        &app,
        mail_config(&app, "capture").await,
        vec![capture.clone()],
        true,
        None,
    ));
    let job = claim_email_job(&app, email_id).await.expect("job");
    let handler = MailJobHandler::new(service.clone());
    handler.handle(&job).await.expect("dispatch");
    complete_job(&app, &job).await.expect("complete");
    // A replay of the same (completed) job holds no lease: nothing more is sent.
    handler.handle(&job).await.expect("replay is a no-op");
    let messages = capture.messages();
    assert_eq!(messages.len(), 1);
    let msg = &messages[0];
    assert_eq!(msg.to, "lea@example.invalid");
    assert!(msg.subject.contains(&draft.shipment_number));
    assert!(msg.text_body.contains(&order_number));
    assert!(
        msg.text_body
            .contains("Colissimo : numéro de suivi 6A12345678901"),
        "{}",
        msg.text_body
    );
    let html = msg.html_body.as_deref().unwrap();
    assert!(
        !msg.text_body.contains("evil.example") && !html.contains("evil.example"),
        "a free tracking URL is never linked"
    );
    assert!(
        !msg.text_body.contains("colissimo :"),
        "the raw carrier code is never shown"
    );
    assert_eq!(state(&app, email_id).await.attempts, 1);
}

// ============================================================================
// T4 — E2: invoice mail attaches the exact sealed PDF; recovery mails a P1.3a invoice
//      whose first render failed, never a historical one; a tampered file is refused.
// ============================================================================

async fn invoice_of(app: &PgPool, order_id: Uuid, admin_id: Uuid) -> gelyan_core::InvoiceDetail {
    let existing = gelyan_core::list_order_invoices(app, order_id)
        .await
        .expect("list invoices");
    if let Some(first) = existing.first() {
        return gelyan_core::get_invoice(app, first.id)
            .await
            .expect("get invoice");
    }
    issue_invoice(
        app,
        order_id,
        &IssueInvoiceInput {
            items: None,
            include_shipping: None,
            notes: None,
            actor_admin_id: Some(admin_id),
            actor_name: Some("Admin Test".to_owned()),
        },
    )
    .await
    .expect("issue invoice")
}

async fn render_pending(app: &PgPool, storage: &Arc<dyn MediaStorage>, invoice_id: Uuid) {
    let payload: serde_json::Value = sqlx::query_scalar(
        r#"SELECT payload FROM async_jobs WHERE job_type = 'accounting.render_facturx_pdf'
             AND payload->>'document_id' = $1 AND status = 'pending'
           ORDER BY created_at DESC LIMIT 1"#,
    )
    .bind(invoice_id.to_string())
    .fetch_one(app)
    .await
    .expect("pending render job");
    let job = ClaimedAsyncJob {
        id: Uuid::now_v7(),
        queue: "default".to_owned(),
        job_type: "accounting.render_facturx_pdf".to_owned(),
        payload,
        attempts: 1,
        max_attempts: 5,
        locked_at: OffsetDateTime::now_utc(),
    };
    FacturxRenderHandler::new(app.clone(), storage.clone())
        .handle(&job)
        .await
        .expect("render + seal");
}

async fn kill_render_jobs(pool: &PgPool, invoice_id: Uuid) {
    sqlx::query(
        "UPDATE async_jobs SET status = 'dead', locked_at = NULL WHERE job_type = 'accounting.render_facturx_pdf' AND payload->>'document_id' = $1",
    )
    .bind(invoice_id.to_string())
    .execute(pool)
    .await
    .expect("kill render job");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t4_invoice_mail_exact_pdf_recovery_and_tampering(pool: PgPool) {
    use sha2::Digest;
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let admin_id = create_test_admin(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let media_dir = std::env::temp_dir().join(format!("gelyan-p13a-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(media_dir.clone()));

    let mut invoices = Vec::new();
    for email in [
        "live@example.invalid",
        "historique@example.invalid",
        "reprise@example.invalid",
    ] {
        let (order_id, _n, total) = place_bank_order(&app, email, "v1.0-fr").await;
        pay_order(&app, order_id, total, admin_id).await;
        invoices.push(invoice_of(&app, order_id, admin_id).await);
    }
    let (live, historical, recovered) = (&invoices[0], &invoices[1], &invoices[2]);
    let notifications: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM invoice_seal_notifications WHERE consumed_at IS NULL",
    )
    .fetch_one(&app)
    .await
    .expect("decisions");
    assert_eq!(
        notifications, 3,
        "the decision to mail is recorded at issuance"
    );
    let payload_flags: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs WHERE job_type = 'accounting.render_facturx_pdf' AND payload ? 'notify_on_seal'",
    )
    .fetch_one(&app)
    .await
    .expect("flags");
    assert_eq!(
        payload_flags, 0,
        "the decision never lives in a job payload"
    );
    assert!(
        sqlx::query("DELETE FROM invoice_seal_notifications WHERE invoice_id = $1")
            .bind(live.id)
            .execute(&app)
            .await
            .is_err(),
        "the runtime cannot drop a decision"
    );

    // Historical invoice: issued before P1.3a (no decision); its render job died.
    sqlx::query("DELETE FROM invoice_seal_notifications WHERE invoice_id = $1")
        .bind(historical.id)
        .execute(&pool)
        .await
        .expect("historical fixture");
    kill_render_jobs(&pool, historical.id).await;
    // P1.3a invoice whose first render job died before sealing.
    kill_render_jobs(&pool, recovered.id).await;

    render_pending(&app, &storage, live.id).await;
    let enqueued = recover_unsealed_documents(&app).await.expect("recovery");
    assert!(
        enqueued >= 2,
        "both unsealed invoices are re-enqueued, got {enqueued}"
    );
    render_pending(&app, &storage, historical.id).await;
    render_pending(&app, &storage, recovered.id).await;

    let mailed: Vec<Uuid> = sqlx::query_scalar(
        "SELECT (payload->>'invoice_id')::uuid FROM email_outbox WHERE template_id = 'invoice' ORDER BY created_at",
    )
    .fetch_all(&app)
    .await
    .expect("invoice intents");
    assert_eq!(
        mailed,
        vec![live.id, recovered.id],
        "recovery mails the P1.3a invoice, never the historical one"
    );
    let consumed: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT invoice_id, email_id FROM invoice_seal_notifications WHERE consumed_at IS NOT NULL ORDER BY requested_at",
    )
    .fetch_all(&app)
    .await
    .expect("consumed");
    assert_eq!(consumed.len(), 2);
    assert!(consumed.iter().all(|(_, e)| e.is_some()));

    let capture = Arc::new(CaptureEmailTransport::new());
    let service = Arc::new(service_with(
        &app,
        mail_config(&app, "capture").await,
        vec![capture.clone()],
        true,
        Some(storage.clone()),
    ));

    // Live invoice: exact sealed bytes.
    let live_email = intent_of(&app, "invoice", "invoice_id", live.id).await;
    run_email_job(&service, &app, live_email)
        .await
        .expect("dispatch invoice");
    let msg = capture.messages().pop().expect("invoice message");
    assert_eq!(msg.to, "live@example.invalid");
    assert!(msg.subject.contains(&live.invoice_number));
    assert_eq!(msg.attachments.len(), 1);
    let att = &msg.attachments[0];
    assert_eq!(att.content_type().as_str(), "application/pdf");
    assert!(att.bytes().starts_with(b"%PDF-"));
    let sealed: String = sqlx::query_scalar("SELECT pdf_sha256 FROM invoices WHERE id = $1")
        .bind(live.id)
        .fetch_one(&app)
        .await
        .expect("digest");
    assert_eq!(hex::encode(sha2::Sha256::digest(att.bytes())), sealed);
    assert_eq!(state(&app, live_email).await.status, "sent");

    // Recovered invoice whose stored file was altered: refused, nothing sent.
    let key: String = sqlx::query_scalar("SELECT pdf_storage_key FROM invoices WHERE id = $1")
        .bind(recovered.id)
        .fetch_one(&app)
        .await
        .expect("key");
    std::fs::write(media_dir.join(&key), b"%PDF-1.7 tampered").expect("tamper");
    let recovered_email = intent_of(&app, "invoice", "invoice_id", recovered.id).await;
    let before = capture.len();
    run_email_job(&service, &app, recovered_email)
        .await
        .expect("final failure");
    let s = state(&app, recovered_email).await;
    assert_eq!(
        (s.status.as_str(), s.failure_code.as_deref(), s.attempts),
        ("failed", Some("attachment_integrity"), 0)
    );
    assert_eq!(capture.len(), before);
    let _ = std::fs::remove_dir_all(media_dir);
}

// ============================================================================
// T5 — E1: the REAL worker reclaims a job whose handoff was accepted but never recorded:
//      « à vérifier », exactly one handoff, one business action.
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t5_worker_reclaim_after_acceptance_marks_uncertain_once(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let (order_id, _n, _t) = place_bank_order(&app, "crash@example.invalid", "v1.0-fr").await;
    let email_id = intent_of(&app, "order_confirmation", "order_id", order_id).await;
    // Only the delivery job is relevant to this worker run.
    sqlx::query("DELETE FROM async_jobs WHERE job_type <> $1")
        .bind(JOB_TYPE_EMAIL_DELIVER)
        .execute(&pool)
        .await
        .expect("isolate");

    let spy = SpyTransport::new("smtp", "smtp:global:relay.example:587:starttls");
    spy.hang_after_send.store(true, Ordering::SeqCst);
    let service = Arc::new(service_with(
        &app,
        mail_config(&app, "smtp").await,
        vec![spy.clone()],
        false,
        None,
    ));
    let registry = GelyanBuilder::new().build().expect("registry");
    let worker = Arc::new(
        AsyncWorker::new(app.clone(), WorkerConfig::default(), &registry).with_handler(
            JOB_TYPE_EMAIL_DELIVER,
            Arc::new(MailJobHandler::new(service.clone())),
        ),
    );

    // Worker A: the relay accepts, then the process dies before recording the outcome.
    let worker_a = worker.clone();
    let task = tokio::spawn(async move { worker_a.process_one().await });
    let spy_a = spy.clone();
    wait_until(move || spy_a.sends() == 1).await;
    task.abort();
    let _ = task.await;
    let s = state(&app, email_id).await;
    assert_eq!((s.status.as_str(), s.attempts), ("sending", 1));
    assert!(
        s.accepted_at.is_none(),
        "an unrecorded acceptance is never presented as sent"
    );

    // The visibility timeout elapses (deterministically) and worker B reclaims the job.
    sqlx::query(
        "UPDATE async_jobs SET locked_at = locked_at - interval '10 minutes' WHERE job_type = $1",
    )
    .bind(JOB_TYPE_EMAIL_DELIVER)
    .execute(&pool)
    .await
    .expect("expire lease");
    spy.hang_after_send.store(false, Ordering::SeqCst);
    let outcome = worker.process_one().await.expect("worker B");
    assert!(
        matches!(outcome, WorkerStepOutcome::Completed { .. }),
        "{outcome:?}"
    );
    let s = state(&app, email_id).await;
    assert_eq!(s.status, "uncertain");
    assert_eq!(
        s.failure_code.as_deref(),
        Some("worker_interrupted_after_handoff")
    );
    assert_eq!(s.attempts, 1);
    assert_eq!(spy.sends(), 1, "never resent automatically");
    assert!(matches!(
        worker.process_one().await.expect("idle"),
        WorkerStepOutcome::Idle
    ));
    let orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(&app)
        .await
        .expect("orders");
    let intents: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM email_outbox")
        .fetch_one(&app)
        .await
        .expect("intents");
    assert_eq!(
        (orders, intents),
        (1, 1),
        "one business action, one logical message"
    );
}

// ============================================================================
// T5b — E1: a worker that lost its lease during preparation never starts a handoff
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t5b_stale_worker_never_starts_a_handoff(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let (order_id, _n, _t) = place_bank_order(&app, "slow@example.invalid", "v1.0-fr").await;
    let email_id = intent_of(&app, "order_confirmation", "order_id", order_id).await;

    let spy = SpyTransport::new("smtp", "smtp:global:relay.example:587:starttls");
    let thief = pool.clone();
    // While worker A prepares, its lease expires and another worker reclaims the job.
    *spy.on_resolve.lock().unwrap() = Some(Arc::new(move || {
        let thief = thief.clone();
        Box::pin(async move {
            sqlx::query("UPDATE async_jobs SET locked_at = now() + interval '1 second', attempts = attempts + 1 WHERE job_type = $1")
                .bind(JOB_TYPE_EMAIL_DELIVER)
                .execute(&thief)
                .await
                .expect("reclaim");
        })
    }));
    let service = Arc::new(service_with(
        &app,
        mail_config(&app, "smtp").await,
        vec![spy.clone()],
        false,
        None,
    ));
    let job_a = claim_email_job(&app, email_id).await.expect("job");
    MailJobHandler::new(service.clone())
        .handle(&job_a)
        .await
        .expect("a stale worker stops quietly");
    assert_eq!(spy.sends(), 0, "no handoff without the real lease");
    let s = state(&app, email_id).await;
    assert_eq!((s.status.as_str(), s.attempts), ("in_progress", 0));
    assert!(
        !complete_job(&app, &job_a).await.expect("fenced"),
        "the stale claim cannot complete the job"
    );

    // The new owner resumes the prepared intent and sends exactly once.
    *spy.on_resolve.lock().unwrap() = None;
    run_email_job(&service, &app, email_id)
        .await
        .expect("new owner");
    let s = state(&app, email_id).await;
    assert_eq!((s.status.as_str(), s.attempts), ("sent", 1));
    assert_eq!(spy.sends(), 1);
}

// ============================================================================
// T6 — Real SMTP exchanges against a loopback service (multipart/PDF; refusals and an
//      ambiguous end of DATA)
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum SmtpMode {
    Accept,
    RejectRcpt550,
    TempFailMail451,
    DropAfterData,
}

async fn spawn_loopback_smtp(mode: SmtpMode) -> (u16, tokio::sync::mpsc::Receiver<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(4);
    tokio::spawn(async move {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut in_data = false;
        let mut data = Vec::new();
        socket
            .write_all(b"220 loopback.test ESMTP capture\r\n")
            .await
            .ok();
        'outer: while let Ok(n) = socket.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            while let Some(pos) = buf.windows(2).position(|w| w == b"\r\n") {
                let line = String::from_utf8_lossy(&buf[..pos]).to_string();
                buf.drain(..pos + 2);
                if in_data {
                    if line == "." {
                        in_data = false;
                        let _ = tx.send(String::from_utf8_lossy(&data).to_string()).await;
                        if mode == SmtpMode::DropAfterData {
                            // The relay may have accepted; the connection dies first.
                            break 'outer;
                        }
                        socket.write_all(b"250 2.0.0 Ok: queued\r\n").await.ok();
                    } else {
                        let line = line.strip_prefix('.').map_or(line.clone(), str::to_owned);
                        data.extend_from_slice(line.as_bytes());
                        data.extend_from_slice(b"\r\n");
                    }
                    continue;
                }
                let upper = line.to_uppercase();
                let reply: &[u8] = if upper.starts_with("MAIL") && mode == SmtpMode::TempFailMail451
                {
                    b"451 4.3.0 Try again later\r\n"
                } else if upper.starts_with("RCPT") && mode == SmtpMode::RejectRcpt550 {
                    b"550 5.1.1 Mailbox unavailable: client@example.invalid\r\n"
                } else if upper.starts_with("DATA") {
                    in_data = true;
                    data.clear();
                    b"354 End data with <CR><LF>.<CR><LF>\r\n"
                } else if upper.starts_with("QUIT") {
                    socket.write_all(b"221 Bye\r\n").await.ok();
                    break 'outer;
                } else {
                    b"250 Ok\r\n"
                };
                socket.write_all(reply).await.ok();
            }
        }
    });
    (port, rx)
}

struct LoopbackProfile {
    port: u16,
    calls: AtomicUsize,
}

#[async_trait]
impl SmtpProfileSource for LoopbackProfile {
    async fn smtp_profile(&self, scope: Scope) -> Result<SmtpProfile, GelyanError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(SmtpProfile {
            scope,
            host: "127.0.0.1".to_owned(),
            port: self.port,
            security: SmtpSecurity::None,
            timeout_seconds: 10,
            username: None,
            password: None,
        })
    }
}

fn invoice_message(pdf: &[u8]) -> EmailMessage {
    EmailMessage {
        scope: Scope::Global,
        from: "Kopang <no-reply@kopang.test>".to_owned(),
        reply_to: Some("support@kopang.test".to_owned()),
        to: "client@example.invalid".to_owned(),
        subject: "Votre facture FA-2026-000001 — Kopang".to_owned(),
        text_body: "Bonjour,\n\nVotre facture est jointe.\n".to_owned(),
        html_body: Some(
            "<p>Bonjour,</p><p>Votre facture est <strong>jointe</strong>.</p>".to_owned(),
        ),
        attachments: vec![
            gelyan_ext::EmailAttachment::new(
                "FA-2026-000001.pdf",
                gelyan_ext::EmailContentType::pdf(),
                pdf.to_vec(),
            )
            .expect("valid PDF attachment"),
        ],
        message_id: "<invoice-0193c9d1@kopang.test>".to_owned(),
    }
}

async fn smtp_send(
    mode: SmtpMode,
) -> (
    Result<EmailSendReceipt, EmailTransportError>,
    Option<String>,
) {
    let (port, mut rx) = spawn_loopback_smtp(mode).await;
    let transport = SmtpEmailTransport::new(Arc::new(LoopbackProfile {
        port,
        calls: AtomicUsize::new(0),
    }));
    let pdf = b"%PDF-1.7\n1 0 obj<</Type/Catalog>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n";
    let route = transport.resolve_route(Scope::Global).await.expect("route");
    assert_eq!(
        route.relay_id(),
        "smtp:global:127.0.0.1:".to_owned() + &port.to_string() + ":none"
    );
    let result = transport.send(&route, &invoice_message(pdf)).await;
    let raw = tokio::time::timeout(Duration::from_millis(500), rx.recv())
        .await
        .ok()
        .flatten();
    (result, raw)
}

#[tokio::test]
async fn t6_smtp_loopback_multipart_pdf_exact_bytes() {
    let pdf: &[u8] = b"%PDF-1.7\n1 0 obj<</Type/Catalog>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n";
    let (result, raw) = smtp_send(SmtpMode::Accept).await;
    let receipt = result.expect("accepted");
    assert!(receipt.provider_message_id.is_none());
    let raw = raw.expect("captured DATA");
    assert!(raw.contains("multipart/mixed") && raw.contains("multipart/alternative"));
    assert!(raw.contains("Content-Type: application/pdf"));
    assert!(raw.contains("filename=\"FA-2026-000001.pdf\""));
    assert!(raw.contains("Message-ID: <invoice-0193c9d1@kopang.test>"));
    assert!(!raw.contains("<img"));
    let (headers, body) = extract_pdf_part(&raw);
    let body = body.strip_suffix('\n').unwrap_or(&body).to_owned();
    let decoded = if headers.contains("Content-Transfer-Encoding: base64") {
        base64_decode(
            &body
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>(),
        )
    } else {
        quoted_printable_decode(&body)
    };
    assert_eq!(decoded, pdf, "attached bytes identical to the original");
}

#[tokio::test]
async fn t6b_smtp_refusals_and_ambiguous_end_of_data_are_classified() {
    let (result, raw) = smtp_send(SmtpMode::RejectRcpt550).await;
    let err = result.expect_err("refused recipient");
    assert_eq!(
        (err.category, err.code, err.reply_code),
        (
            gelyan_ext::EmailFailureCategory::Permanent,
            "smtp_rejected",
            Some(550)
        )
    );
    assert!(raw.is_none(), "no content was written");

    let (result, _raw) = smtp_send(SmtpMode::TempFailMail451).await;
    let err = result.expect_err("temporary refusal");
    assert_eq!(
        (err.category, err.code, err.reply_code),
        (
            gelyan_ext::EmailFailureCategory::Transient,
            "smtp_rejected",
            Some(451)
        )
    );

    let (result, raw) = smtp_send(SmtpMode::DropAfterData).await;
    let err = result.expect_err("no final reply");
    assert_eq!(
        err.category,
        gelyan_ext::EmailFailureCategory::Uncertain,
        "{err:?}"
    );
    assert_eq!(err.code, "smtp_outcome_unknown");
    assert!(
        raw.is_some(),
        "the content reached the relay: acceptance is unknown"
    );
    // The diagnostic is a fixed code: the relay's free text (with the address) is dropped.
    assert!(!format!("{err:?}").contains("example.invalid"));
}

fn extract_pdf_part(raw: &str) -> (String, String) {
    let mut headers = String::new();
    let mut body = String::new();
    let (mut seen, mut in_body) = (false, false);
    for line in raw.lines().map(|l| l.trim_end_matches('\r')) {
        if !seen {
            if line.contains("Content-Type: application/pdf") {
                seen = true;
                headers.push_str(line);
                headers.push('\n');
            }
            continue;
        }
        if !in_body {
            if line.trim().is_empty() {
                in_body = true;
            } else {
                headers.push_str(line);
                headers.push('\n');
            }
            continue;
        }
        if line.starts_with("--") {
            break;
        }
        body.push_str(line);
        body.push('\n');
    }
    (headers, body)
}

fn base64_decode(input: &str) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut acc, mut nbits) = (Vec::new(), 0u32, 0);
    for &b in input.as_bytes() {
        if b == b'=' {
            break;
        }
        let Some(val) = TABLE.iter().position(|&t| t == b) else {
            continue;
        };
        acc = (acc << 6) | u32::try_from(val).unwrap();
        nbits += 6;
        if nbits >= 8 {
            nbits -= 8;
            out.push(u8::try_from((acc >> nbits) & 0xff).unwrap());
        }
    }
    out
}

fn quoted_printable_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let hex = |b: u8| char::from(b).to_digit(16).map(|d| u8::try_from(d).unwrap());
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        if bytes[i] == b'=' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
            if bytes[i + 1] == b'\n' {
                i += 2;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

// ============================================================================
// T7 — E1: demo mode never touches SMTP, even with a relay and synthetic secrets set
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t7_demo_mode_never_resolves_or_opens_smtp(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let config = mail_config(&app, "smtp").await;
    set_mail_value(&app, CONFIG_MAIL_SMTP_HOST, json!("smtp.relay.example")).await;
    config
        .update_values(
            Scope::Global,
            &[
                gelyan_core::ConfigValueUpdate {
                    module_id: MAIL_MODULE_ID.to_owned(),
                    path: CONFIG_MAIL_SMTP_USERNAME.to_owned(),
                    value: Some(json!("synthetic-user")),
                    inherit: false,
                },
                gelyan_core::ConfigValueUpdate {
                    module_id: MAIL_MODULE_ID.to_owned(),
                    path: CONFIG_MAIL_SMTP_PASSWORD.to_owned(),
                    value: Some(json!("synthetic-secret")),
                    inherit: false,
                },
            ],
        )
        .await
        .expect("synthetic SMTP secrets stored");

    let profiles = Arc::new(LoopbackProfile {
        port: 9,
        calls: AtomicUsize::new(0),
    });
    let smtp = Arc::new(SmtpEmailTransport::new(profiles.clone()));
    let smtp_spy = SpyTransport::new("smtp_spy", "spy");
    let capture = Arc::new(CaptureEmailTransport::new());
    let service = Arc::new(service_with(
        &app,
        config,
        vec![smtp, smtp_spy.clone(), capture.clone()],
        true,
        None,
    ));
    let (order_id, _n, _t) = place_bank_order(&app, "demo@example.invalid", "v1.0-fr").await;
    let email_id = intent_of(&app, "order_confirmation", "order_id", order_id).await;
    run_email_job(&service, &app, email_id)
        .await
        .expect("demo dispatch");

    assert_eq!(
        profiles.calls.load(Ordering::SeqCst),
        0,
        "no SMTP profile (or secret) is ever read in demo mode"
    );
    assert_eq!((smtp_spy.resolves(), smtp_spy.sends()), (0, 0));
    assert_eq!(capture.len(), 1);
    let s = state(&app, email_id).await;
    assert_eq!(
        (s.status.as_str(), s.transport_code.as_deref()),
        ("sent", Some("capture"))
    );
}

// ============================================================================
// T8 — Settings: fr-FR only, trusted origins, explicit sender outside demo mode
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t8_settings_are_validated_never_silently_replaced(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let seeded = gelyan_core::seed_baseline(&pool).await.expect("seed");
    let app = connect_as_gelyan_app(&pool).await;
    let config = Arc::new(
        ConfigService::new_with_metadata(
            app.clone(),
            MasterKey::generate(),
            vec![core_mail_config_section_with_metadata()],
        )
        .expect("config service"),
    );
    let scope = Scope::Store(seeded.store_id);
    let resolve = |demo: bool| {
        let (app, config) = (app.clone(), config.clone());
        async move { resolve_mail_settings(&app, config.as_ref(), scope, demo).await }
    };

    let err = resolve(false)
        .await
        .expect_err("non-demo requires a sender");
    assert!(
        matches!(&err, GelyanError::Validation { message, .. } if message.contains("sender_email"))
    );
    let demo = resolve(true).await.expect("demo never blocks");
    assert_eq!(demo.transport, "capture");
    assert!(demo.sender_email.starts_with("no-reply@"));

    set_mail_value(
        &app,
        CONFIG_MAIL_SENDER_EMAIL,
        json!("no-reply@kopang.test"),
    )
    .await;
    set_mail_value(&app, CONFIG_MAIL_LOCALE, json!("en-GB")).await;
    assert!(
        resolve(false).await.is_err(),
        "only fr-FR has complete templates"
    );
    set_mail_value(&app, CONFIG_MAIL_LOCALE, json!("fr-FR")).await;

    for bad in [
        "javascript:alert(1)",
        "http://boutique.example",
        "https://user:pass@boutique.example",
        "https://boutique.example/chemin",
        "https://boutique.example/?q=1",
        "https://boutique.example/#x",
    ] {
        set_mail_value(&app, CONFIG_MAIL_LINKS_BASE_URL, json!(bad)).await;
        assert!(
            resolve(false).await.is_err(),
            "{bad} must be refused, not replaced"
        );
    }
    for (good, origin) in [
        ("https://boutique.example", "https://boutique.example"),
        (
            "https://Boutique.Example:8443/",
            "https://boutique.example:8443",
        ),
        ("http://127.0.0.1:4200", "http://127.0.0.1:4200"),
        ("http://localhost:4200", "http://localhost:4200"),
    ] {
        set_mail_value(&app, CONFIG_MAIL_LINKS_BASE_URL, json!(good)).await;
        assert_eq!(resolve(false).await.expect(good).links_base_url, origin);
    }
}

// ============================================================================
// T9 — Manual retry is reserved atomically; sent / in-flight intents are refused
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t9_manual_retry_is_atomic_and_bounded(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let admin_id = create_test_admin(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let (order_id, _n, _t) = place_bank_order(&app, "retry@example.invalid", "v1.0-fr").await;
    let email_id = intent_of(&app, "order_confirmation", "order_id", order_id).await;

    let spy = SpyTransport::new("smtp", "smtp:global:relay.example:587:starttls");
    spy.script(Err(
        EmailTransportError::permanent("smtp_rejected").with_reply_code(550)
    ));
    let service = Arc::new(service_with(
        &app,
        mail_config(&app, "smtp").await,
        vec![spy.clone()],
        false,
        None,
    ));

    let in_flight = retry_email_outbox(&app, email_id, admin_id, false, None).await;
    assert!(
        matches!(in_flight, Err(GelyanError::Conflict { ref code, .. }) if code == "not_retryable"),
        "a pending intent is not retryable"
    );

    run_email_job(&service, &app, email_id)
        .await
        .expect("permanent refusal is final");
    let s = state(&app, email_id).await;
    assert_eq!(
        (
            s.status.as_str(),
            s.failure_code.as_deref(),
            s.smtp_reply_code,
            s.attempts
        ),
        ("failed", Some("smtp_rejected"), Some(550), 1)
    );
    assert_eq!(
        job_status(&app, email_id).await,
        vec!["completed".to_owned()],
        "a permanent refusal is not retried by the worker"
    );

    // Two concurrent Admin retries: exactly one reservation, one new job.
    let (a, b) = tokio::join!(
        retry_email_outbox(&app, email_id, admin_id, false, None),
        retry_email_outbox(&app, email_id, admin_id, false, None)
    );
    let oks = [&a, &b].iter().filter(|r| r.is_ok()).count();
    assert_eq!(oks, 1, "{a:?} / {b:?}");
    let loser = if a.is_err() { a } else { b };
    assert!(
        matches!(loser, Err(GelyanError::Conflict { ref code, .. }) if code == "not_retryable")
    );
    assert_eq!(
        job_status(&app, email_id).await,
        vec!["completed".to_owned(), "pending".to_owned()]
    );
    let s = state(&app, email_id).await;
    assert_eq!(
        (s.status.as_str(), s.attempt_base, s.attempts),
        ("pending", 1, 1),
        "fresh bounded budget"
    );

    run_email_job(&service, &app, email_id)
        .await
        .expect("retry sends");
    let s = state(&app, email_id).await;
    assert_eq!((s.status.as_str(), s.attempts), ("sent", 2));
    let sent = spy.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[0].1.message_id, sent[1].1.message_id,
        "same stable message id"
    );
    let again = retry_email_outbox(&app, email_id, admin_id, false, None).await;
    assert!(matches!(again, Err(GelyanError::Conflict { ref code, .. }) if code == "already_sent"));
    let orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(&app)
        .await
        .expect("orders");
    assert_eq!(orders, 1, "the business action is never repeated");
}

// ============================================================================
// T10 — An uncertain delivery is never silently re-routed through another relay
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t10_relay_change_after_uncertain_outcome_requires_a_decision(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    let admin_id = create_test_admin(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let (order_id, _n, _t) = place_bank_order(&app, "relay@example.invalid", "v1.0-fr").await;
    let email_id = intent_of(&app, "order_confirmation", "order_id", order_id).await;

    let spy = SpyTransport::new("smtp", "smtp:global:relay-a.example:587:starttls");
    spy.script(Err(EmailTransportError::uncertain("smtp_outcome_unknown")));
    let service = Arc::new(service_with(
        &app,
        mail_config(&app, "smtp").await,
        vec![spy.clone()],
        false,
        None,
    ));
    run_email_job(&service, &app, email_id)
        .await
        .expect("uncertain is final for the worker");
    let s = state(&app, email_id).await;
    assert_eq!(s.status, "uncertain");
    assert_eq!(
        s.relay_id.as_deref(),
        Some("smtp:global:relay-a.example:587:starttls"),
        "relay recorded before the handoff"
    );

    // The operator changes the relay and retries without deciding: nothing is sent.
    spy.set_relay("smtp:global:relay-b.example:587:starttls");
    retry_email_outbox(&app, email_id, admin_id, false, None)
        .await
        .expect("retry reserved");
    run_email_job(&service, &app, email_id)
        .await
        .expect("blocked");
    let s = state(&app, email_id).await;
    assert_eq!(
        (s.status.as_str(), s.failure_code.as_deref()),
        ("uncertain", Some("relay_changed"))
    );
    assert_eq!(spy.sends(), 1);
    let detail = get_email_outbox_detail(&app, email_id)
        .await
        .expect("detail");
    assert!(detail.item.requires_relay_decision);
    assert_eq!(
        detail.relay_id.as_deref(),
        Some("smtp:global:relay-a.example:587:starttls")
    );
    // The runtime cannot rewrite the relay of an uncertain attempt either.
    assert!(
        sqlx::query("UPDATE email_outbox SET relay_id = 'other' WHERE id = $1")
            .bind(email_id)
            .execute(&app)
            .await
            .is_err()
    );

    // Explicit decision: the new relay is used.
    retry_email_outbox(&app, email_id, admin_id, true, None)
        .await
        .expect("retry with decision");
    run_email_job(&service, &app, email_id).await.expect("sent");
    let s = state(&app, email_id).await;
    assert_eq!(
        (s.status.as_str(), s.relay_id.as_deref()),
        ("sent", Some("smtp:global:relay-b.example:587:starttls"))
    );
    assert_eq!(spy.sends(), 2);
}

// ============================================================================
// T11 — Every branch converges: final failure, really scheduled retry, or uncertain
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t11_failure_branches_keep_intent_and_job_consistent(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let seeded = gelyan_core::seed_baseline(&pool).await.expect("seed");
    let app = connect_as_gelyan_app(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let spy = SpyTransport::new("smtp", "smtp:global:relay.example:587:starttls");
    let config = mail_config(&app, "smtp").await;
    let service = Arc::new(service_with(
        &app,
        config.clone(),
        vec![spy.clone()],
        false,
        None,
    ));

    // (a) Transient refusal: back to pending with a real future run_at, job rescheduled.
    let (o1, _, _) = place_bank_order(&app, "transient@example.invalid", "v1.0-fr").await;
    let e1 = intent_of(&app, "order_confirmation", "order_id", o1).await;
    spy.script(Err(
        EmailTransportError::transient("smtp_rejected").with_reply_code(451)
    ));
    assert!(
        run_email_job(&service, &app, e1).await.is_err(),
        "the worker reschedules the job"
    );
    let s = state(&app, e1).await;
    assert_eq!(
        (s.status.as_str(), s.attempts, s.failure_code.as_deref()),
        ("pending", 1, Some("smtp_rejected"))
    );
    assert!(
        s.run_at > OffsetDateTime::now_utc(),
        "next try really scheduled"
    );
    assert_eq!(job_status(&app, e1).await, vec!["pending".to_owned()]);
    let detail = get_email_outbox_detail(&app, e1).await.expect("detail");
    assert!(detail.item.next_attempt_at.is_some() && detail.item.accepted_at.is_none());

    // (b) Transient refusals until the budget is spent: final failure, job acknowledged.
    for _ in 0..5 {
        spy.script(Err(
            EmailTransportError::transient("smtp_rejected").with_reply_code(451)
        ));
    }
    let mut last = Ok(());
    for _ in 0..5 {
        last = run_email_job(&service, &app, e1).await;
    }
    assert!(last.is_ok());
    let s = state(&app, e1).await;
    assert_eq!(
        (s.status.as_str(), s.attempts, s.failure_code.as_deref()),
        ("failed", 6, Some("retries_exhausted"))
    );
    assert_eq!(job_status(&app, e1).await, vec!["completed".to_owned()]);

    // (c) Address mismatch between the private copy and the order: final, copy erased.
    let (o2, _, _) = place_bank_order(&app, "real@example.invalid", "v1.0-fr").await;
    let (legal_entity_id, channel_id, store_id) = state_scope(&app, o2).await;
    let forged_event = Uuid::now_v7();
    let forged = EmailIntent {
        legal_entity_id,
        channel_id,
        store_id,
        event_id: forged_event,
        message_id: stable_message_id("order-confirmation", forged_event, "http://127.0.0.1:4200"),
        ..synthetic_intent(&seeded, o2, "someone-else@example.invalid")
    };
    let e2 = enqueue(&app, &forged).await.expect("forged intent");
    run_email_job(&service, &app, e2).await.expect("final");
    let s = state(&app, e2).await;
    assert_eq!(
        (s.status.as_str(), s.failure_code.as_deref(), s.attempts),
        ("failed", Some("recipient_mismatch"), 0)
    );
    assert_eq!(
        recipient_copy(&app, e2).await,
        None,
        "an inconsistent intent keeps no address"
    );

    // (d) Erasure while the message is being prepared: re-checked before the handoff.
    let (o3, _, _) = place_bank_order(&app, "erased@example.invalid", "v1.0-fr").await;
    let e3 = intent_of(&app, "order_confirmation", "order_id", o3).await;
    let eraser = app.clone();
    *spy.on_resolve.lock().unwrap() = Some(Arc::new(move || {
        let eraser = eraser.clone();
        Box::pin(async move {
            sqlx::query("UPDATE email_outbox_recipients SET recipient_email = NULL, erased_at = now() WHERE email_id = $1")
                .bind(e3)
                .execute(&eraser)
                .await
                .expect("erase");
        })
    }));
    let sends = spy.sends();
    run_email_job(&service, &app, e3).await.expect("final");
    *spy.on_resolve.lock().unwrap() = None;
    let s = state(&app, e3).await;
    assert_eq!(
        (s.status.as_str(), s.failure_code.as_deref(), s.attempts),
        ("failed", Some("recipient_erased"), 0)
    );
    assert_eq!(spy.sends(), sends, "nothing sent to an erased recipient");

    // (e) Anonymized source: final, never sent, copy erased.
    let (o4, _, _) = place_bank_order(&app, "anon@example.invalid", "v1.0-fr").await;
    let e4 = intent_of(&app, "order_confirmation", "order_id", o4).await;
    force_anonymize_order(&pool, o4).await;
    run_email_job(&service, &app, e4).await.expect("final");
    let s = state(&app, e4).await;
    assert_eq!(
        (s.status.as_str(), s.failure_code.as_deref()),
        ("failed", Some("entitlement_revoked"))
    );
    assert_eq!(recipient_copy(&app, e4).await, None);
    assert_eq!(spy.sends(), sends);

    // (f) Invalid configuration: final failure (never retried with a fallback), job acknowledged.
    let (o5, _, _) = place_bank_order(&app, "config@example.invalid", "v1.0-fr").await;
    let e5 = intent_of(&app, "order_confirmation", "order_id", o5).await;
    set_mail_value(
        &app,
        CONFIG_MAIL_LINKS_BASE_URL,
        json!("http://boutique.example"),
    )
    .await;
    run_email_job(&service, &app, e5).await.expect("final");
    let s = state(&app, e5).await;
    assert_eq!(
        (s.status.as_str(), s.failure_code.as_deref(), s.attempts),
        ("failed", Some("config_invalid"), 0)
    );
    assert_eq!(job_status(&app, e5).await, vec!["completed".to_owned()]);
}

async fn state_scope(app: &PgPool, order_id: Uuid) -> (Uuid, Uuid, Uuid) {
    sqlx::query_as("SELECT legal_entity_id, channel_id, store_id FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_one(app)
        .await
        .expect("order scope")
}

// ============================================================================
// T12 — Admin queue: masking, business references, private bounded search, filters
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t12_admin_queue_masks_and_searches_privately(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool)
        .await
        .expect("demo install");
    let app = connect_as_gelyan_app(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let (o1, n1, _) = place_bank_order(&app, "visible@example.invalid", "v1.0-fr").await;
    let (o2, _n2, _) = place_bank_order(&app, "anonyme@example.invalid", "v1.0-fr").await;
    force_anonymize_order(&pool, o2).await;
    let e1 = intent_of(&app, "order_confirmation", "order_id", o1).await;
    let e2 = intent_of(&app, "order_confirmation", "order_id", o2).await;

    let all = list_email_outbox(&app, &EmailOutboxFilter::default())
        .await
        .expect("list");
    assert_eq!(all.total, 2);
    let item = |id: Uuid| all.items.iter().find(|i| i.id == id).expect("item").clone();
    assert_eq!(
        item(e1).recipient_email.as_deref(),
        Some("visible@example.invalid")
    );
    assert_eq!(
        item(e2).recipient_email,
        None,
        "masked once the order is anonymized"
    );
    assert_eq!(item(e1).context.kind, "order");
    assert_eq!(
        item(e1).context.reference.as_deref(),
        Some(n1.as_str()),
        "business reference, not a UUID"
    );
    assert!(item(e1).next_attempt_at.is_some() && item(e1).accepted_at.is_none());

    let search = |q: &str| EmailOutboxFilter {
        q: Some(q.to_owned()),
        ..EmailOutboxFilter::default()
    };
    let by_ref = list_email_outbox(&app, &search(&n1))
        .await
        .expect("by reference");
    assert_eq!(
        by_ref.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![e1]
    );
    let by_addr = list_email_outbox(&app, &search("visible@"))
        .await
        .expect("by address");
    assert_eq!(by_addr.total, 1);
    assert_eq!(
        list_email_outbox(&app, &search("anonyme@"))
            .await
            .expect("masked")
            .total,
        0,
        "an anonymized address is not searchable"
    );
    assert_eq!(
        list_email_outbox(&app, &search("%"))
            .await
            .expect("literal")
            .total,
        0,
        "LIKE wildcards are literal"
    );
    let too_long = list_email_outbox(&app, &search(&"a".repeat(101))).await;
    assert!(matches!(too_long, Err(GelyanError::Validation { .. })));
    let wrong_status = list_email_outbox(
        &app,
        &EmailOutboxFilter {
            status: Some("delivered".to_owned()),
            ..EmailOutboxFilter::default()
        },
    )
    .await;
    assert!(matches!(wrong_status, Err(GelyanError::Validation { .. })));
    let other_store = list_email_outbox(
        &app,
        &EmailOutboxFilter {
            store_id: Some(Uuid::now_v7()),
            ..EmailOutboxFilter::default()
        },
    )
    .await
    .expect("store filter");
    assert_eq!(other_store.total, 0);
    let page = list_email_outbox(
        &app,
        &EmailOutboxFilter {
            limit: Some(1),
            offset: Some(1),
            ..EmailOutboxFilter::default()
        },
    )
    .await
    .expect("page");
    assert_eq!((page.items.len(), page.total), (1, 2));

    // The fixed-window purge erases the copy of an anonymized order at once.
    let (erased, _): (i64, i64) =
        sqlx::query_as("SELECT erased_recipients, purged_intents FROM purge_email_outbox()")
            .fetch_one(&app)
            .await
            .expect("purge");
    assert_eq!(erased, 1);
    assert_eq!(recipient_copy(&app, e2).await, None);
}

// ============================================================================
// T13 — Operator alert: persistent failures and queue age raise the health indicator
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn t13_delivery_health_raises_an_alert_while_intake_continues(pool: PgPool) {
    let seeded = gelyan_core::seed_baseline(&pool).await.expect("seed");
    let app = connect_as_gelyan_app(&pool).await;
    assert_eq!(
        mail_delivery_health(&app).await.expect("health").status,
        MailHealthStatus::Ok
    );

    let a = enqueue(
        &app,
        &synthetic_intent(&seeded, Uuid::now_v7(), "a@example.invalid"),
    )
    .await
    .expect("a");
    force_state(&pool, a, "run_at = now() - interval '6 minutes'").await;
    let h = mail_delivery_health(&app).await.expect("health");
    assert_eq!((h.status, h.due_count), (MailHealthStatus::Degraded, 1));

    for _ in 0..3 {
        let id = enqueue(
            &app,
            &synthetic_intent(&seeded, Uuid::now_v7(), "b@example.invalid"),
        )
        .await
        .expect("b");
        force_state(&pool, id, "status = 'failed', failure_category = 'transient', failure_code = 'smtp_connect_failed'").await;
    }
    let h = mail_delivery_health(&app).await.expect("health");
    assert_eq!(h.status, MailHealthStatus::Outage, "{h:?}");
    assert_eq!((h.failed_count, h.recent_transport_failures), (3, 3));

    // Intake continues: a new order event is still recorded durably.
    assert!(
        enqueue(
            &app,
            &synthetic_intent(&seeded, Uuid::now_v7(), "c@example.invalid")
        )
        .await
        .is_some()
    );
}

// ============================================================================
// T14 — The three contracts without a live trigger render completely; subjects
// ============================================================================

/// Decode the entities MiniJinja's HTML auto-escaping produces (browsers decode them in text
/// and attribute values alike).
fn unescape_html(html: &str) -> String {
    html.replace("&#x2f;", "/")
        .replace("&#x27;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn demo_settings() -> MailSettings {
    MailSettings {
        sender_name: "Kopang".to_owned(),
        sender_email: "no-reply@kopang.example".to_owned(),
        reply_to: None,
        locale: "fr-FR".to_owned(),
        transport: "capture".to_owned(),
        links_base_url: "https://boutique.kopang.example".to_owned(),
    }
}

#[test]
fn t14_inactive_contracts_render_every_mandatory_value() {
    let templates = MailTemplates::new();
    let settings = demo_settings();
    let cases: [(EmailTemplateId, &str, &[&str]); 3] = [
        (
            EmailTemplateId::GuestTrackingLink,
            "Suivi de votre commande ORD-2026-000042 — Kopang",
            &[
                "ORD-2026-000042",
                "https://boutique.kopang.example/suivi-commande#t=jeton-synthetique",
                "180 jours après la clôture de votre commande",
            ],
        ),
        (
            EmailTemplateId::PasswordReset,
            "Réinitialisation de votre mot de passe — Kopang",
            &[
                "Léa Martin",
                "https://boutique.kopang.example/compte/reinitialiser#t=jeton-synthetique",
                "lundi 19 octobre 2026 à 18:26 (UTC+02:00)",
                "ignorez ce message",
            ],
        ),
        (
            EmailTemplateId::WithdrawalAcknowledgment,
            "Accusé de réception de votre rétractation — Kopang",
            &[
                "RET-2026-000007",
                "K-1048",
                "Pull bleu",
                "Taille trop grande",
                "lundi 19 octobre 2026 à 17:26 (UTC+02:00)",
            ],
        ),
    ];
    for (template, subject, values) in cases {
        let ctx = synthetic_context(template, &settings);
        assert_eq!(subject_of(template, &ctx), subject);
        let text = templates
            .render(template, MailTemplateVariant::Text, &ctx)
            .expect("text");
        let html = unescape_html(
            &templates
                .render(template, MailTemplateVariant::Html, &ctx)
                .expect("html"),
        );
        for value in values {
            assert!(
                text.contains(value),
                "{template:?} text misses {value}: {text}"
            );
            assert!(html.contains(value), "{template:?} html misses {value}");
        }
        assert!(
            text.contains("Kopang — https://boutique.kopang.example"),
            "{template:?} footer"
        );
        assert!(!html.contains("<img") && !html.contains("<script"));
        // A link never leaves the trusted origin.
        for href in html.split("href=\"").skip(1) {
            assert!(
                href.starts_with("https://boutique.kopang.example") || href.starts_with("mailto:"),
                "{template:?}: {href}"
            );
        }
    }
}

#[path = "withdrawal_acceptance/mod.rs"]
mod withdrawal_acceptance;

#[path = "privacy_acceptance/mod.rs"]
mod privacy_acceptance;

#[path = "kulamail_acceptance/mod.rs"]
mod kulamail_acceptance;
