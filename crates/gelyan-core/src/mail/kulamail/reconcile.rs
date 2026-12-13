//! Status lookups with the optional full-access key.
//!
//! A lookup uses the provider id, or the exact correlation tag on the transactional stream.
//! Zero or several matches leave the case open. Message bodies are never requested.

use gelyan_types::GelyanError;
use time::OffsetDateTime;
use uuid::Uuid;

use super::client::{CORRELATION_TAG, CallError, MessageDetail};
use super::connection::{SecretField, open_secret};
use super::feedback::{
    EventSource, ProviderEvent, RemoteStatus, bounce_reason, link_and_apply_tx, record_event_tx,
};
use super::{KulamailService, conflict, db};

/// Lookups per connection and sweep, far below the provider's published rate.
const BATCH_PER_CONNECTION: i64 = 10;
/// Minimum delay between two manual checks of one message.
const MANUAL_INTERVAL_SECONDS: i64 = 60;
/// The sweep shares the worker with the deliveries, so a slow provider must not hold it.
const SWEEP_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);
/// Pause of a connection whose provider times out or fails.
const OUTAGE_PAUSE_SECONDS: i64 = 300;
/// KulaMail keeps transactional messages for 30 days.
const FOLLOWED_FOR: &str = "30 days";

#[derive(sqlx::FromRow)]
struct Due {
    id: Uuid,
    connection_id: Uuid,
    correlation_id: Uuid,
    provider_message_id: Option<String>,
    full_key: Vec<u8>,
    /// Schedule before this claim, put back when the provider was not consulted.
    #[sqlx(default)]
    was_due_at: Option<OffsetDateTime>,
}

/// Queue one status sweep when a lookup is due and none is already waiting.
pub(crate) async fn schedule_sweep(pool: &sqlx::PgPool) -> Result<(), GelyanError> {
    sqlx::query(
        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
         SELECT 'default', $1, '{}'::jsonb, 1
         WHERE EXISTS (
             SELECT 1 FROM kulamail_deliveries d JOIN kulamail_connections c ON c.id = d.connection_id
             WHERE d.next_check_at <= now() AND c.full_key IS NOT NULL
               AND COALESCE(c.checks_paused_until, '-infinity') <= now())
           AND NOT EXISTS (
             SELECT 1 FROM async_jobs WHERE job_type = $1 AND status IN ('pending', 'processing'))",
    )
    .bind(super::JOB_TYPE_KULAMAIL_SWEEP)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(())
}

/// A new full-access key follows again the messages an unusable key left without outcome.
pub(crate) async fn resume_checks_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    connection_id: Uuid,
) -> Result<(), GelyanError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE kulamail_deliveries SET checks = 0, next_check_at = now()
         WHERE connection_id = $1 AND next_check_at IS NULL AND request_digest IS NOT NULL
           AND NOT abandoned AND (outcome_open OR provider_message_id IS NOT NULL)
           AND kulamail_status_rank(remote_status) < 4
           AND first_attempt_at > now() - interval '{FOLLOWED_FOR}'"
    )))
    .bind(connection_id)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    Ok(())
}

