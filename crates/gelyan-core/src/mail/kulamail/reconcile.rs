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

/// Messages per connection and sweep.
const BATCH_PER_CONNECTION: usize = 10;
/// Requests allowed with one full-access key, for the sweep and the operators together. KulaMail
/// publishes 20 per second and per key, and the merchant may use the same key elsewhere.
const LOOKUPS_PER_SECOND: i32 = 5;
const LOOKUPS_PER_DAY: i32 = 5_000;
/// Minimum delay between two manual checks of one message.
const MANUAL_INTERVAL_SECONDS: i64 = 60;
/// The sweep shares the worker with the deliveries, so a slow provider must not hold it.
const SWEEP_BUDGET: std::time::Duration = std::time::Duration::from_secs(60);
/// A claim outlives two requests at their time limit, and little more.
const CLAIM_SECONDS: i64 = 120;
/// Pause of a connection whose provider times out or fails.
const OUTAGE_PAUSE_SECONDS: i64 = 300;
/// KulaMail keeps transactional messages for 30 days.
const FOLLOWED_FOR: &str = "30 days";

#[derive(sqlx::FromRow)]
struct Due {
    id: Uuid,
    connection_id: Uuid,
}

/// Queue one status sweep when a lookup is due and none is already waiting.
pub(crate) async fn schedule_sweep(pool: &sqlx::PgPool) -> Result<(), GelyanError> {
    sqlx::query(
        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
         SELECT 'default', $1, '{}'::jsonb, 1
         WHERE EXISTS (
             SELECT 1 FROM kulamail_deliveries d JOIN kulamail_connections c ON c.id = d.connection_id
             WHERE d.next_check_at <= now() AND c.full_key IS NOT NULL
               AND COALESCE(d.check_claimed_until, '-infinity') <= now()
               AND COALESCE(c.checks_paused_until, '-infinity') <= now())
         ON CONFLICT DO NOTHING",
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
    /// Check the messages whose status is due, one at a time. The connection consulted the longest
    /// time ago goes first, so a slow one never holds the others back.
    pub async fn sweep(&self) -> Result<u32, GelyanError> {
        self.sweep_within(SWEEP_BUDGET).await
    }

    /// [`Self::sweep`] with another time limit. Every request ends with it.
    pub async fn sweep_within(&self, budget: std::time::Duration) -> Result<u32, GelyanError> {
        if self.demo_mode {
            return Ok(0);
        }
        let deadline = tokio::time::Instant::now() + budget;
        let mut seen: std::collections::HashMap<Uuid, usize> = std::collections::HashMap::new();
        let mut checked = 0;
        while tokio::time::Instant::now() < deadline {
            let full: Vec<Uuid> = seen
                .iter()
                .filter(|(_, n)| **n >= BATCH_PER_CONNECTION)
                .map(|(id, _)| *id)
                .collect();
            let claimed: Option<Due> = sqlx::query_as(
                "UPDATE kulamail_deliveries d
                 SET check_claimed_until = now() + make_interval(secs => $2::bigint::double precision)
                 WHERE d.id = (
                     SELECT n.id FROM kulamail_deliveries n
                     JOIN kulamail_connections c ON c.id = n.connection_id
                     WHERE n.next_check_at <= now() AND c.full_key IS NOT NULL
                       AND COALESCE(n.check_claimed_until, '-infinity') <= now()
                       AND COALESCE(c.checks_paused_until, '-infinity') <= now()
                       AND n.connection_id <> ALL($1)
                     ORDER BY c.last_lookup_at NULLS FIRST, n.next_check_at, n.id
                     LIMIT 1 FOR UPDATE OF n SKIP LOCKED)
                 RETURNING d.id, d.connection_id",
            )
            .bind(&full)
            .bind(CLAIM_SECONDS)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?;
            let Some(item) = claimed else { break };
            *seen.entry(item.connection_id).or_default() += 1;
            match tokio::time::timeout_at(deadline, self.check(&item)).await {
                Ok(Ok(Checked::Done | Checked::Outage)) => {
                    checked += 1;
                    self.reschedule(item.id, true).await?;
                }
                // One unreadable row or key must not drop the rest, nor come back at once.
                Ok(Err(err)) => {
                    tracing::error!(delivery_id = %item.id, error = %err,
                        "KulaMail status lookup failed");
                    self.reschedule(item.id, true).await?;
                }
                Ok(Ok(Checked::Denied(Denied::PerSecond))) => {
                    *seen.entry(item.connection_id).or_default() -= 1;
                    self.reschedule(item.id, false).await?;
                    tokio::time::sleep_until(
                        deadline.min(
                            tokio::time::Instant::now() + std::time::Duration::from_millis(250),
                        ),
                    )
                    .await;
                }
                // This message alone has nothing to look up any more.
                Ok(Ok(Checked::Denied(Denied::Erased))) => {
                    sqlx::query(
                        "UPDATE kulamail_deliveries SET check_claimed_until = NULL, next_check_at = NULL
                         WHERE id = $1",
                    )
                    .bind(item.id)
                    .execute(&self.pool)
                    .await
                    .map_err(db)?;
                }
                Ok(Ok(Checked::Denied(_) | Checked::Refused(_))) => {
                    // Nothing more can be asked for this connection now.
                    seen.insert(item.connection_id, BATCH_PER_CONNECTION);
                    self.reschedule(item.id, false).await?;
                }
                // The time of the sweep is over, not the one of the provider: later, uncounted.
                Err(_) => {
                    sqlx::query(
                        "UPDATE kulamail_deliveries SET check_claimed_until = NULL,
                                next_check_at = CASE WHEN next_check_at IS NOT NULL THEN now() + interval '5 minutes' END
                         WHERE id = $1",
                    )
                    .bind(item.id)
                    .execute(&self.pool)
                    .await
                    .map_err(db)?;
                }
            }
        }
        Ok(checked)
    }

    /// End a claim. Only a finished lookup counts; a message settled meanwhile has no next check.
    async fn reschedule(&self, delivery_id: Uuid, counted: bool) -> Result<(), GelyanError> {
        sqlx::query(
            "UPDATE kulamail_deliveries SET check_claimed_until = NULL,
                    checks = checks + $2::int,
                    next_check_at = CASE WHEN next_check_at IS NULL OR $2 = FALSE THEN next_check_at
                        ELSE CASE checks WHEN 0 THEN now() + interval '1 hour'
                            WHEN 1 THEN now() + interval '6 hours' WHEN 2 THEN now() + interval '24 hours'
                            WHEN 3 THEN now() + interval '48 hours' END END
             WHERE id = $1",
        )
        .bind(delivery_id)
        .bind(counted)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Check one message now, at an operator's request. `Ok` means that KulaMail answered.
    pub async fn check_now(&self, email_id: Uuid) -> Result<(), GelyanError> {
        self.require_network()?;
        let state: Option<(bool, bool)> = sqlx::query_as(
            "SELECT c.full_key IS NOT NULL, d.request_digest IS NOT NULL
             FROM kulamail_deliveries d JOIN kulamail_connections c ON c.id = d.connection_id
             WHERE d.email_id = $1 ORDER BY d.generation DESC LIMIT 1",
        )
        .bind(email_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        match state {
            None => {
                return Err(GelyanError::NotFound {
                    resource: format!("KulaMail request of {email_id}"),
                });
            }
            Some((false, _)) => return Err(denied(Denied::NoKey)),
            Some((_, false)) => return Err(denied(Denied::Erased)),
            Some(_) => {}
        }
        let claimed: Option<Due> = sqlx::query_as(
            "UPDATE kulamail_deliveries d
             SET check_claimed_until = now() + make_interval(secs => $3::bigint::double precision)
             WHERE d.email_id = $1
               AND d.generation = (SELECT max(generation) FROM kulamail_deliveries WHERE email_id = $1)
               AND COALESCE(d.check_claimed_until, '-infinity') <= now()
               AND COALESCE(d.last_checked_at, '-infinity')
                   <= now() - make_interval(secs => $2::bigint::double precision)
             RETURNING d.id, d.connection_id",
        )
        .bind(email_id)
        .bind(MANUAL_INTERVAL_SECONDS)
        .bind(CLAIM_SECONDS)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(item) = claimed else {
            let wait: Option<i64> = sqlx::query_scalar(
                "SELECT ceil(EXTRACT(EPOCH FROM GREATEST(check_claimed_until,
                            last_checked_at + make_interval(secs => $2::bigint::double precision))
                        - now()))::bigint
                 FROM kulamail_deliveries WHERE email_id = $1 ORDER BY generation DESC LIMIT 1",
            )
            .bind(email_id)
            .bind(MANUAL_INTERVAL_SECONDS)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?
            .flatten();
            return Err(later(
                "checked_recently",
                "this message was just checked, or is being checked",
                wait.unwrap_or(1),
            ));
        };
        let result = self.check(&item).await;
        self.reschedule(item.id, false).await?;
        match result? {
            Checked::Done => Ok(()),
            Checked::Denied(reason) => Err(denied(reason)),
            Checked::Refused(err) if err.status == Some(429) => Err(later(
                err.code,
                "KulaMail asked to slow down",
                i64::from(err.retry_after_seconds.unwrap_or(60)),
            )),
            Checked::Refused(err) => Err(conflict(
                err.code,
                "KulaMail refused the full-access key; nothing was learned",
            )),
            Checked::Outage => Err(conflict(
                "kulamail_unreachable",
                "KulaMail did not give a usable answer; nothing was learned",
            )),
        }
    }

    /// Permission for exactly one request about one message, taken right before it. A key removed,
    /// an address erased or a pause decided since the claim stops the lookup here.
    async fn permit(&self, item: &Due) -> Result<Result<Permit, Denied>, GelyanError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let row: Option<PermitRow> = sqlx::query_as(
            "SELECT c.full_key, d.correlation_id, d.provider_message_id,
                    d.request_digest IS NOT NULL AS followed,
                    ceil(EXTRACT(EPOCH FROM c.checks_paused_until - clock_timestamp()))::bigint AS paused,
                    c.last_lookup_at >= date_trunc('second', clock_timestamp())
                        AND c.lookups_this_second >= $2 AS second_spent,
                    c.last_lookup_at >= date_trunc('day', clock_timestamp(), 'UTC')
                        AND c.lookups_today >= $3 AS day_spent,
                    ceil(EXTRACT(EPOCH FROM date_trunc('day', clock_timestamp(), 'UTC')
                        + interval '1 day' - clock_timestamp()))::bigint AS until_tomorrow
             FROM kulamail_deliveries d JOIN kulamail_connections c ON c.id = d.connection_id
             WHERE d.id = $1 FOR NO KEY UPDATE OF c",
        )
        .bind(item.id)
        .bind(LOOKUPS_PER_SECOND)
        .bind(LOOKUPS_PER_DAY)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let Some(row) = row.filter(|row| row.followed) else {
            return Ok(Err(Denied::Erased));
        };
        let Some(sealed) = row.full_key else {
            return Ok(Err(Denied::NoKey));
        };
        if let Some(seconds) = row.paused.filter(|seconds| *seconds > 0) {
            return Ok(Err(Denied::Paused(seconds)));
        }
        if row.day_spent.unwrap_or(false) {
            return Ok(Err(Denied::PerDay(row.until_tomorrow)));
        }
        if row.second_spent.unwrap_or(false) {
            return Ok(Err(Denied::PerSecond));
        }
        let full_key = open_secret(
            &self.config,
            item.connection_id,
            SecretField::FullKey,
            &sealed,
        )?;
        sqlx::query(
            "UPDATE kulamail_connections SET
                    lookups_this_second = CASE WHEN last_lookup_at >= date_trunc('second', clock_timestamp())
                        THEN lookups_this_second ELSE 0 END + 1,
                    lookups_today = CASE WHEN last_lookup_at >= date_trunc('day', clock_timestamp(), 'UTC')
                        THEN lookups_today ELSE 0 END + 1,
                    last_lookup_at = clock_timestamp()
             WHERE id = $1",
        )
        .bind(item.connection_id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        sqlx::query(
            "UPDATE kulamail_deliveries SET last_checked_at = now(), last_check_code = NULL
             WHERE id = $1",
        )
        .bind(item.id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(Ok(Permit {
            full_key,
            correlation_id: row.correlation_id,
            provider_message_id: row.provider_message_id,
        }))
    }

    async fn check(&self, item: &Due) -> Result<Checked, GelyanError> {
        // No transaction is open during these calls.
        let mut permit = match self.permit(item).await? {
            Ok(permit) => permit,
            Err(reason) => return Ok(Checked::Denied(reason)),
        };
        let message_id = match permit.provider_message_id.clone() {
            Some(id) => id,
            None => {
                let mut ids = match self
                    .client
                    .find_by_correlation(&permit.full_key, permit.correlation_id)
                    .await
                {
                    Ok(ids) => ids,
                    Err(err) => return self.failed(item, err).await,
                };
                if ids.len() != 1 {
                    let code = if ids.is_empty() {
                        "no_match"
                    } else {
                        "several_matches"
                    };
                    self.note(item.id, code).await?;
                    return Ok(Checked::Done);
                }
                permit = match self.permit(item).await? {
                    Ok(permit) => permit,
                    Err(reason) => return Ok(Checked::Denied(reason)),
                };
                ids.remove(0)
            }
        };
        let detail = match self.client.message(&permit.full_key, &message_id).await {
            Ok(detail) => detail,
            Err(err) => return self.failed(item, err).await,
        };
        let same_message = detail.message.stream == "TRANSACTIONAL"
            && detail
                .tags
                .get(CORRELATION_TAG)
                .is_some_and(|tag| *tag == permit.correlation_id.to_string())
            && permit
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
            for event in events(item.connection_id, permit.correlation_id, &detail) {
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
                Checked::Refused(err),
            ),
            Some(401..=403) => (3_600, Checked::Refused(err)),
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

enum Checked {
    Done,
    /// The provider refused to answer for this connection.
    Refused(CallError),
    /// The provider was consulted and did not answer.
    Outage,
    /// No request was made.
    Denied(Denied),
}

/// What one request may use.
struct Permit {
    full_key: String,
    correlation_id: Uuid,
    provider_message_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct PermitRow {
    full_key: Option<Vec<u8>>,
    correlation_id: Uuid,
    provider_message_id: Option<String>,
    followed: bool,
    paused: Option<i64>,
    second_spent: Option<bool>,
    day_spent: Option<bool>,
    until_tomorrow: i64,
}

#[derive(Debug, Clone, Copy)]
enum Denied {
    Erased,
    NoKey,
    /// Seconds before the next request.
    Paused(i64),
    PerSecond,
    PerDay(i64),
}

fn later(code: &str, message: &str, seconds: i64) -> GelyanError {
    GelyanError::TooManyRequests {
        code: code.to_owned(),
        message: message.to_owned(),
        retry_after_secs: Some(seconds.max(1).unsigned_abs()),
    }
}

fn denied(reason: Denied) -> GelyanError {
    match reason {
        Denied::Erased => conflict(
            "recipient_erased",
            "the address of this message was erased; it is no longer followed",
        ),
        Denied::NoKey => conflict(
            "full_access_required",
            "checking a message needs the optional full-access key",
        ),
        Denied::Paused(seconds) => later(
            "checks_paused",
            "lookups of this connection are paused after a refusal or an outage",
            seconds,
        ),
        Denied::PerSecond => later("checks_busy", "other messages are being checked", 1),
        Denied::PerDay(seconds) => later(
            "checks_daily_limit",
            "the daily number of lookups of this connection is reached",
            seconds,
        ),
    }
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
