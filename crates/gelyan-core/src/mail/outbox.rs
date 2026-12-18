//! Durable delivery intents (`email_outbox`) and their lease-fenced state transitions.
//!
//! States (`migration 20260101000016`, enforced by CHECK constraints and a transition trigger):
//!
//! ```text
//! pending ──claim──▶ in_progress ──begin attempt──▶ sending ──▶ sent
//!    ▲                  │  │                           │ ├────▶ failed     (established refusal)
//!    │                  │  └──▶ failed / uncertain     │ ├────▶ uncertain  (acceptance unknown)
//!    └──── transient ───┴──────────────────────────────┘ └────▶ pending    (established 4yz, retry)
//! failed / uncertain ──manual retry (fresh budget)──▶ pending
//! ```
//!
//! - `in_progress` means "prepared by a worker, nothing handed over yet": a reclaimed lease
//!   finding it simply resumes. `sending` means "a handoff started": a reclaimed lease finding
//!   it marks the delivery « à vérifier » (`uncertain`) and never resends automatically.
//! - Every write is fenced by the REAL `async_jobs` lease (`status = 'processing'` and the
//!   claim's `locked_at`), re-checked inside the same transaction, and by the intent's
//!   `active_job_id`: only one job can work on an intent, and a delayed worker whose lease
//!   was reclaimed can neither start a handoff nor record an outcome.
//! - The intent holds identifiers only; the recipient address lives in the erasable
//!   `email_outbox_recipients` copy.

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::kulamail::delivery::{DecisionBasis, decide_retry_tx};
use crate::worker::ClaimedAsyncJob;

/// Canonical worker job type carrying ONLY the delivery-intent identifier.
pub const JOB_TYPE_EMAIL_DELIVER: &str = "email.deliver";

/// Version of every MiniJinja template shipped in P1.3a.
pub const EMAIL_TEMPLATE_VERSION: &str = "v1";

/// Real delivery attempts allowed per attempt budget (a manual retry opens a new budget).
pub const EMAIL_MAX_ATTEMPTS: i32 = 6;

/// Claims allowed for one `email.deliver` job (preparation waits such as a PDF still being
/// sealed included). When they run out the intent becomes `failed` (`retries_exhausted`)
/// before the job is completed, so an intent is never left pending without a job.
pub const EMAIL_JOB_MAX_ATTEMPTS: i32 = 20;
const RECEIPT_ATTEMPTS: i32 = 80;
const RECEIPT_JOB_ATTEMPTS: i32 = 100;

/// The transactional message contracts (P1.3a spec §4, P1.3c privacy messages and the P1.4a
/// account messages). `guest_tracking_link` and `password_reset` go live with P1.4a.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailTemplateId {
    OrderConfirmation,
    Invoice,
    ShipmentTracking,
    GuestTrackingLink,
    PasswordReset,
    WithdrawalAcknowledgment,
    /// P1.3c: single-use verification link of a data subject request.
    PrivacyVerification,
    /// P1.3c: the 24-hour download link of a prepared export.
    PrivacyExportReady,
    /// P1.3c: frozen extension notice or final response.
    PrivacyResponse,
    /// P1.4a: address verification link of a new account.
    EmailVerification,
    /// P1.4a: someone tried to register an address that already has an account.
    AccountExists,
    /// P1.4a: confirmation link sent to the new address of an email change.
    EmailChangeVerification,
    /// P1.4a: notice sent to the previous address of an email change.
    EmailChangeNotice,
    /// P1.4a: notice that the password was changed or reset.
    PasswordChanged,
    /// P1.4g: a message sent from the storefront contact form, addressed to the merchant.
    ContactMessage,
}