impl KulamailService {
    /// Claim and check the requests whose status is due. Claiming moves the next check
    /// forward, so two workers never repeat a lookup.
    pub async fn sweep(&self) -> Result<u32, GelyanError> {
        if self.demo_mode {
            return Ok(0);
        }
        let due: Vec<Due> = sqlx::query_as(
            "WITH candidates AS (
                 SELECT d.id, row_number() OVER (PARTITION BY d.connection_id ORDER BY d.next_check_at) AS n
                 FROM kulamail_deliveries d JOIN kulamail_connections c ON c.id = d.connection_id
                 WHERE d.next_check_at <= now() AND c.full_key IS NOT NULL
                   AND COALESCE(c.checks_paused_until, '-infinity') <= now()
             ), claimed AS (
                 SELECT d.id FROM kulamail_deliveries d JOIN candidates USING (id)
                 WHERE candidates.n <= $1 AND d.next_check_at <= now()
                 FOR UPDATE OF d SKIP LOCKED
             )
             UPDATE kulamail_deliveries d
             SET checks = d.checks + 1, last_checked_at = now(),
                 next_check_at = CASE d.checks WHEN 0 THEN now() + interval '1 hour'
                     WHEN 1 THEN now() + interval '6 hours' WHEN 2 THEN now() + interval '24 hours'
                     WHEN 3 THEN now() + interval '48 hours' ELSE NULL END
             FROM claimed, kulamail_connections c
             WHERE d.id = claimed.id AND c.id = d.connection_id
             RETURNING d.id, d.connection_id, d.correlation_id, d.provider_message_id, c.full_key,
                       OLD.next_check_at AS was_due_at",
        )
        .bind(BATCH_PER_CONNECTION)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let started = std::time::Instant::now();
        let mut checked = 0;
        let mut paused = Vec::new();
        for item in due {
            if paused.contains(&item.connection_id) || started.elapsed() >= SWEEP_BUDGET {
                self.release(&item).await?;
                continue;
            }
            match self.check(&item).await {
                Ok(Checked::Done) => checked += 1,
                Ok(Checked::Outage) => {
                    checked += 1;
                    paused.push(item.connection_id);
                }
                Ok(Checked::Refused) => {
                    self.release(&item).await?;
                    paused.push(item.connection_id);
                }
                // One unreadable row or key must not drop the rest of the batch.
                Err(err) => {
                    tracing::error!(delivery_id = %item.id, error = %err,
                        "KulaMail status lookup failed");
                }
            }
        }
        Ok(checked)
    }

    /// Give back a claim that consulted nothing, unless an outcome arrived meanwhile.
    async fn release(&self, item: &Due) -> Result<(), GelyanError> {
        sqlx::query(
            "UPDATE kulamail_deliveries SET checks = GREATEST(checks - 1, 0), next_check_at = $2
             WHERE id = $1 AND request_digest IS NOT NULL AND NOT abandoned
               AND kulamail_status_rank(remote_status) < 4",
        )
        .bind(item.id)
        .bind(item.was_due_at)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Check one message now, at an operator's request.
    pub async fn check_now(&self, email_id: Uuid) -> Result<(), GelyanError> {
        self.require_network()?;
        let state: Option<(bool, bool, bool)> = sqlx::query_as(
            "SELECT c.full_key IS NOT NULL, d.request_digest IS NOT NULL,
                    GREATEST(d.last_checked_at + make_interval(secs => $2::bigint::double precision),
                             c.checks_paused_until) > now()
             FROM kulamail_deliveries d JOIN kulamail_connections c ON c.id = d.connection_id
             WHERE d.email_id = $1 ORDER BY d.generation DESC LIMIT 1",
        )
        .bind(email_id)
        .bind(MANUAL_INTERVAL_SECONDS)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?
        .map(|(key, open, wait): (bool, bool, Option<bool>)| (key, open, wait.unwrap_or(false)));
        match state {
            None => {
                return Err(GelyanError::NotFound {
                    resource: format!("KulaMail request of {email_id}"),
                });
            }
            Some((false, ..)) => {
                return Err(conflict(
                    "full_access_required",
                    "checking a message needs the optional full-access key",
                ));
            }
            Some((_, false, _)) => {
                return Err(conflict(
                    "recipient_erased",
                    "the address of this message was erased; it is no longer followed",
                ));
            }
            Some((_, _, true)) => {
                return Err(GelyanError::TooManyRequests {
                    code: "checked_recently".to_owned(),
                    message: "this message was checked less than a minute ago".to_owned(),
                    retry_after_secs: Some(MANUAL_INTERVAL_SECONDS.unsigned_abs()),
                });
            }
            Some(_) => {}
        }
        let claimed: Option<Due> = sqlx::query_as(
            "UPDATE kulamail_deliveries d SET last_checked_at = now()
             FROM kulamail_connections c
             WHERE c.id = d.connection_id AND c.full_key IS NOT NULL AND d.email_id = $1
               AND d.generation = (SELECT max(generation) FROM kulamail_deliveries WHERE email_id = $1)
               AND (d.last_checked_at IS NULL
                    OR d.last_checked_at <= now() - make_interval(secs => $2::bigint::double precision))
             RETURNING d.id, d.connection_id, d.correlation_id, d.provider_message_id, c.full_key",
        )
        .bind(email_id)
        .bind(MANUAL_INTERVAL_SECONDS)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        if let Some(item) = claimed {
            self.check(&item).await?;
        }
        Ok(())
    }

    async fn check(&self, item: &Due) -> Result<Checked, GelyanError> {
        let key = open_secret(
            &self.config,
            item.connection_id,
            SecretField::FullKey,
            &item.full_key,
        )?;
        // No transaction is open during these calls.
        let found = match &item.provider_message_id {
            Some(id) => self.client.message(&key, id).await.map(Some),
            None => match self
                .client
                .find_by_correlation(&key, item.correlation_id)
                .await
            {
                Ok(ids) if ids.len() == 1 => self.client.message(&key, &ids[0]).await.map(Some),
                Ok(ids) => {
                    let code = if ids.is_empty() {
                        "no_match"
                    } else {
                        "several_matches"
                    };
                    self.note(item.id, code).await?;
                    return Ok(Checked::Done);
                }
                Err(err) => Err(err),
            },
        };
        let detail = match found {
            Ok(Some(detail)) => detail,
            Ok(None) => return Ok(Checked::Done),
            Err(err) => return self.failed(item, err).await,
        };
        let same_message = detail.message.stream == "TRANSACTIONAL"
            && detail
                .tags
                .get(CORRELATION_TAG)
                .is_some_and(|tag| *tag == item.correlation_id.to_string())
            && item
                .provider_message_id
                .as_ref()
                .is_none_or(|id| *id == detail.message.id);
        if !same_message {
            self.note(item.id, "message_mismatch").await?;
            return Ok(Checked::Done);
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        // The address may have been erased while the provider was answering.
        let email: Option<Uuid> = sqlx::query_scalar(
            "SELECT email_id FROM kulamail_deliveries WHERE id = $1 AND request_digest IS NOT NULL",
        )
        .bind(item.id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        if let Some(email_id) = email {
            crate::mail::outbox::load_row_tx(&mut tx, email_id).await?;
            for event in events(item.connection_id, item.correlation_id, &detail) {
                if let Some(id) = record_event_tx(&mut tx, &event).await? {
                    link_and_apply_tx(&mut tx, id).await?;
                }
            }
            sqlx::query("UPDATE kulamail_deliveries SET last_check_code = 'found' WHERE id = $1")
                .bind(item.id)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(Checked::Done)
    }

    async fn note(&self, delivery_id: Uuid, code: &str) -> Result<(), GelyanError> {
        sqlx::query("UPDATE kulamail_deliveries SET last_check_code = $2 WHERE id = $1")
            .bind(delivery_id)
            .bind(code)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    /// A refused key, a rate limit or an outage concerns the whole connection: pause its lookups.
    async fn failed(&self, item: &Due, err: CallError) -> Result<Checked, GelyanError> {
        self.note(item.id, err.code).await?;
        let (pause, checked) = match err.status {
            Some(429) => (
                i64::from(err.retry_after_seconds.unwrap_or(60)),
                Checked::Refused,
            ),
            Some(401..=403) => (3_600, Checked::Refused),
            // The lookup counts: a message that always fails must not hold back the others.
            None | Some(500..) => (OUTAGE_PAUSE_SECONDS, Checked::Outage),
            Some(_) => return Ok(Checked::Done),
        };
        sqlx::query(
            "UPDATE kulamail_connections
             SET checks_paused_until = now() + make_interval(secs => $2::bigint::double precision)
             WHERE id = $1",
        )
        .bind(item.connection_id)
        .bind(pause)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        tracing::warn!(connection_id = %item.connection_id, code = err.code,
            "KulaMail status lookups paused");
        Ok(checked)
    }
}

#[derive(PartialEq, Eq)]
enum Checked {
    Done,
    /// The provider refused to answer for this connection.
    Refused,
    /// The provider was consulted and did not answer.
    Outage,
}

/// Every stage the status API proves, with the provider's own time.
fn events(connection_id: Uuid, correlation_id: Uuid, detail: &MessageDetail) -> Vec<ProviderEvent> {
    let m = &detail.message;
    let mut stages: Vec<(RemoteStatus, OffsetDateTime)> = Vec::new();
    if m.status == "SUPPRESSED" {
        stages.push((RemoteStatus::Suppressed, m.created_at));
    } else {
        stages.push((RemoteStatus::Accepted, m.created_at));
    }
    let dated = [
        (RemoteStatus::Sent, m.sent_at),
        (RemoteStatus::Delivered, m.delivered_at),
        (RemoteStatus::Bounced, m.bounced_at),
        (RemoteStatus::Complained, m.complained_at),
    ];
    stages.extend(dated.into_iter().filter_map(|(s, at)| at.map(|at| (s, at))));
    for event in &detail.events {
        let status = match event.kind.as_str() {
            "DELAYED" => RemoteStatus::Delayed,
            "FAILED" | "REJECTED" => RemoteStatus::Failed,
            _ => continue,
        };
        stages.push((status, event.occurred_at));
    }
    // A final status without a dated event is still reported, at the latest known time.
    let last = stages
        .iter()
        .map(|(_, at)| *at)
        .max()
        .unwrap_or(m.created_at);
    for (raw, status) in [
        ("FAILED", RemoteStatus::Failed),
        ("CANCELLED", RemoteStatus::Cancelled),
        ("BOUNCED", RemoteStatus::Bounced),
        ("COMPLAINED", RemoteStatus::Complained),
        ("DELIVERED", RemoteStatus::Delivered),
    ] {
        if m.status == raw && !stages.iter().any(|(s, _)| *s == status) {
            stages.push((status, last));
        }
    }
    stages
        .into_iter()
        .map(|(status, occurred_at)| ProviderEvent {
            connection_id,
            source: EventSource::StatusApi,
            dedupe_key: format!(
                "status:{}:{}:{}",
                m.id,
                status.as_str(),
                occurred_at.unix_timestamp_nanos()
            ),
            status,
            reason: (status == RemoteStatus::Bounced)
                .then(|| bounce_reason(m.bounce_type.as_deref()))
                .flatten(),
            provider_message_id: m.id.clone(),
            correlation_id: Some(correlation_id),
            occurred_at,
        })
        .collect()
}
