//! Operator indicator for transactional mail delivery (spec §4: « A production transport
//! outage raises an alert while intake continues »).
//!
//! Orders keep being accepted during an outage (intents accumulate durably); this indicator
//! turns persistent failures and queue age into an observable state for the Admin banner,
//! the `/api/admin/v1/mail/health` endpoint and the `gelyan::alert` log target.

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;

/// Due deliveries older than this make the queue `degraded`.
pub const DEGRADED_QUEUE_AGE_SECONDS: i64 = 5 * 60;
/// Due deliveries older than this, or this many transport failures within the last hour,
/// make the queue an `outage`.
pub const OUTAGE_QUEUE_AGE_SECONDS: i64 = 15 * 60;
pub const OUTAGE_RECENT_TRANSPORT_FAILURES: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailHealthStatus {
    Ok,
    Degraded,
    Outage,
}

impl MailHealthStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Degraded => "degraded",
            Self::Outage => "outage",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailHealth {
    pub status: MailHealthStatus,
    /// Same scale for the sending itself: one refused message asks for a decision, it does not
    /// slow the others down.
    pub sending: MailHealthStatus,
    /// Deliveries in `failed` waiting for an operator decision.
    pub failed_count: i64,
    /// Deliveries « à vérifier » waiting for an operator decision.
    pub uncertain_count: i64,
    /// Deliveries due for sending (pending/in progress/sending with `run_at` in the past).
    pub due_count: i64,
    pub outstanding_receipts: i64,
    pub oldest_receipt_seconds: Option<i64>,
    /// Age of the oldest due delivery.
    pub oldest_due_seconds: Option<i64>,
    /// Transport-level failures (connection, TLS, authentication, relay refusals, unknown
    /// outcomes) recorded during the last hour.
    pub recent_transport_failures: i64,
    /// Messages accepted by the provider, then refused, blocked or reported as unwanted.
    pub rejected_count: i64,
    /// Withdrawal receipts accepted by the provider more than an hour ago without an outcome.
    pub unconfirmed_receipts: i64,
    pub checked_at: OffsetDateTime,
}

/// Compute the delivery health from the queue (one snapshot).
pub async fn mail_delivery_health(pool: &PgPool) -> Result<MailHealth, GelyanError> {
    type HealthRow = (
        i64,
        i64,
        i64,
        Option<i64>,
        i64,
        OffsetDateTime,
        i64,
        Option<i64>,
        i64,
        i64,
        Option<i64>,
    );
    let row: HealthRow = sqlx::query_as(
        r#"
        SELECT
            COUNT(*) FILTER (WHERE status = 'failed' AND needs_attention),
            COUNT(*) FILTER (WHERE status = 'uncertain' AND needs_attention),
            COUNT(*) FILTER (WHERE status IN ('pending', 'in_progress', 'sending') AND run_at <= now()),
            (EXTRACT(EPOCH FROM now() - MIN(run_at) FILTER (
                WHERE status IN ('pending', 'in_progress', 'sending') AND run_at <= now())))::bigint,
            COUNT(*) FILTER (
                WHERE updated_at > now() - interval '1 hour'
                  AND failure_code IS NOT NULL
                  AND (failure_code LIKE 'smtp\_%'
                       OR (failure_code LIKE 'kulamail\_%'
                           AND failure_code NOT IN ('kulamail_suppressed', 'kulamail_invalid_recipient'))
                       OR failure_code IN (
                        'config_invalid', 'config_unavailable', 'transport_unavailable',
                        'send_deadline_exceeded', 'retries_exhausted',
                        'worker_interrupted_after_handoff'))),
            now(),
            COUNT(*) FILTER (WHERE template_id='withdrawal_acknowledgment' AND status IN ('pending','in_progress','sending','failed','uncertain')
                AND NOT closed AND NOT handed_over),
            EXTRACT(EPOCH FROM now() - MIN(created_at) FILTER (WHERE template_id='withdrawal_acknowledgment'
                AND status IN ('pending','in_progress','sending','failed','uncertain')
                AND NOT closed AND NOT handed_over))::bigint,
            COUNT(*) FILTER (WHERE status = 'sent' AND needs_attention AND NOT unconfirmed),
            COUNT(*) FILTER (WHERE unconfirmed AND needs_attention),
            EXTRACT(EPOCH FROM now() - MIN(created_at) FILTER (WHERE template_id='withdrawal_acknowledgment'
                AND status IN ('pending','in_progress','sending') AND NOT closed AND NOT handed_over))::bigint
        FROM email_outbox JOIN mail_delivery_states ON email_id = id
        "#,
    )
    .fetch_one(pool)
    .await
    .map_err(|err| {
        tracing::error!(error = %err, "mail health database error");
        GelyanError::Internal {
            message: format!("database error: {err}"),
        }
    })?;
    let (
        failed_count,
        uncertain_count,
        due_count,
        oldest_due_seconds,
        recent,
        checked_at,
        outstanding_receipts,
        oldest_receipt_seconds,
        rejected_count,
        unconfirmed_receipts,
        queued_receipt_seconds,
    ) = row;
    let age = oldest_due_seconds.max(queued_receipt_seconds);
    let sending = classify(0, age, recent);
    let status = classify(
        failed_count + uncertain_count + rejected_count + unconfirmed_receipts,
        age,
        recent,
    );
    Ok(MailHealth {
        status,
        sending,
        failed_count,
        uncertain_count,
        due_count,
        oldest_due_seconds,
        outstanding_receipts,
        oldest_receipt_seconds,
        recent_transport_failures: recent,
        rejected_count,
        unconfirmed_receipts,
        checked_at,
    })
}