impl EmailTemplateId {
    pub const ALL: [Self; 15] = [
        Self::OrderConfirmation,
        Self::Invoice,
        Self::ShipmentTracking,
        Self::GuestTrackingLink,
        Self::PasswordReset,
        Self::WithdrawalAcknowledgment,
        Self::PrivacyVerification,
        Self::PrivacyExportReady,
        Self::PrivacyResponse,
        Self::EmailVerification,
        Self::AccountExists,
        Self::EmailChangeVerification,
        Self::EmailChangeNotice,
        Self::PasswordChanged,
        Self::ContactMessage,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OrderConfirmation => "order_confirmation",
            Self::Invoice => "invoice",
            Self::ShipmentTracking => "shipment_tracking",
            Self::GuestTrackingLink => "guest_tracking_link",
            Self::PasswordReset => "password_reset",
            Self::WithdrawalAcknowledgment => "withdrawal_acknowledgment",
            Self::PrivacyVerification => "privacy_verification",
            Self::PrivacyExportReady => "privacy_export_ready",
            Self::PrivacyResponse => "privacy_response",
            Self::EmailVerification => "email_verification",
            Self::AccountExists => "account_exists",
            Self::EmailChangeVerification => "email_change_verification",
            Self::EmailChangeNotice => "email_change_notice",
            Self::PasswordChanged => "password_changed",
            Self::ContactMessage => "contact_message",
        }
    }

    #[must_use]
    pub const fn version(self) -> &'static str {
        EMAIL_TEMPLATE_VERSION
    }

    /// Messages whose usefulness expires quickly run before the others.
    #[must_use]
    pub const fn is_urgent(self) -> bool {
        matches!(
            self,
            Self::WithdrawalAcknowledgment
                | Self::PrivacyVerification
                | Self::PrivacyExportReady
                | Self::GuestTrackingLink
                | Self::PasswordReset
                | Self::EmailVerification
                | Self::EmailChangeVerification
        )
    }

    /// P1.4a account and tracking messages: prepared by `mail::account` (links minted at
    /// dispatch from the account token key) and never stored with their rendered body.
    #[must_use]
    pub const fn is_account(self) -> bool {
        matches!(
            self,
            Self::GuestTrackingLink
                | Self::PasswordReset
                | Self::EmailVerification
                | Self::AccountExists
                | Self::EmailChangeVerification
                | Self::EmailChangeNotice
                | Self::PasswordChanged
        )
    }

    /// Messages that carry a capability link and are never stored with their rendered body.
    #[must_use]
    pub const fn is_privacy(self) -> bool {
        matches!(
            self,
            Self::PrivacyVerification | Self::PrivacyExportReady | Self::PrivacyResponse
        )
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

/// Recipient role recorded with the intent (spec: unique key per event + role + purpose).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipientRole {
    /// The contact address recorded at checkout (`orders.customer_email`).
    OrderContact,
    /// A guest who chose an acknowledgment address (P1.3b).
    DeclaredGuest,
    /// A registered account holder (P1.4 password reset).
    AccountHolder,
    /// The reply address filed on a data subject request (P1.3c).
    PrivacyRequester,
    /// The merchant's configured contact address receiving a contact-form message (P1.4g).
    MerchantContact,
}

impl RecipientRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OrderContact => "order_contact",
            Self::DeclaredGuest => "declared_guest",
            Self::AccountHolder => "account_holder",
            Self::PrivacyRequester => "privacy_requester",
            Self::MerchantContact => "merchant_contact",
        }
    }
}

/// One durable delivery intent, inserted in the business event's transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailIntent {
    pub template: EmailTemplateId,
    pub recipient_role: RecipientRole,
    /// Stored ONLY in the private, erasable `email_outbox_recipients` copy.
    pub recipient_email: String,
    pub legal_entity_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    /// Identifier-only payload, e.g. `{"order_id": …}`.
    pub payload: serde_json::Value,
    /// Business event UUID used to build the unique key and the stable message id.
    pub event_id: Uuid,
    /// Stable logical message id (SMTP Message-ID / provider idempotency key).
    pub message_id: String,
}

impl EmailIntent {
    /// Unique key per (event, recipient role, message purpose).
    #[must_use]
    pub fn idempotency_key(&self) -> String {
        format!(
            "{}:{}:{}",
            self.template.as_str(),
            self.event_id,
            self.recipient_role.as_str()
        )
    }
}

