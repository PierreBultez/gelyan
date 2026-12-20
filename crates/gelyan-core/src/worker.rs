//! PostgreSQL 18 `SKIP LOCKED` asynchronous worker consuming `async_jobs`,
//! with exponential backoff, dead-letter handling (`status = 'dead'`),
//! [`OrderEventSubscriber`] dispatch, and periodic unpaid-order expiration sweep.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use gelyan_ext::{GelyanRegistry, MediaStorage, OrderEvent, OrderEventKind, OrderEventSubscriber};
use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;
use tokio::sync::watch;
use uuid::Uuid;

use crate::attributes::JOB_TYPE_SEARCH_SYNC_SETTINGS;
use crate::media::{JOB_TYPE_MEDIA_CLEANUP, MediaCleanupJobHandler};
use crate::orders::{ExpireOrderOutcome, expire_unpaid_order};
use crate::pricing::{JOB_TYPE_SEARCH_DELETE_PRODUCT, JOB_TYPE_SEARCH_UPSERT_PRODUCT};
use crate::search::SearchAsyncJobHandler;

/// Canonical job type for a queued unpaid-order expiration sweep.
pub const JOB_TYPE_EXPIRE_UNPAID_SWEEP: &str = "orders.expire_unpaid_sweep";

/// Claimed row from `async_jobs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimedAsyncJob {
    pub id: Uuid,
    pub queue: String,
    pub job_type: String,
    pub payload: serde_json::Value,
    pub attempts: i32,
    pub max_attempts: i32,
    /// Lease token: the `locked_at` this claim wrote. `complete_job` / `fail_job` only apply
    /// while the row still carries it, so a worker whose job was reclaimed after
    /// `visibility_timeout` can never overwrite the new owner's outcome.
    pub locked_at: OffsetDateTime,
}

/// Outcome of processing a single job claim tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerStepOutcome {
    Idle,
    Completed {
        job_id: Uuid,
        job_type: String,
    },
    Retried {
        job_id: Uuid,
        job_type: String,
        attempts: i32,
        backoff_seconds: i64,
    },
    DeadLettered {
        job_id: Uuid,
        job_type: String,
        attempts: i32,
    },
    /// The job ran past `visibility_timeout` and was reclaimed by another worker; this worker's
    /// outcome was discarded (the new owner decides completion or retry).
    LeaseLost {
        job_id: Uuid,
        job_type: String,
    },
    /// The job failed and could not be rescheduled because an equivalent job is already pending
    /// (a deduplicated job type such as `search.reindex_store`): it was closed as `dead` with a
    /// `superseded` error, and the pending job does the work.
    Superseded {
        job_id: Uuid,
        job_type: String,
        attempts: i32,
    },
}

/// Summary of one periodic unpaid-order expiration sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExpireSweepReport {
    pub scanned: usize,
    pub expired: usize,
    pub already_handled: usize,
    /// Orders whose expiration failed (logged and skipped; retried on the next sweep).
    pub failed: usize,
}

/// Extensible job handler trait for custom `async_jobs.job_type` workers.
#[async_trait]
pub trait AsyncJobHandler: Send + Sync {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError>;
}

/// Runtime tuning for [`AsyncWorker`].
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub queue: String,
    pub poll_interval: StdDuration,
    pub expiry_sweep_interval: StdDuration,
    pub expiry_batch_size: i64,
    pub base_backoff_seconds: i64,
    pub max_backoff_seconds: i64,
    /// Jobs left in `processing` longer than this (worker crash / kill) are reclaimed.
    pub visibility_timeout: StdDuration,
    /// Retention of `completed` jobs and expired/revoked `sessions` before purge.
    pub housekeeping_retention: StdDuration,
    /// P1.3c restricted archive and due-record disposal.
    pub privacy_disposal: crate::privacy::disposal::DisposalConfig,
    /// Run the periodic maintenance loop (expiry sweep, housekeeping, privacy disposal). Only
    /// the main worker does; a worker dedicated to another queue (P1.4d `catalog_import`)
    /// runs its jobs only.
    pub run_maintenance: bool,
    /// Build sitemap files from the worker (disabled in demo mode, which serves no sitemap).
    pub sitemap_builds: bool,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            queue: "default".to_owned(),
            poll_interval: StdDuration::from_secs(1),
            expiry_sweep_interval: StdDuration::from_secs(60),
            expiry_batch_size: 100,
            // 30 s, 60 s, 120 s, 240 s… so transient outages (SMTP, search) survive several minutes.
            base_backoff_seconds: 30,
            max_backoff_seconds: 3_600,
            visibility_timeout: StdDuration::from_secs(300),
            housekeeping_retention: StdDuration::from_secs(7 * 86_400),
            privacy_disposal: crate::privacy::disposal::DisposalConfig::default(),
            run_maintenance: true,
            sitemap_builds: true,
        }
    }
}

/// Compute deterministic capped exponential backoff in seconds:
/// `base * 2^(attempts - 1)`, clamped to `[0, max_backoff_seconds]`.
#[must_use]
pub fn compute_backoff_seconds(attempts: i32, base_seconds: i64, max_seconds: i64) -> i64 {
    if base_seconds <= 0 || max_seconds <= 0 {
        return 0;
    }
    let exp = u32::try_from(attempts.saturating_sub(1))
        .unwrap_or(0)
        .min(20);
    let factor = 1_i64.checked_shl(exp).unwrap_or(i64::MAX);
    base_seconds.saturating_mul(factor).min(max_seconds).max(0)
}

