//! Signed callbacks, provider events and the remote state derived from them.
//!
//! The state is recomputed from every event of a request, so duplicates and late events give
//! the same result in any order. A complaint outranks an outcome, an outcome outranks
//! progress, and the latest provider time decides between outcomes.

use gelyan_types::GelyanError;
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sqlx::{PgPool, Postgres, Transaction};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;
use uuid::Uuid;

use super::client::{CORRELATION_TAG, valid_id};
use super::connection::{SecretField, open_secret};
use super::{JOB_TYPE_KULAMAIL_EVENT, KULAMAIL_TRANSPORT, KulamailService, db};

/// Events subscribed by Gelyan. Engagement and marketing events are never requested.
pub const WEBHOOK_EVENT_TYPES: [&str; 4] = [
    "email.sent",
    "email.delivered",
    "email.bounced",
    "email.complained",
];
/// Largest accepted callback body.
pub const MAX_CALLBACK_BYTES: usize = 64 * 1024;
const TOLERANCE_SECONDS: i64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteStatus {
    Accepted,
    Sent,
    Delayed,
    Delivered,
    Bounced,
    Suppressed,
    Failed,
    Cancelled,
    Complained,
}

impl RemoteStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Sent => "sent",
            Self::Delayed => "delayed",
            Self::Delivered => "delivered",
            Self::Bounced => "bounced",
            Self::Suppressed => "suppressed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Complained => "complained",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventSource {
    Response,
    Callback,
    StatusApi,
}

impl EventSource {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Response => "response",
            Self::Callback => "callback",
            Self::StatusApi => "status_api",
        }
    }
}

/// The only facts kept from the provider.
#[derive(Debug, Clone)]
pub(crate) struct ProviderEvent {
    pub connection_id: Uuid,
    pub source: EventSource,
    pub dedupe_key: String,
    pub status: RemoteStatus,
    pub reason: Option<&'static str>,
    pub provider_message_id: String,
    pub correlation_id: Option<Uuid>,
    pub occurred_at: OffsetDateTime,
}

/// Bounce type of the provider as a fixed reason.
pub(crate) fn bounce_reason(raw: Option<&str>) -> Option<&'static str> {
    match raw {
        Some("HARD") => Some("permanent"),
        Some("SOFT") => Some("transient"),
        Some("BLOCKED") => Some("blocked"),
        _ => None,
    }
}