/// Persisted `email_outbox` row (no personal data).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailOutboxRow {
    pub id: Uuid,
    pub message_id: String,
    pub idempotency_key: String,
    pub template_id: String,
    pub template_version: String,
    pub recipient_role: String,
    pub legal_entity_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub payload: serde_json::Value,
    pub status: String,
    pub attempts: i32,
    pub attempt_base: i32,
    pub max_attempts: i32,
    pub run_at: OffsetDateTime,
    pub active_job_id: Option<Uuid>,
    pub locked_job_id: Option<Uuid>,
    pub locked_at: Option<OffsetDateTime>,
    pub last_attempt_at: Option<OffsetDateTime>,
    pub accepted_at: Option<OffsetDateTime>,
    pub transport_code: Option<String>,
    pub relay_id: Option<String>,
    pub accept_relay_change: bool,
    /// An attempt through a relay other than KulaMail may have been accepted. Survives later
    /// failures (maintained by the table's trigger).
    pub outcome_unresolved: bool,
    pub provider_message_id: Option<String>,
    pub failure_category: Option<String>,
    pub failure_code: Option<String>,
    pub smtp_reply_code: Option<i32>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

impl EmailOutboxRow {
    /// Attempts consumed in the current budget.
    #[must_use]
    pub const fn budget_used(&self) -> i32 {
        self.attempts - self.attempt_base
    }

    #[must_use]
    pub fn payload_uuid(&self, key: &str) -> Option<Uuid> {
        self.payload
            .get(key)
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
    }
}

