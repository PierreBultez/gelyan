//! Durable delivery intents (`email_outbox`) and their lease-fenced state transitions.
//!
//! Invariants (migration `20260101000016` + `crates/gelyan-core/tests/p1_3a_transactional_emails.rs`):
//! - `idempotency_key` is UNIQUE per (event, recipient role, purpose): replaying a committed
//!   event inserts nothing (`ON CONFLICT DO NOTHING`) and enqueues no second job;
//! - the intent is written in the same transaction as the business event, so a rollback
//!   leaves no trace;
//! - every state write is fenced by `(locked_job_id, locked_at)` — the `async_jobs` lease —
//!   so a worker whose job was reclaimed after the visibility timeout cannot overwrite the
//!   new owner;
//! - a row found `in_progress` when a (re)claimed job arrives means a previous attempt may
//!   have been accepted by the transport: it becomes `uncertain` (« à vérifier »), never an
//!   automatic resend.

use gelyan_types::{GelyanError, Scope};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::worker::ClaimedAsyncJob;

/// Canonical worker job type carrying ONLY the delivery-intent identifier.
pub const JOB_TYPE_EMAIL_DELIVER: &str = "email.deliver";

/// Version of every MiniJinja template shipped in P1.3a.
pub const EMAIL_TEMPLATE_VERSION: &str = "v1";

/// The six transactional message contracts (spec §4). `withdrawal_acknowledgment` is rendered
/// and tested now; its live trigger lands with P1.3b. `guest_tracking_link` and
/// `password_reset` are rendered and tested with the capture transport; live sending waits
/// for the P1.4 destinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailTemplateId {
    OrderConfirmation,
    Invoice,
    ShipmentTracking,
    GuestTrackingLink,
    PasswordReset,
    WithdrawalAcknowledgment,
}

impl EmailTemplateId {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OrderConfirmation => "order_confirmation",
            Self::Invoice => "invoice",
            Self::ShipmentTracking => "shipment_tracking",
            Self::GuestTrackingLink => "guest_tracking_link",
            Self::PasswordReset => "password_reset",
            Self::WithdrawalAcknowledgment => "withdrawal_acknowledgment",
        }
    }

    #[must_use]
    pub const fn version(self) -> &'static str {
        EMAIL_TEMPLATE_VERSION
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "order_confirmation" => Self::OrderConfirmation,
            "invoice" => Self::Invoice,
            "shipment_tracking" => Self::ShipmentTracking,
            "guest_tracking_link" => Self::GuestTrackingLink,
            "password_reset" => Self::PasswordReset,
            "withdrawal_acknowledgment" => Self::WithdrawalAcknowledgment,
            _ => return None,
        })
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
}

impl RecipientRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OrderContact => "order_contact",
            Self::DeclaredGuest => "declared_guest",
            Self::AccountHolder => "account_holder",
        }
    }
}

/// One durable delivery intent, inserted in the business event's transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailIntent {
    pub template: EmailTemplateId,
    pub recipient_role: RecipientRole,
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
    pub max_attempts: i32,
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

/// Persisted `email_outbox` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailOutboxRow {
    pub id: Uuid,
    pub message_id: String,
    pub idempotency_key: String,
    pub template_id: String,
    pub template_version: String,
    pub recipient_role: String,
    pub recipient_email: String,
    pub legal_entity_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub payload: serde_json::Value,
    pub status: String,
    pub attempts: i32,
    pub max_attempts: i32,
    pub run_at: OffsetDateTime,
    pub locked_job_id: Option<Uuid>,
    pub locked_at: Option<OffsetDateTime>,
    pub handed_off_at: Option<OffsetDateTime>,
    pub transport_code: Option<String>,
    pub provider_message_id: Option<String>,
    pub failure_category: Option<String>,
    pub last_error: Option<String>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// Insert a delivery intent + its identifier-only worker job in the caller's transaction.