/// Verify `Mailler-Signature: t=<unix>,v1=<hex>` over `<t>.<raw body>`. The key is the whole
/// secret, `whsec_` included.
#[must_use]
pub fn verify_signature(header: &str, raw_body: &[u8], secret: &str, now_unix: i64) -> bool {
    let mut timestamp = None;
    let mut signature = None;
    for part in header.split(',') {
        match part.trim().split_once('=') {
            Some(("t", value)) if timestamp.is_none() => timestamp = Some(value),
            Some(("v1", value)) if signature.is_none() => signature = Some(value),
            Some(("t" | "v1", _)) => return false,
            _ => {}
        }
    }
    let (Some(raw_timestamp), Some(signature)) = (timestamp, signature) else {
        return false;
    };
    let Ok(unix) = raw_timestamp.parse::<i64>() else {
        return false;
    };
    if secret.is_empty() || now_unix.abs_diff(unix) > TOLERANCE_SECONDS.unsigned_abs() {
        return false;
    }
    let Ok(given) = hex::decode(signature) else {
        return false;
    };
    let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(secret.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC accepts keys of any length"));
    mac.update(raw_timestamp.as_bytes());
    mac.update(b".");
    mac.update(raw_body);
    bool::from(mac.finalize().into_bytes().as_slice().ct_eq(&given))
}

#[derive(Deserialize)]
struct Envelope {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    space_id: String,
    livemode: bool,
}

#[derive(Deserialize)]
struct EmailEvent {
    data: EmailEventData,
}

#[derive(Deserialize)]
struct EmailEventData {
    message_id: String,
    #[serde(default)]
    tags: std::collections::BTreeMap<String, String>,
    bounce_type: Option<String>,
}

impl KulamailService {
    /// Verify and durably record one callback. Nothing is parsed before the signature check,
    /// and the caller acknowledges only after this returns.
    pub async fn receive_callback(
        &self,
        endpoint_token: Uuid,
        signature: &str,
        raw_body: &[u8],
        now: OffsetDateTime,
    ) -> Result<(), GelyanError> {
        // One answer for an unknown endpoint and a wrong signature.
        let refused = || GelyanError::Unauthorized {
            message: "callback signature refused".to_owned(),
        };
        let connection: Option<(Uuid, String, String, Option<Vec<u8>>)> = sqlx::query_as(
            "SELECT id, space_id, mode, webhook_secret FROM kulamail_connections
             WHERE endpoint_token = $1",
        )
        .bind(endpoint_token)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some((connection_id, space_id, mode, Some(sealed))) = connection else {
            return Err(refused());
        };
        let secret = open_secret(
            &self.config,
            connection_id,
            SecretField::WebhookSecret,
            &sealed,
        )?;
        if raw_body.len() > MAX_CALLBACK_BYTES
            || !verify_signature(signature, raw_body, &secret, now.unix_timestamp())
        {
            return Err(refused());
        }

        let malformed = || GelyanError::Validation {
            code: "invalid_callback".to_owned(),
            message: "the callback body is not a supported event".to_owned(),
            fields: Default::default(),
        };
        let envelope: Envelope = serde_json::from_slice(raw_body).map_err(|_| malformed())?;
        if envelope.space_id != space_id || envelope.livemode != (mode == "live") {
            return Err(GelyanError::ForbiddenCode {
                code: "callback_scope_mismatch".to_owned(),
                message: "this event belongs to another space or mode".to_owned(),
            });
        }
        let status = match envelope.kind.as_str() {
            "email.sent" => Some(RemoteStatus::Sent),
            "email.delivered" => Some(RemoteStatus::Delivered),
            "email.bounced" => Some(RemoteStatus::Bounced),
            "email.complained" => Some(RemoteStatus::Complained),
            // Engagement, contact and campaign events say nothing about a delivery.
            _ => None,
        };

        let mut tx = self.pool.begin().await.map_err(db)?;
        if let Some(status) = status {
            let data = serde_json::from_slice::<EmailEvent>(raw_body)
                .map_err(|_| malformed())?
                .data;
            if !valid_id(&data.message_id) || !valid_id(&envelope.id) {
                return Err(malformed());
            }
            let event = ProviderEvent {
                connection_id,
                source: EventSource::Callback,
                dedupe_key: envelope.id,
                status,
                reason: (status == RemoteStatus::Bounced)
                    .then(|| bounce_reason(data.bounce_type.as_deref()))
                    .flatten(),
                provider_message_id: data.message_id,
                correlation_id: data
                    .tags
                    .get(CORRELATION_TAG)
                    .and_then(|tag| Uuid::parse_str(tag).ok()),
                occurred_at: envelope.created_at,
            };
            if let Some(event_id) = record_event_tx(&mut tx, &event).await? {
                sqlx::query(
                    "INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
                     VALUES ('default', $1, jsonb_build_object('event_id', $2::uuid), 8)",
                )
                .bind(JOB_TYPE_KULAMAIL_EVENT)
                .bind(event_id)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
        }
        sqlx::query(
            "UPDATE kulamail_connections SET last_callback_at = GREATEST(last_callback_at, $2)
             WHERE id = $1",
        )
        .bind(connection_id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)
    }
}

/// Insert an event once. `None` means it was already recorded.
pub(crate) async fn record_event_tx(
    tx: &mut Transaction<'_, Postgres>,
    event: &ProviderEvent,
) -> Result<Option<Uuid>, GelyanError> {
    sqlx::query_scalar(
        "INSERT INTO kulamail_events
            (connection_id, source, dedupe_key, event_type, reason, provider_message_id,
             correlation_id, occurred_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (connection_id, dedupe_key) DO NOTHING RETURNING id",
    )
    .bind(event.connection_id)
    .bind(event.source.as_str())
    .bind(&event.dedupe_key)
    .bind(event.status.as_str())
    .bind(event.reason)
    .bind(&event.provider_message_id)
    .bind(event.correlation_id)
    .bind(event.occurred_at)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)
}

/// Process one recorded event (worker job).
pub async fn process_event(pool: &PgPool, event_id: Uuid) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db)?;
    link_and_apply_tx(&mut tx, event_id).await?;
    tx.commit().await.map_err(db)
}