const ROW_COLUMNS: &str = "id, message_id, idempotency_key, template_id, template_version, \
     recipient_role, legal_entity_id, channel_id, store_id, payload, status, attempts, \
     attempt_base, max_attempts, run_at, active_job_id, locked_job_id, locked_at, \
     last_attempt_at, accepted_at, transport_code, relay_id, accept_relay_change, outcome_unresolved, \
     provider_message_id, failure_category, failure_code, smtp_reply_code, created_at, updated_at";

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for EmailOutboxRow {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row;
        Ok(Self {
            id: row.try_get("id")?,
            message_id: row.try_get("message_id")?,
            idempotency_key: row.try_get("idempotency_key")?,
            template_id: row.try_get("template_id")?,
            template_version: row.try_get("template_version")?,
            recipient_role: row.try_get("recipient_role")?,
            legal_entity_id: row.try_get("legal_entity_id")?,
            channel_id: row.try_get("channel_id")?,
            store_id: row.try_get("store_id")?,
            payload: row.try_get("payload")?,
            status: row.try_get("status")?,
            attempts: row.try_get("attempts")?,
            attempt_base: row.try_get("attempt_base")?,
            max_attempts: row.try_get("max_attempts")?,
            run_at: row.try_get("run_at")?,
            active_job_id: row.try_get("active_job_id")?,
            locked_job_id: row.try_get("locked_job_id")?,
            locked_at: row.try_get("locked_at")?,
            last_attempt_at: row.try_get("last_attempt_at")?,
            accepted_at: row.try_get("accepted_at")?,
            transport_code: row.try_get("transport_code")?,
            relay_id: row.try_get("relay_id")?,
            accept_relay_change: row.try_get("accept_relay_change")?,
            outcome_unresolved: row.try_get("outcome_unresolved")?,
            provider_message_id: row.try_get("provider_message_id")?,
            failure_category: row.try_get("failure_category")?,
            failure_code: row.try_get("failure_code")?,
            smtp_reply_code: row.try_get("smtp_reply_code")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

/// Job ids come from PostgreSQL's `uuidv7()` like every other `async_jobs` row: it is monotonic
/// within a session, so a delivery job enqueued after another job of the same transaction (e.g.
/// `order.placed`) is always claimed after it at equal `run_at` (a Rust-side id would order the
/// two by two different clocks).
async fn next_job_id_tx(tx: &mut Transaction<'_, Postgres>) -> Result<Uuid, GelyanError> {
    sqlx::query_scalar("SELECT uuidv7()")
        .fetch_one(&mut **tx)
        .await
        .map_err(db_err)
}

/// Insert a delivery intent, its private recipient copy and its identifier-only worker job in
/// the caller's transaction.
///
/// Returns `Ok(None)` when the unique key already exists (replayed event): no second logical
/// message, no second job.
pub async fn enqueue_email_tx(
    tx: &mut Transaction<'_, Postgres>,
    intent: &EmailIntent,
) -> Result<Option<Uuid>, GelyanError> {
    if let Some(order_id) = intent
        .payload
        .get("order_id")
        .and_then(serde_json::Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        let allowed: bool = sqlx::query_scalar("SELECT privacy_order_mail_allowed($1)")
            .bind(order_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_err)?;
        if !allowed {
            return Ok(None);
        }
    }
    let job_id = next_job_id_tx(tx).await?;
    let id: Option<Uuid> = sqlx::query_scalar(
        r#"
        INSERT INTO email_outbox (
            message_id, idempotency_key, template_id, template_version, recipient_role,
            legal_entity_id, channel_id, store_id, payload, max_attempts, active_job_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        ON CONFLICT (idempotency_key) DO NOTHING
        RETURNING id
        "#,
    )
    .bind(&intent.message_id)
    .bind(intent.idempotency_key())
    .bind(intent.template.as_str())
    .bind(intent.template.version())
    .bind(intent.recipient_role.as_str())
    .bind(intent.legal_entity_id)
    .bind(intent.channel_id)
    .bind(intent.store_id)
    .bind(&intent.payload)
    .bind(
        if intent.template == EmailTemplateId::WithdrawalAcknowledgment {
            RECEIPT_ATTEMPTS
        } else {
            EMAIL_MAX_ATTEMPTS
        },
    )
    .bind(job_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let Some(id) = id else {
        return Ok(None);
    };

    sqlx::query("INSERT INTO email_outbox_recipients (email_id, recipient_email) VALUES ($1, $2)")
        .bind(id)
        .bind(intent.recipient_email.trim())
        .execute(&mut **tx)
        .await
        .map_err(|_| GelyanError::Internal {
            message: "private mail recipient could not be stored".to_owned(),
        })?;

    // The worker job contains identifiers only.
    sqlx::query(
        r#"
        INSERT INTO async_jobs (id, queue, job_type, payload, max_attempts, priority)
        VALUES ($1, 'default', $2, jsonb_build_object('email_id', $3::uuid), $4, $5)
        "#,
    )
    .bind(job_id)
    .bind(JOB_TYPE_EMAIL_DELIVER)
    .bind(id)
    .bind(
        if intent.template == EmailTemplateId::WithdrawalAcknowledgment {
            RECEIPT_JOB_ATTEMPTS
        } else {
            EMAIL_JOB_MAX_ATTEMPTS
        },
    )
    .bind(i16::from(intent.template.is_urgent()))
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    Ok(Some(id))
}

/// Stop a message queued in this transaction before anything leaves. The restored backup cannot
/// tell whether the same document was already mailed: an operator decides in the Admin queue.
pub(crate) async fn hold_restored_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
) -> Result<(), GelyanError> {
    // No worker saw this job yet: it belongs to the same transaction.
    for statement in [
        "UPDATE async_jobs j SET status = 'completed' FROM email_outbox e
         WHERE e.id = $1 AND j.id = e.active_job_id AND j.status = 'pending'",
        "UPDATE email_outbox SET status = 'in_progress', locked_job_id = active_job_id, locked_at = now()
         WHERE id = $1 AND status = 'pending'",
        "UPDATE email_outbox SET status = 'failed', failure_category = 'permanent',
                failure_code = 'restored_from_backup', locked_job_id = NULL, locked_at = NULL,
                active_job_id = NULL
         WHERE id = $1 AND status = 'in_progress'",
    ] {
        sqlx::query(statement)
            .bind(email_id)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
    }
    Ok(())
}

/// Scope + recipient of a delivery intent (business-event context of the enqueue call).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailEventScope {
    pub legal_entity_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub recipient_email: String,
    /// Storefront base URL used to derive the stable message-id host.
    pub origin: String,
}

fn order_contact_intent(
    template: EmailTemplateId,
    slug: &str,
    event_id: Uuid,
    payload: serde_json::Value,
    scope: &MailEventScope,
) -> EmailIntent {
    EmailIntent {
        template,
        recipient_role: RecipientRole::OrderContact,
        recipient_email: scope.recipient_email.clone(),
        legal_entity_id: scope.legal_entity_id,
        channel_id: scope.channel_id,
        store_id: scope.store_id,
        payload,
        event_id,
        message_id: stable_message_id(slug, event_id, &scope.origin),
    }
}

/// Enqueue the order-confirmation intent (called inside `place_order` phase 1).
pub async fn enqueue_order_confirmation_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    scope: &MailEventScope,
) -> Result<Option<Uuid>, GelyanError> {
    let intent = order_contact_intent(
        EmailTemplateId::OrderConfirmation,
        "order-confirmation",
        order_id,
        json!({ "order_id": order_id }),
        scope,
    );
    enqueue_email_tx(tx, &intent).await
}

/// Enqueue the invoice intent (called inside the Factur-X seal transaction).
pub async fn enqueue_invoice_sealed_tx(
    tx: &mut Transaction<'_, Postgres>,
    invoice_id: Uuid,
    order_id: Uuid,
    scope: &MailEventScope,
) -> Result<Option<Uuid>, GelyanError> {
    let intent = order_contact_intent(
        EmailTemplateId::Invoice,
        "invoice",
        invoice_id,
        json!({ "invoice_id": invoice_id, "order_id": order_id }),
        scope,
    );
    enqueue_email_tx(tx, &intent).await
}

/// Enqueue the shipment-dispatch intent (called inside the shipment transaction, only when
/// `shipped_at` is set for the first time: one message per physical shipment dispatched).
pub async fn enqueue_shipment_dispatch_tx(
    tx: &mut Transaction<'_, Postgres>,
    shipment_id: Uuid,
    order_id: Uuid,
    scope: &MailEventScope,
) -> Result<Option<Uuid>, GelyanError> {
    let intent = order_contact_intent(
        EmailTemplateId::ShipmentTracking,
        "shipment-tracking",
        shipment_id,
        json!({ "shipment_id": shipment_id, "order_id": order_id }),
        scope,
    );
    enqueue_email_tx(tx, &intent).await
}

/// Build the stable logical message id: `<template-event@host>`.
#[must_use]
pub fn stable_message_id(template_slug: &str, event_id: Uuid, origin: &str) -> String {
    let host = url::Url::parse(origin.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .map(|h| {
            h.chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
                .collect::<String>()
        })
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "gelyan.local".to_owned());
    format!("<{template_slug}-{event_id}@{host}>")
}

/// Is the claim's `async_jobs` lease still held? (`FOR SHARE`: a concurrent reclaim waits for
/// this transaction, and this transaction sees a completed reclaim.)
pub async fn job_lease_held_tx(
    tx: &mut Transaction<'_, Postgres>,
    job: &ClaimedAsyncJob,
) -> Result<bool, GelyanError> {
    let held: Option<i32> = sqlx::query_scalar(
        r#"SELECT 1 FROM async_jobs
           WHERE id = $1 AND status = 'processing' AND locked_at = $2
           FOR SHARE"#,
    )
    .bind(job.id)
    .bind(job.locked_at)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(held.is_some())
}

/// What the delivery worker must do with a claimed job, decided inside a short transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// Nothing to do (terminal, stale job, or lease no longer held).
    Skip,
    /// A handoff had started under a previous claim and its outcome is unknown (worker crashed
    /// after a possible acceptance): marked « à vérifier » — never auto-resent.
    MarkedUncertain,
    /// Proceed: the row is now `in_progress`, fenced by this job's lease.
    Dispatch(Box<EmailOutboxRow>),
}

/// Load and fence the outbox row for a claimed `email.deliver` job.
pub async fn claim_email_for_job_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
    job: &ClaimedAsyncJob,
) -> Result<ClaimOutcome, GelyanError> {
    if !job_lease_held_tx(tx, job).await? {
        return Ok(ClaimOutcome::Skip);
    }
    let Some(row) = load_row_tx(tx, email_id).await? else {
        return Ok(ClaimOutcome::Skip);
    };
    if row.active_job_id != Some(job.id) {
        // Only the intent's active job may work on it (a retry replaced this one).
        return Ok(ClaimOutcome::Skip);
    }
    match row.status.as_str() {
        "sent" | "failed" | "uncertain" => Ok(ClaimOutcome::Skip),
        // A callback may have settled the interrupted attempt already: nothing is sent again.
        "sending" if super::kulamail::delivery::settle_proved_tx(tx, &row).await? => {
            Ok(ClaimOutcome::Skip)
        }
        "sending" if super::kulamail::delivery::resumable_tx(tx, &row).await? => {
            // Same request, same idempotency key: the provider returns the first message.
            for status in ["pending", "in_progress"] {
                sqlx::query(
                    "UPDATE email_outbox
                     SET status = $2, failure_category = 'uncertain',
                         failure_code = 'worker_interrupted_after_handoff', smtp_reply_code = NULL,
                         locked_job_id = CASE WHEN $2 = 'in_progress' THEN $3 END,
                         locked_at = CASE WHEN $2 = 'in_progress' THEN $4 END
                     WHERE id = $1",
                )
                .bind(row.id)
                .bind(status)
                .bind(job.id)
                .bind(job.locked_at)
                .execute(&mut **tx)
                .await
                .map_err(db_err)?;
            }
            let row = load_row_tx(tx, email_id)
                .await?
                .ok_or_else(|| GelyanError::Internal {
                    message: "a locked email row disappeared".to_owned(),
                })?;
            Ok(ClaimOutcome::Dispatch(Box::new(row)))
        }
        "sending" => {
            sqlx::query(
                r#"
                UPDATE email_outbox
                SET status = 'uncertain',
                    failure_category = 'uncertain',
                    failure_code = 'worker_interrupted_after_handoff',
                    smtp_reply_code = NULL,
                    locked_job_id = NULL,
                    locked_at = NULL
                WHERE id = $1 AND status = 'sending'
                "#,
            )
            .bind(row.id)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
            Ok(ClaimOutcome::MarkedUncertain)
        }
        // `in_progress`: a previous claim prepared the message but never started a handoff
        // (no attempt was counted): this lease resumes it.
        "pending" | "in_progress" => {
            let row: EmailOutboxRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"UPDATE email_outbox
                   SET status = 'in_progress', locked_job_id = $2, locked_at = $3
                   WHERE id = $1 AND status IN ('pending', 'in_progress')
                   RETURNING {ROW_COLUMNS}"#
            )))
            .bind(row.id)
            .bind(job.id)
            .bind(job.locked_at)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_err)?;
            Ok(ClaimOutcome::Dispatch(Box::new(row)))
        }
        other => Err(GelyanError::Internal {
            message: format!("unknown email_outbox status '{other}'"),
        }),
    }
}