///
/// Returns `Ok(None)` when the unique key already exists (replayed event): no second logical
/// message, no second job. Returns the new row id otherwise.
pub async fn enqueue_email_tx(
    tx: &mut Transaction<'_, Postgres>,
    intent: &EmailIntent,
) -> Result<Option<Uuid>, GelyanError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        r#"
        INSERT INTO email_outbox (
            message_id, idempotency_key, template_id, template_version,
            recipient_role, recipient_email, legal_entity_id, channel_id, store_id,
            payload, max_attempts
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
    .bind(intent.recipient_email.trim())
    .bind(intent.legal_entity_id)
    .bind(intent.channel_id)
    .bind(intent.store_id)
    .bind(&intent.payload)
    .bind(intent.max_attempts)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;

    let Some(id) = id else {
        return Ok(None);
    };

    // The worker job contains identifiers only.
    sqlx::query(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        VALUES ('default', $1, jsonb_build_object('email_id', $2), $3)
        "#,
    )
    .bind(JOB_TYPE_EMAIL_DELIVER)
    .bind(id)
    .bind(intent.max_attempts)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;

    Ok(Some(id))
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

/// Enqueue the order-confirmation intent (called inside `place_order` phase 1).
pub async fn enqueue_order_confirmation_tx(
    tx: &mut Transaction<'_, Postgres>,
    order_id: Uuid,
    scope: &MailEventScope,
) -> Result<Option<Uuid>, GelyanError> {
    enqueue_email_tx(
        tx,
        &EmailIntent {
            template: EmailTemplateId::OrderConfirmation,
            recipient_role: RecipientRole::OrderContact,
            recipient_email: scope.recipient_email.clone(),
            legal_entity_id: scope.legal_entity_id,
            channel_id: scope.channel_id,
            store_id: scope.store_id,
            payload: json!({ "order_id": order_id }),
            event_id: order_id,
            message_id: stable_message_id("order-confirmation", order_id, &scope.origin),
            max_attempts: 6,
        },
    )
    .await
}

/// Enqueue the invoice intent (called inside the Factur-X seal transaction).
pub async fn enqueue_invoice_sealed_tx(
    tx: &mut Transaction<'_, Postgres>,
    invoice_id: Uuid,
    order_id: Uuid,
    scope: &MailEventScope,
) -> Result<Option<Uuid>, GelyanError> {
    enqueue_email_tx(
        tx,
        &EmailIntent {
            template: EmailTemplateId::Invoice,
            recipient_role: RecipientRole::OrderContact,
            recipient_email: scope.recipient_email.clone(),
            legal_entity_id: scope.legal_entity_id,
            channel_id: scope.channel_id,
            store_id: scope.store_id,
            payload: json!({ "invoice_id": invoice_id, "order_id": order_id }),
            event_id: invoice_id,
            message_id: stable_message_id("invoice", invoice_id, &scope.origin),
            max_attempts: 6,
        },
    )
    .await
}

/// Enqueue the shipment-dispatch intent (called inside the shipment transaction, only when
/// `shipped_at` is set for the first time: one message per physical shipment dispatched).
pub async fn enqueue_shipment_dispatch_tx(
    tx: &mut Transaction<'_, Postgres>,
    shipment_id: Uuid,
    order_id: Uuid,
    scope: &MailEventScope,
) -> Result<Option<Uuid>, GelyanError> {
    enqueue_email_tx(
        tx,
        &EmailIntent {
            template: EmailTemplateId::ShipmentTracking,
            recipient_role: RecipientRole::OrderContact,
            recipient_email: scope.recipient_email.clone(),
            legal_entity_id: scope.legal_entity_id,
            channel_id: scope.channel_id,
            store_id: scope.store_id,
            payload: json!({ "shipment_id": shipment_id, "order_id": order_id }),
            event_id: shipment_id,
            message_id: stable_message_id("shipment-tracking", shipment_id, &scope.origin),
            max_attempts: 6,
        },
    )
    .await
}

/// Build the stable logical message id: `<template-event@host>` (reused verbatim on any
/// redelivery so the transport/provider can deduplicate an uncertain handoff).
#[must_use]
pub fn stable_message_id(template_slug: &str, event_id: Uuid, origin_host: &str) -> String {
    let host = sanitize_host(origin_host);
    format!("<{template_slug}-{event_id}@{host}>")
}

fn sanitize_host(origin_host: &str) -> String {
    let host: String = origin_host
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split(['/', '?', '#', ':'])
        .next()
        .unwrap_or("gelyan.local")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        .collect();
    if host.is_empty() {
        "gelyan.local".to_owned()
    } else {
        host
    }
}

/// What the delivery worker must do with a claimed job, decided inside a short transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// Nothing to do (already terminal, or not a manual retry): the job completes cleanly.
    Skip,
    /// A previous attempt started but its outcome is unknown (worker crashed after a possible
    /// SMTP acceptance): mark « à vérifier » and complete the job — never auto-resend.
    MarkUncertain,
    /// Proceed to dispatch: the row is now `in_progress`, fenced by this job's lease.
    Dispatch(Box<EmailOutboxRow>),
}