#[derive(sqlx::FromRow)]
struct StoredEvent {
    connection_id: Uuid,
    source: String,
    provider_message_id: String,
    correlation_id: Option<Uuid>,
    occurred_at: OffsetDateTime,
    received_at: OffsetDateTime,
    delivery_id: Option<Uuid>,
    test_id: Option<Uuid>,
}

/// Attach an event to the request it names, then recompute that request's state.
///
/// Only the provider id or the random correlation id can link an event. An event that matches
/// nothing stays unlinked: the address it concerns is never used to guess.
pub(crate) async fn link_and_apply_tx(
    tx: &mut Transaction<'_, Postgres>,
    event_id: Uuid,
) -> Result<(), GelyanError> {
    let Some(event): Option<StoredEvent> = sqlx::query_as(
        "SELECT connection_id, source, provider_message_id, correlation_id, occurred_at,
                received_at, delivery_id, test_id FROM kulamail_events WHERE id = $1",
    )
    .bind(event_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    else {
        return Ok(());
    };
    if event.delivery_id.is_some() || event.test_id.is_some() {
        return Ok(());
    }
    let target: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id, email_id FROM kulamail_deliveries
         WHERE connection_id = $1 AND (provider_message_id = $2
               OR (provider_message_id IS NULL AND correlation_id = $3))
         ORDER BY (provider_message_id IS NOT NULL) DESC LIMIT 1",
    )
    .bind(event.connection_id)
    .bind(&event.provider_message_id)
    .bind(event.correlation_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    let Some((delivery_id, email_id)) = target else {
        return link_test_tx(tx, event_id, &event).await;
    };

    // Same lock order as the worker: outbox row, then request.
    let Some(email) = crate::mail::outbox::load_row_tx(tx, email_id).await? else {
        return Ok(());
    };
    let bound = sqlx::query(
        "UPDATE kulamail_deliveries SET provider_message_id = $2, outcome_open = FALSE
         WHERE id = $1 AND (provider_message_id IS NULL OR provider_message_id = $2)",
    )
    .bind(delivery_id)
    .bind(&event.provider_message_id)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    if bound.rows_affected() == 0 {
        return Ok(());
    }
    sqlx::query(
        "UPDATE kulamail_events SET delivery_id = $2 WHERE id = $1 AND delivery_id IS NULL",
    )
    .bind(event_id)
    .bind(delivery_id)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    let status: String = sqlx::query_scalar(
        "UPDATE kulamail_deliveries d
         SET remote_status = s.event_type,
             -- A replayed answer reports a bounce without its reason; another event may know it.
             remote_reason = COALESCE(s.reason, (
                 SELECT r.reason FROM kulamail_events r WHERE r.delivery_id = $1
                   AND r.event_type = s.event_type AND r.reason IS NOT NULL
                 ORDER BY r.occurred_at DESC LIMIT 1)), remote_at = s.occurred_at,
             next_check_at = CASE WHEN s.rank >= 4 THEN NULL ELSE d.next_check_at END
         FROM (
             SELECT event_type, reason, occurred_at, kulamail_status_rank(event_type) AS rank
             FROM kulamail_events WHERE delivery_id = $1
             ORDER BY (event_type = 'complained') DESC, (kulamail_status_rank(event_type) = 4) DESC,
                      CASE WHEN kulamail_status_rank(event_type) = 4 THEN occurred_at END DESC NULLS LAST,
                      -- Two outcomes at the same instant: keep the one that needs attention.
                      (event_type = 'delivered'),
                      kulamail_status_rank(event_type) DESC, occurred_at, id
             LIMIT 1) s
         WHERE d.id = $1 RETURNING d.remote_status",
    )
    .bind(delivery_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
    if matches!(
        status.as_str(),
        "bounced" | "complained" | "suppressed" | "failed" | "cancelled"
    ) {
        tracing::error!(target: "gelyan::alert", email_id = %email_id, template = %email.template_id,
            status, "KulaMail reported a refused, blocked or unwanted transactional email");
    }

    // The event can prove the outcome of an attempt whose answer was lost. A row in `sending`
    // is settled by the worker that owns it.
    if email.transport_code.as_deref() != Some(KULAMAIL_TRANSPORT)
        || !matches!(
            email.status.as_str(),
            "pending" | "in_progress" | "uncertain" | "failed"
        )
    {
        return Ok(());
    }
    if status == RemoteStatus::Suppressed.as_str() {
        sqlx::query(
            "UPDATE email_outbox SET status = 'failed', failure_category = 'permanent',
                    failure_code = 'kulamail_suppressed', smtp_reply_code = NULL,
                    locked_job_id = NULL, locked_at = NULL
             WHERE id = $1 AND status IN ('pending', 'in_progress', 'uncertain')",
        )
        .bind(email_id)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
        return Ok(());
    }
    sqlx::query(
        "UPDATE email_outbox SET status = 'sent', accepted_at = LEAST($3, now()),
                provider_message_id = $2, failure_category = NULL, failure_code = NULL,
                smtp_reply_code = NULL, locked_job_id = NULL, locked_at = NULL
         WHERE id = $1",
    )
    .bind(email_id)
    .bind(&event.provider_message_id)
    .bind(event.occurred_at)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    Ok(())
}

async fn link_test_tx(
    tx: &mut Transaction<'_, Postgres>,
    event_id: Uuid,
    event: &StoredEvent,
) -> Result<(), GelyanError> {
    let test: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM kulamail_sender_tests
         WHERE connection_id = $1 AND (provider_message_id = $2 OR correlation_id = $3) LIMIT 1",
    )
    .bind(event.connection_id)
    .bind(&event.provider_message_id)
    .bind(event.correlation_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    let Some(test) = test else {
        tracing::info!(event_id = %event_id, "KulaMail event matches no Gelyan message");
        return Ok(());
    };
    sqlx::query("UPDATE kulamail_events SET test_id = $2 WHERE id = $1")
        .bind(event_id)
        .bind(test)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    if event.source == EventSource::Callback.as_str() {
        sqlx::query(
            "UPDATE kulamail_sender_tests SET callback_at = COALESCE(callback_at, $2) WHERE id = $1",
        )
        .bind(test)
        .bind(event.received_at)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(secret: &str, t: i64, body: &[u8]) -> String {
        let mut mac =
            <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("key");
        mac.update(format!("{t}.").as_bytes());
        mac.update(body);
        format!("t={t},v1={}", hex::encode(mac.finalize().into_bytes()))
    }

    #[test]
    fn signature_covers_the_raw_body_the_time_and_the_whole_secret() {
        let body = br#"{"id":"evt_1"}"#;
        let header = sign("whsec_abc", 1_000, body);
        assert!(verify_signature(&header, body, "whsec_abc", 1_000));
        assert!(verify_signature(&header, body, "whsec_abc", 1_300));
        assert!(!verify_signature(&header, body, "whsec_abc", 1_301));
        assert!(!verify_signature(&header, body, "whsec_abc", 699));
        assert!(!verify_signature(&header, body, "abc", 1_000));
        assert!(!verify_signature(
            &header,
            br#"{"id": "evt_1"}"#,
            "whsec_abc",
            1_000
        ));
        assert!(!verify_signature("t=1000", body, "whsec_abc", 1_000));
        assert!(!verify_signature(
            &format!("{header},v1=00"),
            body,
            "whsec_abc",
            1_000
        ));
        assert!(!verify_signature("", body, "", 1_000));
    }
}