pub async fn load_row_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
) -> Result<Option<EmailOutboxRow>, GelyanError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ROW_COLUMNS} FROM email_outbox WHERE id = $1 FOR UPDATE"
    )))
    .bind(email_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)
}

/// Read the private recipient copy (`None` once erased).
pub async fn recipient_of_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
) -> Result<Option<String>, GelyanError> {
    let row: Option<Option<String>> = sqlx::query_scalar(
        "SELECT recipient_email FROM email_outbox_recipients WHERE email_id = $1",
    )
    .bind(email_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(row.flatten())
}

/// Erase the private recipient copy (source anonymized, recipient no longer eligible).
pub async fn erase_recipient_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query(
        r#"UPDATE email_outbox_recipients SET recipient_email = NULL, erased_at = now()
           WHERE email_id = $1 AND recipient_email IS NOT NULL"#,
    )
    .bind(email_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Start ONE real attempt: `in_progress -> sending`, counting it and recording the relay
/// identity BEFORE any I/O. Fenced by the real job lease and the row's lease copy.
pub async fn begin_attempt_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    job: &ClaimedAsyncJob,
    transport_code: &str,
    relay_id: &str,
) -> Result<bool, GelyanError> {
    if !job_lease_held_tx(tx, job).await? {
        return Ok(false);
    }
    let updated = sqlx::query(
        r#"
        UPDATE email_outbox
        SET status = 'sending',
            attempts = attempts + 1,
            last_attempt_at = now(),
            transport_code = $4,
            relay_id = $5,
            accept_relay_change = FALSE
        WHERE id = $1 AND status = 'in_progress' AND locked_job_id = $2 AND locked_at = $3
        "#,
    )
    .bind(row.id)
    .bind(job.id)
    .bind(job.locked_at)
    .bind(transport_code)
    .bind(relay_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(updated.rows_affected() == 1)
}

/// A fixed diagnostic recorded with a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Diagnostic {
    pub category: &'static str,
    pub code: &'static str,
    pub reply_code: Option<u16>,
}

/// Where an attempt or a preparation step left the intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settlement {
    /// Transport acceptance confirmed.
    Sent,
    /// Established, temporary non-acceptance: back to `pending`, next try at `run_at`.
    Retry { backoff_seconds: i64 },
    /// Established, final non-acceptance (or exhausted budget, or blocked eligibility).
    Failed,
    /// The transport may have accepted the message: « à vérifier ».
    Uncertain,
}