/// Load and fence the outbox row for a claimed `email.deliver` job.
///
/// `manual_retry` comes from the Admin safe-retry endpoint: it is the only path that may move
/// a `failed`/`uncertain` row back into `in_progress` (with a fresh bounded attempt budget and
/// the SAME stable `message_id`).
pub async fn claim_email_for_job_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
    job: &ClaimedAsyncJob,
    manual_retry: bool,
) -> Result<ClaimOutcome, GelyanError> {
    let row = load_row_tx(tx, email_id).await?;
    let Some(row) = row else {
        return Ok(ClaimOutcome::Skip);
    };

    match row.status.as_str() {
        "sent" => Ok(ClaimOutcome::Skip),
        "in_progress" => {
            // A previous claim started a send whose outcome is unknown. The reclaiming job
            // holds the (new) async_jobs lease, so it is authoritative: the stale row lease is
            // cleared here, not matched (that is what makes a crash-after-acceptance safe).
            mark_uncertain_on_reclaim_tx(tx, &row).await?;
            Ok(ClaimOutcome::MarkUncertain)
        }
        "failed" | "uncertain" => {
            if !manual_retry {
                return Ok(ClaimOutcome::Skip);
            }
            let row = reset_for_manual_retry_tx(tx, &row, job).await?;
            Ok(ClaimOutcome::Dispatch(Box::new(row)))
        }
        "pending" => {
            let row = mark_in_progress_tx(tx, &row, job).await?;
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
    sqlx::query_as!(
        EmailOutboxRow,
        r#"
        SELECT id, message_id, idempotency_key, template_id, template_version,
               recipient_role, recipient_email, legal_entity_id, channel_id, store_id,
               payload, status, attempts, max_attempts, run_at, locked_job_id, locked_at,
               handed_off_at, transport_code, provider_message_id, failure_category,
               last_error, created_at, updated_at
        FROM email_outbox
        WHERE id = $1
        FOR UPDATE
        "#,
        email_id,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)
}

fn fenced(_row: &EmailOutboxRow, job: &ClaimedAsyncJob) -> (Uuid, OffsetDateTime) {
    (job.id, job.locked_at)
}

async fn mark_in_progress_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    job: &ClaimedAsyncJob,
) -> Result<EmailOutboxRow, GelyanError> {
    let (job_id, locked_at) = fenced(row, job);
    let updated = sqlx::query_as!(
        EmailOutboxRow,
        r#"
        UPDATE email_outbox
        SET status = 'in_progress',
            locked_job_id = $2,
            locked_at = $3,
            updated_at = now()
        WHERE id = $1 AND status = 'pending'
        RETURNING id, message_id, idempotency_key, template_id, template_version,
                  recipient_role, recipient_email, legal_entity_id, channel_id, store_id,
                  payload, status, attempts, max_attempts, run_at, locked_job_id, locked_at,
                  handed_off_at, transport_code, provider_message_id, failure_category,
                  last_error, created_at, updated_at
        "#,
        row.id,
        job_id,
        locked_at,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    updated.ok_or_else(|| GelyanError::Internal {
        message: "email_outbox row changed state concurrently".to_owned(),
    })
}

async fn reset_for_manual_retry_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    job: &ClaimedAsyncJob,
) -> Result<EmailOutboxRow, GelyanError> {
    let (job_id, locked_at) = fenced(row, job);
    let updated = sqlx::query_as!(
        EmailOutboxRow,
        r#"
        UPDATE email_outbox
        SET status = 'in_progress',
            attempts = 0,
            run_at = now(),
            locked_job_id = $2,
            locked_at = $3,
            failure_category = NULL,
            last_error = NULL,
            updated_at = now()
        WHERE id = $1 AND status IN ('failed', 'uncertain')
        RETURNING id, message_id, idempotency_key, template_id, template_version,
                  recipient_role, recipient_email, legal_entity_id, channel_id, store_id,
                  payload, status, attempts, max_attempts, run_at, locked_job_id, locked_at,
                  handed_off_at, transport_code, provider_message_id, failure_category,
                  last_error, created_at, updated_at
        "#,
        row.id,
        job_id,
        locked_at,
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_err)?;
    updated.ok_or_else(|| GelyanError::Internal {
        message: "email_outbox row is not in a retryable state".to_owned(),
    })
}

/// Mark the row « à vérifier » when a reclaimed job finds an in-progress send: the new job
/// lease is authoritative (the old worker is gone), so the stale row lease is cleared.
pub(crate) async fn mark_uncertain_on_reclaim_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
) -> Result<(), GelyanError> {
    sqlx::query(
        r#"
        UPDATE email_outbox
        SET status = 'uncertain',
            failure_category = 'uncertain',
            last_error = 'transport outcome unknown (worker interrupted during handoff)',
            handed_off_at = COALESCE(handed_off_at, now()),
            locked_job_id = NULL,
            locked_at = NULL,
            updated_at = now()
        WHERE id = $1 AND status = 'in_progress'
        "#,
    )
    .bind(row.id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Record a successful handoff (fenced by the job lease).
pub async fn mark_sent_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    job: &ClaimedAsyncJob,
    transport_code: &str,
    provider_message_id: Option<&str>,
) -> Result<bool, GelyanError> {
    let (job_id, locked_at) = fenced(row, job);
    let updated = sqlx::query(
        r#"
        UPDATE email_outbox
        SET status = 'sent',
            handed_off_at = now(),
            transport_code = $2,
            provider_message_id = $3,
            failure_category = NULL,
            last_error = NULL,
            locked_job_id = NULL,
            locked_at = NULL,
            updated_at = now()
        WHERE id = $1 AND status = 'in_progress' AND locked_job_id = $4 AND locked_at = $5
        "#,
    )
    .bind(row.id)
    .bind(transport_code)
    .bind(provider_message_id)
    .bind(job_id)
    .bind(locked_at)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(updated.rows_affected() == 1)
}

/// Record a failure: either back to `pending` with growing backoff, or terminal `failed` once
/// `attempts >= max_attempts`. Returns `true` when the row reached a terminal state.
pub(crate) async fn mark_failure_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    job: &ClaimedAsyncJob,
    category: &str,
    scrubbed_error: &str,
    backoff_seconds: i64,
) -> Result<bool, GelyanError> {
    let (job_id, locked_at) = fenced(row, job);
    let next_attempts = row.attempts.saturating_add(1);
    let terminal = next_attempts >= row.max_attempts;
    let updated = sqlx::query(
        r#"
        UPDATE email_outbox
        SET status = CASE WHEN $6 THEN 'failed' ELSE 'pending' END,
            attempts = $7,
            run_at = CASE WHEN $6 THEN run_at ELSE now() + ($8::bigint * interval '1 second') END,
            failure_category = $2,
            last_error = $3,
            handed_off_at = COALESCE(handed_off_at, now()),
            locked_job_id = NULL,
            locked_at = NULL,
            updated_at = now()
        WHERE id = $1 AND status = 'in_progress' AND locked_job_id = $4 AND locked_at = $5
        "#,
    )
    .bind(row.id)
    .bind(category)
    .bind(scrubbed_error)
    .bind(job_id)
    .bind(locked_at)
    .bind(terminal)
    .bind(next_attempts)
    .bind(backoff_seconds)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(updated.rows_affected() == 1 && terminal)
}