/// Remind the operator of withdrawal receipts without a proved outcome: refused, blocked,
/// uncertain, queued for more than 15 minutes, or accepted by the provider more than an hour ago
/// and silent since. Returns their
/// number. The log carries counts only.
pub async fn alert_receipts(pool: &PgPool) -> Result<i64, GelyanError> {
    let (count, oldest_seconds): (i64, Option<i64>) = sqlx::query_as(
        "SELECT COUNT(*), EXTRACT(EPOCH FROM now() - MIN(e.created_at))::bigint
         FROM email_outbox e JOIN mail_delivery_states s ON s.email_id = e.id
         WHERE e.template_id = 'withdrawal_acknowledgment' AND s.needs_attention",
    )
    .fetch_one(pool)
    .await
    .map_err(|err| GelyanError::Internal {
        message: format!("database error: {err}"),
    })?;
    if count > 0 {
        tracing::error!(target: "gelyan::alert", count, oldest_seconds,
            "priority withdrawal receipts need operator attention");
    }
    Ok(count)
}

/// Pure classification (unit-tested).
#[must_use]
pub fn classify(
    needs_decision: i64,
    oldest_due_seconds: Option<i64>,
    recent_transport_failures: i64,
) -> MailHealthStatus {
    let age = oldest_due_seconds.unwrap_or(0);
    if age >= OUTAGE_QUEUE_AGE_SECONDS
        || recent_transport_failures >= OUTAGE_RECENT_TRANSPORT_FAILURES
    {
        MailHealthStatus::Outage
    } else if needs_decision > 0
        || age >= DEGRADED_QUEUE_AGE_SECONDS
        || recent_transport_failures > 0
    {
        MailHealthStatus::Degraded
    } else {
        MailHealthStatus::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification_thresholds() {
        assert_eq!(classify(0, None, 0), MailHealthStatus::Ok);
        assert_eq!(classify(0, Some(60), 0), MailHealthStatus::Ok);
        assert_eq!(classify(1, None, 0), MailHealthStatus::Degraded);
        assert_eq!(classify(0, Some(301), 0), MailHealthStatus::Degraded);
        assert_eq!(classify(0, None, 1), MailHealthStatus::Degraded);
        assert_eq!(classify(0, Some(901), 0), MailHealthStatus::Outage);
        assert_eq!(classify(0, None, 3), MailHealthStatus::Outage);
    }
}