/// What the transport told about an accepted message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Acceptance {
    pub provider_message_id: Option<String>,
    /// Date given by the provider. `None` dates the acceptance from its settlement.
    pub at: Option<OffsetDateTime>,
}

/// Record the outcome of the current claim, fenced by the real lease and the row lease copy.
/// `from` is `in_progress` (preparation outcome) or `sending` (handoff outcome).
pub async fn settle_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    job: &ClaimedAsyncJob,
    from: &str,
    settlement: Settlement,
    diagnostic: Option<Diagnostic>,
    accepted: Option<&Acceptance>,
) -> Result<bool, GelyanError> {
    if !job_lease_held_tx(tx, job).await? {
        return Ok(false);
    }
    let (status, backoff) = match settlement {
        Settlement::Sent => ("sent", 0_i64),
        Settlement::Retry { backoff_seconds } => ("pending", backoff_seconds.max(0)),
        Settlement::Failed => ("failed", 0),
        Settlement::Uncertain => ("uncertain", 0),
    };
    let (category, code, reply) = match diagnostic {
        Some(d) if status != "sent" => {
            (Some(d.category), Some(d.code), d.reply_code.map(i32::from))
        }
        _ => (None, None, None),
    };
    let updated = sqlx::query(
        r#"
        UPDATE email_outbox
        SET status = $4,
            accepted_at = CASE WHEN $4 = 'sent' THEN LEAST(COALESCE($11, now()), now()) ELSE NULL END,
            provider_message_id = CASE WHEN $4 = 'sent' THEN $5 ELSE provider_message_id END,
            run_at = CASE WHEN $4 = 'pending' THEN now() + ($6::bigint * interval '1 second') ELSE run_at END,
            failure_category = $7,
            failure_code = $8,
            smtp_reply_code = $9,
            locked_job_id = NULL,
            locked_at = NULL
        WHERE id = $1 AND status = $10 AND locked_job_id = $2 AND locked_at = $3
        "#,
    )
    .bind(row.id)
    .bind(job.id)
    .bind(job.locked_at)
    .bind(status)
    .bind(accepted.and_then(|a| a.provider_message_id.as_deref()))
    .bind(backoff)
    .bind(category)
    .bind(code)
    .bind(reply)
    .bind(from)
    .bind(accepted.and_then(|a| a.at))
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    if let Settlement::Retry { backoff_seconds } = settlement
        && updated.rows_affected() == 1
    {
        // The worker reschedules the job with its own backoff and keeps the later date.
        sqlx::query(
            "UPDATE async_jobs SET run_at = now() + ($2::bigint * interval '1 second') WHERE id = $1",
        )
        .bind(job.id)
        .bind(backoff_seconds.max(0))
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }
    Ok(updated.rows_affected() == 1)
}