/// Enqueue a new job into `async_jobs`.
pub async fn enqueue_async_job(
    pool: &PgPool,
    queue: &str,
    job_type: &str,
    payload: &serde_json::Value,
    max_attempts: i32,
) -> Result<Uuid, GelyanError> {
    let clamped_max = max_attempts.max(1);
    let id: Uuid = sqlx::query_scalar!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        VALUES ($1, $2, $3, $4)
        RETURNING id
        "#,
        queue,
        job_type,
        payload,
        clamped_max,
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    Ok(id)
}

/// [`enqueue_async_job`] on the caller's connection, so the job becomes visible only when the
/// caller's transaction commits (P1.4d import status change + job in one transaction).
pub async fn enqueue_async_job_on(
    conn: &mut sqlx::PgConnection,
    queue: &str,
    job_type: &str,
    payload: &serde_json::Value,
    max_attempts: i32,
) -> Result<Uuid, GelyanError> {
    let clamped_max = max_attempts.max(1);
    sqlx::query_scalar!(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        VALUES ($1, $2, $3, $4)
        RETURNING id
        "#,
        queue,
        job_type,
        payload,
        clamped_max,
    )
    .fetch_one(conn)
    .await
    .map_err(db_err)
}

/// Keep a long job's claim: it cannot be reclaimed before `now() + extension`, even past the
/// visibility timeout. `false` when this claim no longer owns the job.
pub async fn extend_job_lease(
    pool: &PgPool,
    job: &ClaimedAsyncJob,
    extension: StdDuration,
) -> Result<bool, GelyanError> {
    let secs = i64::try_from(extension.as_secs()).unwrap_or(i64::MAX);
    let updated = sqlx::query!(
        r#"
        UPDATE async_jobs
        SET lease_extended_until = now() + ($3::bigint * interval '1 second')
        WHERE id = $1 AND locked_at = $2 AND status = 'processing'
        "#,
        job.id,
        job.locked_at,
        secs,
    )
    .execute(pool)
    .await
    .map_err(|e| GelyanError::Internal {
        message: format!("database error: {e}"),
    })?;
    Ok(updated.rows_affected() == 1)
}

/// The lease extension a long job wrote on its row, while this claim still owns it.
async fn read_lease_extension(
    pool: &PgPool,
    job: &ClaimedAsyncJob,
) -> Result<Option<OffsetDateTime>, GelyanError> {
    let until = sqlx::query_scalar!(
        r#"
        SELECT lease_extended_until AS "until: OffsetDateTime"
        FROM async_jobs
        WHERE id = $1 AND locked_at = $2 AND status = 'processing'
        "#,
        job.id,
        job.locked_at,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(until.flatten())
}

/// How often the worker re-reads a running job's lease extension for the dashboard heartbeat.
const LEASE_EXTENSION_POLL: StdDuration = StdDuration::from_secs(30);

/// Atomically claim the next ready job on `queue` using PostgreSQL `FOR UPDATE SKIP LOCKED`.
///
/// Guarantees that concurrent workers NEVER process the same job simultaneously. Jobs stuck in
/// `processing` for longer than `visibility_timeout` (worker crashed or was killed mid-job) are
/// reclaimed (unless a long job extended its lease, see [`extend_job_lease`]), giving
/// at-least-once delivery instead of silently losing outbox events.
pub async fn claim_next_job(
    pool: &PgPool,
    queue: &str,
    visibility_timeout: StdDuration,
) -> Result<Option<ClaimedAsyncJob>, GelyanError> {
    let visibility_secs = i64::try_from(visibility_timeout.as_secs())
        .unwrap_or(i64::MAX)
        .max(1);
    let row = sqlx::query!(
        r#"
        WITH next_job AS (
            SELECT id
            FROM async_jobs
            WHERE queue = $1
              AND (
                  (status = 'pending' AND run_at <= now())
                  OR (status = 'processing'
                      AND locked_at < now() - ($2::bigint * interval '1 second')
                      AND (lease_extended_until IS NULL OR lease_extended_until < now()))
              )
            ORDER BY priority DESC, run_at ASC, id ASC
            FOR UPDATE SKIP LOCKED
            LIMIT 1
        )
        UPDATE async_jobs j
        SET status = 'processing',
            attempts = j.attempts + 1,
            locked_at = now(),
            lease_extended_until = NULL
        FROM next_job
        WHERE j.id = next_job.id
        RETURNING j.id, j.queue, j.job_type, j.payload, j.attempts, j.max_attempts,
                  j.locked_at AS "locked_at!"
        "#,
        queue,
        visibility_secs,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|r| ClaimedAsyncJob {
        id: r.id,
        queue: r.queue,
        job_type: r.job_type,
        payload: r.payload,
        attempts: r.attempts,
        max_attempts: r.max_attempts,
        locked_at: r.locked_at,
    }))
}