/// Record an uncertain handoff after a dispatched-but-unknown transport outcome (fenced).
pub(crate) async fn mark_uncertain_after_dispatch_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    job: &ClaimedAsyncJob,
    scrubbed_error: &str,
) -> Result<bool, GelyanError> {
    let (job_id, locked_at) = fenced(row, job);
    let updated = sqlx::query(
        r#"
        UPDATE email_outbox
        SET status = 'uncertain',
            failure_category = 'uncertain',
            last_error = $2,
            handed_off_at = now(),
            attempts = attempts + 1,
            locked_job_id = NULL,
            locked_at = NULL,
            updated_at = now()
        WHERE id = $1 AND status = 'in_progress' AND locked_job_id = $3 AND locked_at = $4
        "#,
    )
    .bind(row.id)
    .bind(scrubbed_error)
    .bind(job_id)
    .bind(locked_at)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(updated.rows_affected() == 1)
}

/// Entitlement re-check outcome: whether the message may still be dispatched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entitlement {
    Allowed,
    /// The underlying record became ineligible (anonymized / archived / not sealed): the
    /// intent is blocked, never sent.
    Blocked,
    /// Rendering is pending (e.g. Factur-X PDF not sealed yet): retry later, transient.
    Pending,
}

/// Scope of an outbox row as a [`Scope`] for scoped config resolution.
#[must_use]
pub fn row_scope(row: &EmailOutboxRow) -> Scope {
    Scope::Store(row.store_id)
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "email_outbox database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}