/// Safe manual retry: atomically reserve a `failed` / `uncertain` intent for ONE new job.
///
/// Returns the new job id. A concurrent request finds the intent `pending` (or the unique
/// active-job index taken) and gets `409 not_retryable`.
pub async fn reserve_manual_retry_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
    actor_id: Uuid,
    accept_relay_change: bool,
    basis: Option<DecisionBasis>,
) -> Result<Uuid, GelyanError> {
    let Some(row) = load_row_tx(tx, email_id).await? else {
        return Err(GelyanError::NotFound {
            resource: format!("email_outbox {email_id}"),
        });
    };
    match row.status.as_str() {
        "failed" | "uncertain" => {}
        "sent" => {
            return Err(GelyanError::Conflict {
                code: "already_sent".to_owned(),
                message: "this message was accepted by the transport; it cannot be resent"
                    .to_owned(),
            });
        }
        _ => {
            return Err(GelyanError::Conflict {
                code: "not_retryable".to_owned(),
                message: "only a failed or « à vérifier » message without an active delivery can be retried"
                    .to_owned(),
            });
        }
    }
    decide_retry_tx(tx, &row, actor_id, accept_relay_change, basis).await?;
    let job_id = next_job_id_tx(tx).await?;
    let inserted = sqlx::query(
        r#"
        INSERT INTO async_jobs (id, queue, job_type, payload, max_attempts, priority)
        VALUES ($1, 'default', $2, jsonb_build_object('email_id', $3::uuid), $4, $5)
        ON CONFLICT DO NOTHING
        "#,
    )
    .bind(job_id)
    .bind(JOB_TYPE_EMAIL_DELIVER)
    .bind(email_id)
    .bind(
        if row.template_id == EmailTemplateId::WithdrawalAcknowledgment.as_str() {
            RECEIPT_JOB_ATTEMPTS
        } else {
            EMAIL_JOB_MAX_ATTEMPTS
        },
    )
    .bind(i16::from(
        EmailTemplateId::parse(&row.template_id).is_some_and(EmailTemplateId::is_urgent),
    ))
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    if inserted.rows_affected() != 1 {
        return Err(GelyanError::Conflict {
            code: "not_retryable".to_owned(),
            message: "a delivery job is already active for this message".to_owned(),
        });
    }
    sqlx::query(
        r#"
        UPDATE email_outbox
        SET status = 'pending',
            attempt_base = attempts,
            active_job_id = $2,
            run_at = now(),
            accept_relay_change = $3,
            -- The former diagnostic is settled by this decision: it must not raise a new doubt.
            failure_category = NULL,
            failure_code = NULL,
            smtp_reply_code = NULL
        WHERE id = $1 AND status IN ('failed', 'uncertain')
        "#,
    )
    .bind(email_id)
    .bind(job_id)
    .bind(accept_relay_change)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(job_id)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    if let sqlx::Error::Database(db) = &err
        && db.code().as_deref() == Some("23505")
    {
        return GelyanError::Conflict {
            code: "not_retryable".to_owned(),
            message: "a delivery job is already active for this message".to_owned(),
        };
    }
    tracing::error!(error = %err, "email_outbox database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_id_uses_the_parsed_origin_host() {
        let id = Uuid::nil();
        assert_eq!(
            stable_message_id("invoice", id, "https://shop.example:8443/x"),
            format!("<invoice-{id}@shop.example>")
        );
        assert_eq!(
            stable_message_id("invoice", id, "not a url"),
            format!("<invoice-{id}@gelyan.local>")
        );
    }
}