/// Mark a claimed job completed cleanly.
///
/// Returns `false` (and changes nothing) when the lease was lost: the job was reclaimed by
/// another worker after `visibility_timeout`, so this claim no longer owns it.
pub async fn complete_job(pool: &PgPool, job: &ClaimedAsyncJob) -> Result<bool, GelyanError> {
    let updated = sqlx::query!(
        r#"
        UPDATE async_jobs
        SET status = 'completed',
            locked_at = NULL,
            completed_at = clock_timestamp(),
            last_error = NULL
        WHERE id = $1
          AND status = 'processing'
          AND locked_at = $2
        "#,
        job.id,
        job.locked_at,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    Ok(updated.rows_affected() == 1)
}

fn lease_lost(job: &ClaimedAsyncJob) -> WorkerStepOutcome {
    tracing::warn!(
        job_id = %job.id,
        job_type = %job.job_type,
        attempts = job.attempts,
        "async_jobs lease lost (job reclaimed after visibility timeout); outcome discarded"
    );
    WorkerStepOutcome::LeaseLost {
        job_id: job.id,
        job_type: job.job_type.clone(),
    }
}

/// Record a job failure: either reschedule with exponential backoff or move to dead-letter (`status = 'dead'`)
/// once `attempts >= max_attempts`, always preserving `last_error`.
pub async fn fail_job(
    pool: &PgPool,
    job: &ClaimedAsyncJob,
    error_message: &str,
    base_backoff_seconds: i64,
    max_backoff_seconds: i64,
) -> Result<WorkerStepOutcome, GelyanError> {
    let truncated_error: String = error_message.chars().take(4_000).collect();

    if job.attempts >= job.max_attempts {
        let updated = sqlx::query!(
            r#"
            UPDATE async_jobs
            SET status = 'dead',
                locked_at = NULL,
                completed_at = clock_timestamp(),
                last_error = $2
            WHERE id = $1
              AND status = 'processing'
              AND locked_at = $3
            "#,
            job.id,
            truncated_error.as_str(),
            job.locked_at,
        )
        .execute(pool)
        .await
        .map_err(db_err)?;
        if updated.rows_affected() == 0 {
            return Ok(lease_lost(job));
        }

        tracing::error!(
            job_id = %job.id,
            job_type = %job.job_type,
            attempts = job.attempts,
            max_attempts = job.max_attempts,
            error = %truncated_error,
            "async_jobs item exhausted retries and moved to dead letter"
        );

        return Ok(WorkerStepOutcome::DeadLettered {
            job_id: job.id,
            job_type: job.job_type.clone(),
            attempts: job.attempts,
        });
    }

    let backoff_seconds =
        compute_backoff_seconds(job.attempts, base_backoff_seconds, max_backoff_seconds);

    let rescheduled = sqlx::query!(
        r#"
        UPDATE async_jobs
        SET status = 'pending',
            locked_at = NULL,
            last_error = $2,
            run_at = GREATEST(run_at, now() + ($3::bigint * interval '1 second'))
        WHERE id = $1
          AND status = 'processing'
          AND locked_at = $4
        "#,
        job.id,
        truncated_error.as_str(),
        backoff_seconds,
        job.locked_at,
    )
    .execute(pool)
    .await;
    let updated = match rescheduled {
        Ok(updated) => updated,
        // A deduplicated job type (partial unique index on its pending rows) already has a
        // pending twin: that twin will do the work, so close this one instead of failing the
        // whole worker tick and leaving the row `processing` until its lease expires.
        Err(sqlx::Error::Database(info)) if info.code().as_deref() == Some("23505") => {
            return supersede_job(pool, job, &truncated_error).await;
        }
        Err(err) => return Err(db_err(err)),
    };
    if updated.rows_affected() == 0 {
        return Ok(lease_lost(job));
    }

    tracing::warn!(
        job_id = %job.id,
        job_type = %job.job_type,
        attempts = job.attempts,
        max_attempts = job.max_attempts,
        backoff_seconds,
        error = %truncated_error,
        "async_jobs item failed; rescheduled with exponential backoff"
    );

    Ok(WorkerStepOutcome::Retried {
        job_id: job.id,
        job_type: job.job_type.clone(),
        attempts: job.attempts,
        backoff_seconds,
    })
}

async fn supersede_job(
    pool: &PgPool,
    job: &ClaimedAsyncJob,
    error: &str,
) -> Result<WorkerStepOutcome, GelyanError> {
    let message: String = format!("superseded by a pending job of the same kind: {error}")
        .chars()
        .take(4_000)
        .collect();
    let updated = sqlx::query!(
        r#"
        UPDATE async_jobs
        SET status = 'dead',
            locked_at = NULL,
            last_error = $2
        WHERE id = $1
          AND status = 'processing'
          AND locked_at = $3
        "#,
        job.id,
        message.as_str(),
        job.locked_at,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    if updated.rows_affected() == 0 {
        return Ok(lease_lost(job));
    }
    tracing::warn!(
        job_id = %job.id,
        job_type = %job.job_type,
        attempts = job.attempts,
        error = %error,
        "async_jobs item failed while an equivalent job is pending; closed as superseded"
    );
    Ok(WorkerStepOutcome::Superseded {
        job_id: job.id,
        job_type: job.job_type.clone(),
        attempts: job.attempts,
    })
}

/// Periodic unpaid-order expiration sweep querying `idx_orders_unpaid_expiry` and executing
/// the atomic conditional [`expire_unpaid_order`] gate on every due order.
pub async fn sweep_expired_unpaid_orders(
    pool: &PgPool,
    batch_size: i64,
) -> Result<ExpireSweepReport, GelyanError> {
    let limit = batch_size.clamp(1, 1_000);
    let mut candidate_ids: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        SELECT id
        FROM orders
        WHERE order_status = 'pending'
          AND payment_status IN ('unpaid', 'pending', 'failed')
          AND expires_at IS NOT NULL
          AND expires_at <= now()
        ORDER BY expires_at ASC, id ASC
        LIMIT $1
        "#,
        limit,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let remaining = limit - i64::try_from(candidate_ids.len()).unwrap_or(limit);
    if remaining > 0
        && sqlx::query_scalar::<_, bool>(
            "SELECT has_function_privilege('privacy_archived_orders_to_expire(bigint)', 'EXECUTE')",
        )
        .fetch_one(pool)
        .await
        .map_err(db_err)?
    {
        let archived: Vec<Uuid> =
            sqlx::query_scalar("SELECT privacy_archived_orders_to_expire($1)")
                .bind(remaining)
                .fetch_all(pool)
                .await
                .map_err(db_err)?;
        candidate_ids.extend(archived);
    }

    let mut report = ExpireSweepReport {
        scanned: candidate_ids.len(),
        expired: 0,
        already_handled: 0,
        failed: 0,
    };

    // A single inconsistent order (e.g. reserved_qty manually lowered) must never block the
    // expiration of every other due order: log, count, and continue.
    for order_id in candidate_ids {
        match expire_unpaid_order(pool, order_id).await {
            Ok(ExpireOrderOutcome::Expired) => {
                report.expired += 1;
                tracing::info!(order_id = %order_id, "expired unpaid order and released reserved stock");
            }
            Ok(ExpireOrderOutcome::AlreadyHandled) => {
                report.already_handled += 1;
            }
            Err(err) => {
                report.failed += 1;
                tracing::error!(
                    order_id = %order_id,
                    error = %err,
                    "failed to expire unpaid order; skipping it and continuing the sweep"
                );
            }
        }
    }

    Ok(report)
}

/// Summary of one housekeeping pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HousekeepingReport {
    pub purged_jobs: u64,
    pub purged_sessions: u64,
    pub purged_webhook_events: u64,
    pub purged_login_lockouts: u64,
    pub purged_carts: u64,
    /// P1.3a: recipient copies erased (30 days after acceptance, 90 days otherwise, or at
    /// once when the order is anonymized).
    pub erased_email_recipients: u64,
    /// P1.3a: minimal outbox intents deleted 400 days after their last change.
    pub purged_email_intents: u64,
    /// P1.4a: unverified accounts older than 7 days (none has an order).
    pub purged_unverified_customers: u64,
    /// P1.4a: expired account credentials, and used ones after a day.
    pub purged_customer_tokens: u64,
    /// P1.4a: throttle rows untouched for 24 hours whose block is over.
    pub purged_login_throttles: u64,
    /// P1.4g: contact messages past their store's retention deadline.
    pub purged_contact_messages: u64,
}

/// Purge `completed` jobs, expired/revoked `sessions`, aged `webhook_events` (90-day GDPR
/// retention via `SECURITY DEFINER` `purge_expired_webhook_events`), stale expired
/// `admin_login_lockouts` and aged carts, while keeping `dead` jobs for operator inspection.
///
/// Carts (GDPR Tier 1, review M6) share the same `retention` window (7 days by default):
/// - `converted` / `abandoned` carts once `updated_at` (conversion time) is older than it — until
///   then the kept `guest_token_hash` turns a replayed checkout into `409 cart_already_converted`
///   (afterwards the token is simply unknown: `404`);
/// - `active` carts once `expires_at` is older than it — an expired cart is already unusable
///   (checkout answers `409 cart_expired`, cart reads start a fresh cart), the grace window only
///   keeps that answer stable for a week.
///
/// `cart_items` follow through `ON DELETE CASCADE`; `orders.cart_id` is detached through
/// `ON DELETE SET NULL` (the order keeps its own frozen snapshot).
pub async fn purge_housekeeping(
    pool: &PgPool,
    retention: StdDuration,
) -> Result<HousekeepingReport, GelyanError> {
    let retention_secs = i64::try_from(retention.as_secs())
        .unwrap_or(i64::MAX)
        .max(60);
    let purged_jobs = sqlx::query!(
        r#"
        DELETE FROM async_jobs
        WHERE status = 'completed'
          AND created_at < now() - ($1::bigint * interval '1 second')
        "#,
        retention_secs,
    )
    .execute(pool)
    .await
    .map_err(db_err)?
    .rows_affected();

    let purged_sessions = sqlx::query!(
        r#"
        DELETE FROM sessions
        WHERE (expires_at < now() - ($1::bigint * interval '1 second'))
           OR (revoked_at IS NOT NULL AND revoked_at < now() - ($1::bigint * interval '1 second'))
        "#,
        retention_secs,
    )
    .execute(pool)
    .await
    .map_err(db_err)?
    .rows_affected();

    let purged_webhook_events_i64: i64 =
        sqlx::query_scalar!(r#"SELECT purge_expired_webhook_events(90) AS "purged!""#)
            .fetch_one(pool)
            .await
            .map_err(db_err)?;

    let purged_login_lockouts = sqlx::query!(
        r#"
        DELETE FROM admin_login_lockouts
        WHERE updated_at < now() - ($1::bigint * interval '1 second')
          AND (locked_until IS NULL OR locked_until < now())
        "#,
        retention_secs,
    )
    .execute(pool)
    .await
    .map_err(db_err)?
    .rows_affected();

    let purged_carts = sqlx::query!(
        r#"
        DELETE FROM carts
        WHERE (status IN ('converted', 'abandoned')
               AND updated_at < now() - ($1::bigint * interval '1 second'))
           OR (status = 'active'
               AND expires_at < now() - ($1::bigint * interval '1 second'))
        "#,
        retention_secs,
    )
    .execute(pool)
    .await
    .map_err(db_err)?
    .rows_affected();

    // P1.3a: fixed-window outbox housekeeping (windows are owned by the SQL function, not by
    // the runtime role): recipient copies are erased first, minimal intents much later.
    let (erased_email_recipients, purged_email_intents): (i64, i64) =
        sqlx::query_as("SELECT erased_recipients, purged_intents FROM purge_email_outbox()")
            .fetch_one(pool)
            .await
            .map_err(db_err)?;
    sqlx::query("SELECT purge_kulamail_data()")
        .execute(pool)
        .await
        .map_err(db_err)?;

    // P1.4a account housekeeping (fixed windows from the spec, not the cart retention).
    let crate::accounts::AccountPurge {
        purged_unverified_customers,
        purged_customer_tokens,
        purged_login_throttles,
    } = crate::accounts::purge_account_data(pool, time::OffsetDateTime::now_utc())
        .await
        .map_err(|err| {
            tracing::error!(error = %err, "account housekeeping failed");
            GelyanError::Internal {
                message: "account housekeeping failed".to_owned(),
            }
        })?;

    let purged_contact_messages =
        crate::contact::purge_contact_messages(pool)
            .await
            .map_err(|err| {
                tracing::error!(error = %err, "contact message housekeeping failed");
                GelyanError::Internal {
                    message: "contact message housekeeping failed".to_owned(),
                }
            })?;

    Ok(HousekeepingReport {
        purged_unverified_customers,
        purged_customer_tokens,
        purged_login_throttles,
        purged_contact_messages,
        purged_jobs,
        purged_sessions,
        purged_webhook_events: u64::try_from(purged_webhook_events_i64).unwrap_or(0),
        purged_login_lockouts,
        purged_carts,
        erased_email_recipients: u64::try_from(erased_email_recipients).unwrap_or(0),
        purged_email_intents: u64::try_from(purged_email_intents).unwrap_or(0),
    })
}

/// Last successful worker poll and active lease for the Admin dashboard.
#[derive(Debug, Clone)]
pub struct WorkerHeartbeat {
    enabled: bool,
    started_at: OffsetDateTime,
    stale_after_secs: i64,
    last_unix_secs: Arc<AtomicI64>,
    active_until: Arc<AtomicI64>,
}

impl Default for WorkerHeartbeat {
    fn default() -> Self {
        Self::configured(true, StdDuration::from_secs(1))
    }
}

impl WorkerHeartbeat {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn configured(enabled: bool, poll_interval: StdDuration) -> Self {
        let doubled_interval = i64::try_from(poll_interval.as_secs())
            .unwrap_or(i64::MAX)
            .saturating_mul(2);
        Self {
            enabled,
            started_at: OffsetDateTime::now_utc(),
            stale_after_secs: doubled_interval.max(crate::dashboard::WORKER_STALLED_AFTER_SECS),
            last_unix_secs: Arc::default(),
            active_until: Arc::default(),
        }
    }

    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn starting_at(&self, now: OffsetDateTime) -> bool {
        self.last_at().is_none() && (now - self.started_at).whole_seconds() <= self.stale_after_secs
    }

    pub fn healthy_at(&self, now: OffsetDateTime) -> bool {
        self.active_until.load(Ordering::Relaxed) > now.unix_timestamp()
            || self
                .last_at()
                .is_some_and(|last| (now - last).whole_seconds() <= self.stale_after_secs)
    }

    pub fn beat(&self) {
        self.beat_at(OffsetDateTime::now_utc());
    }

    pub fn beat_at(&self, at: OffsetDateTime) {
        self.last_unix_secs
            .store(at.unix_timestamp(), Ordering::Relaxed);
    }

    pub fn last_at(&self) -> Option<OffsetDateTime> {
        let ts = self.last_unix_secs.load(Ordering::Relaxed);
        (ts > 0)
            .then(|| OffsetDateTime::from_unix_timestamp(ts).ok())
            .flatten()
    }

    /// A running job extended its lease: the worker stays healthy until then.
    fn extend_active_until(&self, until: OffsetDateTime) {
        self.active_until
            .fetch_max(until.unix_timestamp(), Ordering::Relaxed);
    }

    fn set_active_lease(&self, job: &ClaimedAsyncJob, visibility_timeout: StdDuration) {
        let seconds = i64::try_from(visibility_timeout.as_secs()).unwrap_or(i64::MAX);
        self.active_until.store(
            job.locked_at.unix_timestamp().saturating_add(seconds),
            Ordering::Relaxed,
        );
    }
}

/// PostgreSQL `SKIP LOCKED` async job worker with graceful shutdown and periodic unpaid-order expiry.
pub struct AsyncWorker {
    pool: PgPool,
    privacy_pool: Option<PgPool>,
    config: WorkerConfig,
    handlers: HashMap<String, Arc<dyn AsyncJobHandler>>,
    order_subscribers: Vec<Arc<dyn OrderEventSubscriber>>,
    media_storage: Option<Arc<dyn MediaStorage>>,
    heartbeat: Option<WorkerHeartbeat>,
}

impl AsyncWorker {
    /// Construct an [`AsyncWorker`] wired to registered [`OrderEventSubscriber`]s and
    /// optional [`gelyan_ext::SearchEngine`] from [`GelyanRegistry`].
    #[must_use]
    pub fn new(pool: PgPool, config: WorkerConfig, registry: &GelyanRegistry) -> Self {
        let mut handlers: HashMap<String, Arc<dyn AsyncJobHandler>> = HashMap::new();
        handlers.insert(
            crate::promotions::JOB_TYPE_PROMOTIONS_GENERATE_COUPONS.to_owned(),
            Arc::new(crate::promotions::CouponBatchGenerateHandler { pool: pool.clone() }),
        );
        if let Some(engine) = registry.search_engine() {
            let search_handler: Arc<dyn AsyncJobHandler> =
                Arc::new(SearchAsyncJobHandler::new(pool.clone(), engine));
            handlers.insert(
                JOB_TYPE_SEARCH_UPSERT_PRODUCT.to_owned(),
                search_handler.clone(),
            );
            handlers.insert(
                JOB_TYPE_SEARCH_DELETE_PRODUCT.to_owned(),
                search_handler.clone(),
            );
            handlers.insert(
                JOB_TYPE_SEARCH_SYNC_SETTINGS.to_owned(),
                search_handler.clone(),
            );
            handlers.insert(
                crate::search::JOB_TYPE_SEARCH_REINDEX_STORE.to_owned(),
                search_handler,
            );
        }
        let media_storage = registry.media_storage();
        if let Some(storage) = media_storage.clone() {
            use crate::accounting::facturx::{
                FacturxPurgeHandler, JOB_TYPE_ACCOUNTING_PURGE_FACTURX_PDF,
            };
            handlers.insert(
                JOB_TYPE_ACCOUNTING_PURGE_FACTURX_PDF.to_owned(),
                Arc::new(FacturxPurgeHandler {
                    pool: pool.clone(),
                    storage: Arc::clone(&storage),
                }),
            );
            handlers.insert(
                crate::invoicing::JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF.to_owned(),
                Arc::new(crate::accounting::facturx::FacturxRenderHandler::new(
                    pool.clone(),
                    Arc::clone(&storage),
                )),
            );
            handlers.insert(
                JOB_TYPE_MEDIA_CLEANUP.to_owned(),
                Arc::new(MediaCleanupJobHandler {
                    pool: pool.clone(),
                    storage: Arc::clone(&storage),
                }),
            );
            handlers.insert(
                crate::shipment_labels::JOB_TYPE_SHIPPING_CREATE_LABEL.to_owned(),
                Arc::new(crate::shipment_labels::ShipmentLabelJobHandler::new(
                    pool.clone(),
                    crate::shipment_labels::LabelCarriers::from_registry(registry),
                    Arc::clone(&storage),
                )),
            );
            handlers.insert(
                crate::sitemap::JOB_TYPE_CMS_SITEMAP_BUILD.to_owned(),
                Arc::new(crate::sitemap::SitemapJobHandler {
                    pool: pool.clone(),
                    storage,
                    enabled: config.sitemap_builds,
                }),
            );
        }
        Self {
            pool,
            privacy_pool: None,
            config,
            handlers,
            order_subscribers: registry.order_event_subscribers().to_vec(),
            media_storage,
            heartbeat: None,
        }
    }

    /// Enable privacy maintenance with its dedicated database login.
    #[must_use]
    pub fn with_privacy_db(mut self, pool: PgPool) -> Self {
        if let Some(storage) = &self.media_storage {
            self.handlers.insert(
                crate::invoicing::JOB_TYPE_ACCOUNTING_RENDER_FACTURX_PDF.to_owned(),
                Arc::new(crate::accounting::facturx::FacturxRenderHandler::new(
                    pool.clone(),
                    Arc::clone(storage),
                )),
            );
        }
        self.privacy_pool = Some(pool);
        self
    }

    /// Attach a shared [`WorkerHeartbeat`] updated on each poll / maintenance tick.
    #[must_use]
    pub fn with_heartbeat(mut self, heartbeat: WorkerHeartbeat) -> Self {
        self.heartbeat = Some(heartbeat);
        self
    }

    /// Register a custom [`AsyncJobHandler`] for a specific `job_type`.
    #[must_use]
    pub fn with_handler(
        mut self,
        job_type: impl Into<String>,
        handler: Arc<dyn AsyncJobHandler>,
    ) -> Self {
        self.handlers.insert(job_type.into(), handler);
        self
    }

    /// Claim and process at most one ready job on the configured queue.
    pub async fn process_one(&self) -> Result<WorkerStepOutcome, GelyanError> {
        let Some(job) = claim_next_job(
            &self.pool,
            &self.config.queue,
            self.config.visibility_timeout,
        )
        .await?
        else {
            return Ok(WorkerStepOutcome::Idle);
        };

        if let Some(hb) = &self.heartbeat {
            hb.set_active_lease(&job, self.config.visibility_timeout);
        }
        let result = match &self.heartbeat {
            // A long job (store reindex) extends its lease while it runs: follow it, so the
            // dashboard never reports a working worker as stalled.
            Some(hb) => {
                // Polled alongside the job, never instead of it: the job keeps running while the
                // lease is read.
                let follow_lease = async {
                    loop {
                        tokio::time::sleep(LEASE_EXTENSION_POLL).await;
                        if let Ok(Some(until)) = read_lease_extension(&self.pool, &job).await {
                            hb.extend_active_until(until);
                        }
                    }
                };
                tokio::select! {
                    result = self.dispatch(&job) => result,
                    () = follow_lease => Ok(()),
                }
            }
            None => self.dispatch(&job).await,
        };
        match result {
            Ok(()) => {
                if !complete_job(&self.pool, &job).await? {
                    return Ok(lease_lost(&job));
                }
                Ok(WorkerStepOutcome::Completed {
                    job_id: job.id,
                    job_type: job.job_type,
                })
            }
            Err(err) => {
                fail_job(
                    &self.pool,
                    &job,
                    &err.to_string(),
                    self.config.base_backoff_seconds,
                    self.config.max_backoff_seconds,
                )
                .await
            }
        }
    }

    async fn dispatch(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        if let Some(handler) = self.handlers.get(&job.job_type) {
            return handler.handle(job).await;
        }

        if job.job_type == JOB_TYPE_EXPIRE_UNPAID_SWEEP {
            let batch_size = job
                .payload
                .get("batch_size")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(self.config.expiry_batch_size);
            let _ = sweep_expired_unpaid_orders(&self.pool, batch_size).await?;
            return Ok(());
        }

        if let Some(kind) = OrderEventKind::from_job_type(&job.job_type) {
            let order_id = job
                .payload
                .get("order_id")
                .and_then(serde_json::Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| GelyanError::Validation {
                    code: "invalid_job_payload".to_owned(),
                    message: format!("job '{}' missing valid order_id UUID", job.job_type),
                    fields: Default::default(),
                })?;
            let order_number = job
                .payload
                .get("order_number")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();

            let event = OrderEvent {
                kind,
                order_id,
                order_number,
                payload: job.payload.clone(),
            };
            for subscriber in &self.order_subscribers {
                subscriber.on_order_event(&event).await?;
            }
            return Ok(());
        }

        Err(GelyanError::Internal {
            message: format!(
                "no handler registered for async job type '{}'",
                job.job_type
            ),
        })
    }

    /// Run the worker until `shutdown_rx` becomes `true`, finishing any in-flight job cleanly.
    ///
    /// The job loop and the periodic maintenance loop (unpaid-order expiration sweep +
    /// housekeeping) run concurrently, so a continuously busy queue can never starve expirations.
    pub async fn run(self, shutdown_rx: watch::Receiver<bool>) -> Result<(), GelyanError> {
        tracing::info!(
            queue = %self.config.queue,
            poll_ms = self.config.poll_interval.as_millis() as u64,
            expiry_sweep_secs = self.config.expiry_sweep_interval.as_secs(),
            "PostgreSQL SKIP LOCKED async worker started"
        );

        if self.config.run_maintenance {
            tokio::join!(
                self.run_job_loop(shutdown_rx.clone()),
                self.run_maintenance_loop(shutdown_rx)
            );
        } else {
            self.run_job_loop(shutdown_rx).await;
        }
        Ok(())
    }

    async fn run_job_loop(&self, mut shutdown_rx: watch::Receiver<bool>) {
        loop {
            if *shutdown_rx.borrow() {
                tracing::info!("async worker received shutdown signal; exiting cleanly");
                break;
            }

            let outcome = self.process_one().await;
            if let Some(hb) = &self.heartbeat {
                if outcome.is_ok() {
                    hb.beat();
                }
                hb.active_until.store(0, Ordering::Relaxed);
            }

            match outcome {
                Ok(WorkerStepOutcome::Idle) => {
                    tokio::select! {
                        _ = shutdown_rx.wait_for(|v| *v) => break,
                        () = tokio::time::sleep(self.config.poll_interval) => {}
                    }
                }
                Ok(_) => {
                    // Drain queued work immediately; shutdown is re-checked at loop start.
                }
                Err(err) => {
                    tracing::error!(error = %err, "async worker poll error; backing off briefly");
                    tokio::select! {
                        _ = shutdown_rx.wait_for(|v| *v) => break,
                        () = tokio::time::sleep(self.config.poll_interval) => {}
                    }
                }
            }
        }
    }

    /// Run one maintenance pass: expiry sweep, label crash recovery, privacy export expiry,
    /// housekeeping, label retention and the bounded abandoned-label-temp sweep. The loop calls
    /// this on every tick; tests call it directly to exercise the real pass (P14H-008).
    pub async fn run_maintenance_tick(&self, ticks: u64) {
        let expiry_pool = self.privacy_pool.as_ref().unwrap_or(&self.pool);
        match sweep_expired_unpaid_orders(expiry_pool, self.config.expiry_batch_size).await {
            Ok(report) if report.failed > 0 => {
                tracing::warn!(
                    ?report,
                    "unpaid-order expiration sweep completed with failures"
                );
            }
            Ok(_) => {}
            Err(err) => {
                tracing::error!(error = %err, "periodic unpaid-order expiration sweep failed");
            }
        }

        // P1.4h: a label attempt still open after a crash (or a pending request whose job is
        // gone) is recovered on every maintenance tick; no carrier call is ever retried here.
        if let Err(err) = crate::shipment_labels::recover_label_attempts(
            &self.pool,
            time::OffsetDateTime::now_utc(),
        )
        .await
        {
            tracing::error!(error = %err, "shipment label crash recovery failed");
        }

        // Expired privacy exports leave storage on the next tick.
        if let Some(pool) = &self.privacy_pool {
            let mut report = crate::privacy::disposal::DisposalReport::default();
            if let Err(err) = crate::privacy::disposal::expire_exports(
                pool,
                self.media_storage.as_deref(),
                self.config.privacy_disposal.batch_size,
                &mut report,
            )
            .await
            {
                tracing::error!(error = %err, "privacy export expiry failed");
            } else if report.export_delete_failures > 0 {
                tracing::warn!(
                    ?report,
                    "some privacy exports could not be deleted; retry scheduled"
                );
            }
        }

        // Deliveries without a callback are checked with the optional full-access key.
        if self
            .handlers
            .contains_key(crate::mail::kulamail::JOB_TYPE_KULAMAIL_SWEEP)
            && let Err(err) = crate::mail::kulamail::reconcile::schedule_sweep(
                self.privacy_pool.as_ref().unwrap_or(&self.pool),
            )
            .await
        {
            tracing::error!(error = %err, "KulaMail status check could not be scheduled");
        }

        // Housekeeping roughly once an hour (and on the very first tick).
        let ticks_per_hour = (3_600 / self.config.expiry_sweep_interval.as_secs().max(1)).max(1);
        if ticks.is_multiple_of(ticks_per_hour) {
            if let Err(err) = crate::mail::health::alert_receipts(&self.pool).await {
                tracing::error!(error = %err, "withdrawal receipt check failed");
            }
            if let Some(pool) = &self.privacy_pool {
                match crate::privacy::disposal::run_disposal(
                    pool,
                    self.media_storage.as_deref(),
                    self.config.privacy_disposal,
                )
                .await
                {
                    Ok(report) if report.failures > 0 || report.export_delete_failures > 0 => {
                        tracing::warn!(?report, "privacy disposal run completed with failures")
                    }
                    Ok(report) => tracing::info!(?report, "privacy disposal run done"),
                    Err(err) => tracing::error!(error = %err, "privacy disposal run failed"),
                }
            }
            match purge_housekeeping(&self.pool, self.config.housekeeping_retention).await {
                Ok(report) => {
                    tracing::info!(?report, "async_jobs / sessions / carts housekeeping done")
                }
                Err(err) => tracing::error!(error = %err, "housekeeping failed"),
            }
            if let Some(storage) = &self.media_storage {
                match crate::shipment_labels::purge_due_label_files(
                    &self.pool,
                    storage.as_ref(),
                    time::OffsetDateTime::now_utc(),
                )
                .await
                {
                    Ok(report) if report.failures > 0 => {
                        tracing::warn!(
                            ?report,
                            "shipment label file retention completed with failures"
                        )
                    }
                    Ok(report) => tracing::info!(?report, "shipment label file retention done"),
                    Err(err) => {
                        tracing::error!(error = %err, "shipment label file retention failed")
                    }
                }
            }
            if self.config.sitemap_builds
                && let Err(err) = crate::sitemap::schedule_daily_sitemaps(
                    &self.pool,
                    time::OffsetDateTime::now_utc(),
                )
                .await
            {
                tracing::warn!(error = %err, "daily sitemap scheduling failed");
            }
            if let Some(storage) = &self.media_storage {
                match crate::accounting::facturx::sweep_orphaned_facturx_blobs(
                    &self.pool,
                    storage.as_ref(),
                )
                .await
                {
                    Ok(removed) if removed > 0 => {
                        tracing::info!(removed, "swept orphaned Factur-X blobs")
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::error!(error = %err, "orphaned Factur-X blob sweep failed")
                    }
                }
            }
        }
        // P14H-008: the bounded local sweep removes abandoned `.tmp-*` siblings under the
        // private label prefix (older than the safety age), including a late temp write whose
        // attempt key is already closed and whose orphan row was consumed.
        if let Some(storage) = &self.media_storage {
            match storage
                .cleanup_abandoned_label_temps(StdDuration::from_secs(
                    crate::media::LOCAL_LABEL_TEMP_STALE_AFTER_SECS,
                ))
                .await
            {
                Ok(removed) if removed > 0 => {
                    tracing::info!(removed, "swept abandoned label temp files")
                }
                Ok(_) => {}
                Err(err) => tracing::error!(error = %err, "abandoned label temp sweep failed"),
            }
        }
    }

    async fn run_maintenance_loop(&self, mut shutdown_rx: watch::Receiver<bool>) {
        let mut ticker = tokio::time::interval(self.config.expiry_sweep_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut ticks: u64 = 0;

        loop {
            tokio::select! {
                _ = shutdown_rx.wait_for(|v| *v) => break,
                _ = ticker.tick() => {}
            }

            self.run_maintenance_tick(ticks).await;
            ticks = ticks.wrapping_add(1);
        }
    }
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "async_jobs worker database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E4: a lease extension keeps the worker healthy past the visibility timeout.
    #[test]
    fn an_extended_lease_keeps_the_worker_healthy() {
        let hb = WorkerHeartbeat::configured(true, StdDuration::from_secs(1));
        let now = OffsetDateTime::now_utc();
        hb.extend_active_until(now + time::Duration::minutes(10));
        assert!(hb.healthy_at(now + time::Duration::minutes(9)));
        // Never shortened by an older value.
        hb.extend_active_until(now);
        assert!(hb.healthy_at(now + time::Duration::minutes(9)));
        assert!(!hb.healthy_at(now + time::Duration::minutes(11)));
    }

    /// Every `order.*` outbox job type written by the core MUST have a worker route, otherwise it
    /// is retried then dead-lettered on every occurrence (review finding M1).
    #[test]
    fn every_emitted_order_job_type_has_a_worker_route() {
        let sources = [
            include_str!("orders.rs"),
            include_str!("payments.rs"),
            include_str!("cart.rs"),
        ];
        let mut found = Vec::new();
        for src in sources {
            for (idx, _) in src.match_indices("order.") {
                let Some(quote) = src[..idx].chars().last() else {
                    continue;
                };
                if quote != '\'' && quote != '"' {
                    continue;
                }
                let tail = &src[idx..];
                let end = tail
                    .find(|c: char| !(c.is_ascii_lowercase() || c == '_' || c == '.'))
                    .unwrap_or(tail.len());
                if tail[end..].starts_with(quote) {
                    found.push(tail[..end].to_owned());
                }
            }
        }
        assert!(
            found.len() >= 7,
            "scanner found too few job types: {found:?}"
        );
        for job_type in &found {
            assert!(
                OrderEventKind::from_job_type(job_type).is_some(),
                "core emits '{job_type}' but OrderEventKind has no route for it"
            );
        }
    }

    #[test]
    fn exponential_backoff_scales_and_caps() {
        assert_eq!(compute_backoff_seconds(1, 5, 3600), 5);
        assert_eq!(compute_backoff_seconds(2, 5, 3600), 10);
        assert_eq!(compute_backoff_seconds(3, 5, 3600), 20);
        assert_eq!(compute_backoff_seconds(4, 5, 3600), 40);
        assert_eq!(compute_backoff_seconds(12, 5, 3600), 3600);
        assert_eq!(compute_backoff_seconds(1, 0, 3600), 0);
    }
}
