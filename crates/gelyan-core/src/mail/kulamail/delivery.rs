//! Durable provider binding of an outbox row.
//!
//! One `kulamail_deliveries` row is one logical request: connection, idempotency key,
//! correlation id and request digest are committed before any I/O. A request whose outcome is
//! unknown may only be replayed unchanged, on the same connection and inside the replay window.
//!
//! Lock order everywhere: outbox row, then delivery row.

use gelyan_ext::{
    EmailFailureCategory, EmailReceiptOutcome, EmailRoute, EmailSendReceipt, EmailTransportError,
};
use gelyan_types::GelyanError;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Postgres, Transaction};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::client::PreparedSend;
use super::feedback::{
    EventSource, ProviderEvent, RemoteStatus, link_and_apply_tx, record_event_tx,
};
use super::transport::{BoundRoute, ConnectionRoute, relay_id};
use super::{KULAMAIL_TRANSPORT, conflict, db};
use crate::mail::outbox::{Acceptance, EmailOutboxRow};

/// KulaMail does not publish how long it remembers an idempotency key. Gelyan never relies on
/// one for longer than this.
pub const REPLAY_WINDOW: Duration = Duration::hours(24);
/// First status lookup when no callback settled the message.
const FIRST_CHECK: &str = "15 minutes";

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Delivery {
    pub id: Uuid,
    pub email_id: Uuid,
    pub generation: i32,
    pub connection_id: Uuid,
    pub idempotency_key: String,
    pub correlation_id: Uuid,
    pub request_digest: Option<String>,
    pub first_attempt_at: OffsetDateTime,
    pub outcome_open: bool,
    pub abandoned: bool,
    pub provider_message_id: Option<String>,
    pub remote_status: Option<String>,
}

impl Delivery {
    /// Can the same request still be repeated safely?
    #[must_use]
    pub fn replayable(&self, now: OffsetDateTime) -> bool {
        self.outcome_open
            && self.request_digest.is_some()
            && now < self.first_attempt_at + REPLAY_WINDOW
    }

    #[must_use]
    pub fn relay_id(&self) -> String {
        relay_id(self.connection_id)
    }
}

const COLUMNS: &str = "id, email_id, generation, connection_id, idempotency_key, correlation_id, \
     request_digest, first_attempt_at, outcome_open, abandoned, provider_message_id, remote_status";

/// Latest request of an email.
pub async fn latest(
    conn: &mut PgConnection,
    email_id: Uuid,
    lock: bool,
) -> Result<Option<Delivery>, GelyanError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM kulamail_deliveries WHERE email_id = $1
         ORDER BY generation DESC LIMIT 1{}",
        if lock { " FOR UPDATE" } else { "" }
    )))
    .bind(email_id)
    .fetch_optional(conn)
    .await
    .map_err(db)
}

/// Outcome of recording an attempt before its handoff.
pub(crate) enum Binding {
    /// Route of this request, and the request it belongs to.
    Bound(EmailRoute, Uuid),
    /// The message can no longer be built, or no longer matches the unresolved request.
    Refused(EmailTransportError),
}

/// Record the request in the transaction that starts the attempt. The returned route carries
/// the exact bytes whose digest was stored.
pub(crate) async fn bind_attempt_tx(
    tx: &mut Transaction<'_, Postgres>,
    service_key: &[u8],
    row: &EmailOutboxRow,
    route: &EmailRoute,
    message: &gelyan_ext::EmailMessage,
) -> Result<Binding, GelyanError> {
    let Some(connection) = route.private::<ConnectionRoute>() else {
        return Ok(Binding::Refused(EmailTransportError::permanent(
            "route_mismatch",
        )));
    };
    let previous = latest(tx, row.id, true).await?;
    let reusable = previous.as_ref().filter(|d| {
        d.connection_id == connection.connection_id
            && d.provider_message_id.is_none()
            && !d.abandoned
    });
    if let Some(open) = previous.as_ref().filter(|d| d.outcome_open) {
        if reusable.is_none() {
            return Ok(Binding::Refused(EmailTransportError::uncertain(
                "relay_changed",
            )));
        }
        if !open.replayable(OffsetDateTime::now_utc()) {
            return Ok(Binding::Refused(EmailTransportError::uncertain(
                "kulamail_replay_expired",
            )));
        }
    }
    let (generation, idempotency_key, correlation_id) = match (reusable, &previous) {
        (Some(d), _) => (d.generation, d.idempotency_key.clone(), d.correlation_id),
        (None, previous) => {
            let generation = previous.as_ref().map_or(1, |d| d.generation + 1);
            (
                generation,
                format!("gelyan-{}-{generation}", row.id),
                Uuid::new_v4(),
            )
        }
    };
    let request = match PreparedSend::new(message, &idempotency_key, correlation_id) {
        Ok(request) => request,
        Err(code) => {
            return Ok(Binding::Refused(
                if previous.as_ref().is_some_and(|d| d.outcome_open) {
                    EmailTransportError::uncertain(code)
                } else {
                    EmailTransportError::permanent(code)
                },
            ));
        }
    };
    let digest = digest(service_key, request.body());
    let delivery_id = match reusable {
        Some(d) if d.outcome_open && d.request_digest.as_deref() != Some(digest.as_str()) => {
            return Ok(Binding::Refused(EmailTransportError::uncertain(
                "kulamail_request_changed",
            )));
        }
        Some(d) if d.outcome_open => d.id,
        // Everything the provider answered so far was a refusal: start again under this key.
        Some(d) => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE kulamail_deliveries SET outcome_open = TRUE, request_digest = $2,
                        first_attempt_at = now(), next_check_at = now() + interval '{FIRST_CHECK}'
                 WHERE id = $1"
            )))
            .bind(d.id)
            .bind(&digest)
            .execute(&mut **tx)
            .await
            .map_err(db)?;
            d.id
        }
        None => sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "INSERT INTO kulamail_deliveries
                    (email_id, generation, connection_id, space_id, mode, idempotency_key,
                     correlation_id, request_digest, next_check_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now() + interval '{FIRST_CHECK}')
                 RETURNING id"
        )))
        .bind(row.id)
        .bind(generation)
        .bind(connection.connection_id)
        .bind(&connection.space_id)
        .bind(&connection.mode)
        .bind(&idempotency_key)
        .bind(correlation_id)
        .bind(&digest)
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?,
    };
    Ok(Binding::Bound(
        EmailRoute::with_private(
            route.relay_id().to_owned(),
            std::sync::Arc::new(BoundRoute {
                mode: connection.mode.clone(),
                send_key: connection.send_key.clone(),
                connection_id: connection.connection_id,
                key_revision: connection.key_revision,
                request,
            }),
        ),
        delivery_id,
    ))
}

fn digest(key: &[u8], body: &[u8]) -> String {
    let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(key)
        .unwrap_or_else(|_| unreachable!("HMAC accepts keys of any length"));
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

/// What the provider record says about a finished handoff.
pub(crate) enum HandoffFact {
    /// The provider holds the message.
    Accepted(Acceptance),
    /// The provider holds the message but will not send it.
    Suppressed,
    /// Established refusal, nothing unresolved.
    Refused(EmailTransportError),
    /// Possibly accepted. `replayable` tells whether the same request may be repeated.
    Unresolved {
        error: EmailTransportError,
        replayable: bool,
    },
}

/// Date and id of the best proof held for an email, whatever request it belongs to. The date is
/// the one the provider gave for its acceptance. Callbacks do not carry it, so without an answer
/// it is the start of the request: an alert may come early, never late.
async fn proof_of(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
) -> Result<Option<(String, bool, OffsetDateTime)>, GelyanError> {
    sqlx::query_as(
        "SELECT d.provider_message_id, d.remote_status IS NOT DISTINCT FROM 'suppressed',
                COALESCE((SELECT min(n.occurred_at) FROM kulamail_events n
                          WHERE n.delivery_id = d.id AND n.source <> 'callback'
                            AND n.event_type = 'accepted'), d.first_attempt_at)
         FROM kulamail_deliveries d
         WHERE d.email_id = $1 AND d.provider_message_id IS NOT NULL
         ORDER BY (d.remote_status IS NOT DISTINCT FROM 'suppressed'),
                  (COALESCE(d.remote_status, '') IN ('delivered', 'complained')) DESC,
                  d.generation DESC
         LIMIT 1",
    )
    .bind(email_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)
}

/// Settle an outbox row from what the provider already proved, without any new request.
/// `false` when nothing is proved. The caller holds the outbox row lock and decides that no
/// other worker owns the row.
pub(crate) async fn settle_proved_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
) -> Result<bool, GelyanError> {
    if row.transport_code.as_deref() != Some(KULAMAIL_TRANSPORT) {
        return Ok(false);
    }
    let Some((id, suppressed, accepted_at)) = proof_of(tx, row.id).await? else {
        return Ok(false);
    };
    if suppressed {
        sqlx::query(
            "UPDATE email_outbox SET status = 'failed', failure_category = 'permanent',
                    failure_code = 'kulamail_suppressed', smtp_reply_code = NULL,
                    locked_job_id = NULL, locked_at = NULL
             WHERE id = $1 AND status IN ('pending', 'in_progress', 'sending', 'uncertain')",
        )
        .bind(row.id)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
        return Ok(true);
    }
    sqlx::query(
        "UPDATE email_outbox SET status = 'sent', accepted_at = LEAST($3, now()),
                provider_message_id = $2, failure_category = NULL, failure_code = NULL,
                smtp_reply_code = NULL, locked_job_id = NULL, locked_at = NULL
         WHERE id = $1 AND status <> 'sent'",
    )
    .bind(row.id)
    .bind(id)
    .bind(accepted_at)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    Ok(true)
}

async fn by_id(
    tx: &mut Transaction<'_, Postgres>,
    delivery_id: Uuid,
) -> Result<Delivery, GelyanError> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM kulamail_deliveries WHERE id = $1 FOR UPDATE"
    )))
    .bind(delivery_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)
}

/// Keep what an answer proves, on the request that was sent. Returns `false` when the answer
/// names another message than the one already known.
pub(crate) async fn record_answer_tx(
    tx: &mut Transaction<'_, Postgres>,
    delivery_id: Uuid,
    started_at: OffsetDateTime,
    result: &Result<EmailSendReceipt, EmailTransportError>,
) -> Result<bool, GelyanError> {
    let d = by_id(tx, delivery_id).await?;
    let Ok(receipt) = result else {
        return Ok(true);
    };
    let Some(id) = receipt.provider_message_id.as_deref() else {
        return Ok(true);
    };
    if d.provider_message_id
        .as_deref()
        .is_some_and(|known| known != id)
    {
        return Ok(false);
    }
    let accepted_at = receipt.accepted_at.unwrap_or(started_at);
    let later = match receipt.outcome {
        EmailReceiptOutcome::Accepted => None,
        EmailReceiptOutcome::Sent => Some((RemoteStatus::Sent, started_at)),
        EmailReceiptOutcome::Suppressed => Some((RemoteStatus::Suppressed, accepted_at)),
        // A replay tells the current state, not when it was reached. It was true when the
        // request left at the earliest: any event the provider dates after that is more recent.
        EmailReceiptOutcome::Delivered => Some((RemoteStatus::Delivered, started_at)),
        EmailReceiptOutcome::Bounced => Some((RemoteStatus::Bounced, started_at)),
        EmailReceiptOutcome::Complained => Some((RemoteStatus::Complained, started_at)),
        EmailReceiptOutcome::Failed => Some((RemoteStatus::Failed, started_at)),
        EmailReceiptOutcome::Cancelled => Some((RemoteStatus::Cancelled, started_at)),
    };
    // A blocked message was never accepted for delivery.
    let accepted = (receipt.outcome != EmailReceiptOutcome::Suppressed)
        .then_some((RemoteStatus::Accepted, accepted_at));
    for (status, occurred_at) in accepted.into_iter().chain(later) {
        let event = ProviderEvent {
            connection_id: d.connection_id,
            source: EventSource::Response,
            dedupe_key: format!("response:{id}:{}", status.as_str()),
            status,
            reason: None,
            provider_message_id: id.to_owned(),
            correlation_id: Some(d.correlation_id),
            occurred_at,
            dated: status == RemoteStatus::Accepted,
        };
        if let Some(event_id) = record_event_tx(tx, &event).await? {
            link_and_apply_tx(tx, event_id).await?;
        }
    }
    // Callbacks received before this answer are waiting for the provider id.
    link_waiting_tx(tx, d.connection_id, id).await?;
    Ok(true)
}

/// Combine the HTTP answer with what callbacks already proved, in the settling transaction.
/// The caller holds the outbox row lock and the lease of the attempt.
pub(crate) async fn settle_answer_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
    delivery_id: Uuid,
    started_at: OffsetDateTime,
    result: &Result<EmailSendReceipt, EmailTransportError>,
) -> Result<HandoffFact, GelyanError> {
    if !record_answer_tx(tx, delivery_id, started_at, result).await? {
        return Ok(HandoffFact::Unresolved {
            error: EmailTransportError::uncertain("kulamail_response_mismatch"),
            replayable: false,
        });
    }
    if let Some((id, suppressed, at)) = proof_of(tx, email_id).await? {
        return Ok(if suppressed {
            HandoffFact::Suppressed
        } else {
            HandoffFact::Accepted(Acceptance {
                provider_message_id: Some(id),
                at: Some(at),
            })
        });
    }
    let current = by_id(tx, delivery_id).await?;
    let error = match result {
        Ok(_) => EmailTransportError::uncertain("kulamail_response_mismatch"),
        Err(error) => error.clone(),
    };
    let first_attempt = current.first_attempt_at == started_at;
    // A refusal closes the request only when no earlier attempt of it is still unresolved.
    if first_attempt && error.category != EmailFailureCategory::Uncertain {
        sqlx::query(
            "UPDATE kulamail_deliveries SET outcome_open = FALSE, next_check_at = NULL WHERE id = $1",
        )
        .bind(current.id)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
        return Ok(HandoffFact::Refused(error));
    }
    // A refusal will not change by itself; only a lost or limited answer is worth repeating.
    let replayable = error.category != EmailFailureCategory::Permanent
        && current.replayable(OffsetDateTime::now_utc());
    Ok(HandoffFact::Unresolved { error, replayable })
}

async fn link_waiting_tx(
    tx: &mut Transaction<'_, Postgres>,
    connection_id: Uuid,
    provider_message_id: &str,
) -> Result<(), GelyanError> {
    let waiting: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM kulamail_events WHERE connection_id = $1 AND provider_message_id = $2
           AND delivery_id IS NULL AND test_id IS NULL ORDER BY id",
    )
    .bind(connection_id)
    .bind(provider_message_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    for id in waiting {
        link_and_apply_tx(tx, id).await?;
    }
    Ok(())
}

/// Why an operator may send a new request, or stop following a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionBasis {
    /// Checked at the provider: the earlier request was never received.
    NotReceivedByProvider,
    /// Checked at the provider: the message was sent.
    ConfirmedAtProvider,
    /// The customer was informed another way.
    HandledOtherwise,
}

impl DecisionBasis {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotReceivedByProvider => "not_received_by_provider",
            Self::ConfirmedAtProvider => "confirmed_at_provider",
            Self::HandledOtherwise => "handled_otherwise",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        [
            Self::NotReceivedByProvider,
            Self::ConfirmedAtProvider,
            Self::HandledOtherwise,
        ]
        .into_iter()
        .find(|basis| basis.as_str() == raw)
    }
}

/// The provider will never send to this address: KulaMail blocks a transactional message only
/// after a hard bounce, and that suppression cannot be removed.
pub const ADDRESS_REFUSED: [&str; 2] = ["kulamail_invalid_recipient", "kulamail_suppressed"];

#[must_use]
pub fn address_refused(failure_code: &str) -> bool {
    ADDRESS_REFUSED.contains(&failure_code)
}

/// Confirmation an operator must give before this message can be sent again, if any.
/// `new_request` tells that the operator asks for more than repeating the same request.
#[must_use]
pub fn needed_basis(
    d: &Delivery,
    failure_code: Option<&str>,
    new_request: bool,
) -> Option<DecisionBasis> {
    let same_request_possible = d.replayable(OffsetDateTime::now_utc())
        && !matches!(
            failure_code,
            Some("kulamail_request_changed" | "relay_changed")
        );
    (d.outcome_open && (new_request || !same_request_possible))
        .then_some(DecisionBasis::NotReceivedByProvider)
}

/// Check a manual retry against the last KulaMail request and record the decision.
/// Runs in the reservation transaction, which holds the outbox row lock.
pub(crate) async fn decide_retry_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    actor_id: Uuid,
    accept_relay_change: bool,
    basis: Option<DecisionBasis>,
) -> Result<(), GelyanError> {
    if row.failure_code.as_deref().is_some_and(address_refused) {
        return Err(conflict(
            "recipient_refused",
            "the provider refused this address; hand the document over another way",
        ));
    }
    let d = latest(tx, row.id, true).await?;
    let needed = d.as_ref().and_then(|d| {
        needed_basis(
            d,
            row.failure_code.as_deref(),
            accept_relay_change || basis.is_some(),
        )
    });
    if needed.is_none() && basis.is_some() {
        return Err(conflict(
            "decision_not_applicable",
            "this message does not need that confirmation",
        ));
    }
    if let Some(needed) = needed
        && basis != Some(needed)
    {
        return Err(conflict(
            "provider_outcome_unresolved",
            "check the message at the provider and confirm the outcome before sending it again",
        ));
    }
    if let Some(d) = d.filter(|d| d.outcome_open && needed.is_some()) {
        sqlx::query(
            "UPDATE kulamail_deliveries SET outcome_open = FALSE, abandoned = TRUE,
                    next_check_at = NULL WHERE id = $1",
        )
        .bind(d.id)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    }
    record_decision_tx(
        tx,
        row.id,
        actor_id,
        if needed.is_some() {
            "new_request"
        } else {
            "retry"
        },
        basis,
        accept_relay_change,
    )
    .await
}

async fn record_decision_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
    actor_id: Uuid,
    kind: &str,
    basis: Option<DecisionBasis>,
    relay_change: bool,
) -> Result<(), GelyanError> {
    sqlx::query(
        "INSERT INTO mail_delivery_decisions (email_id, actor_id, kind, basis, relay_change, seen_status)
         VALUES ($1, $2, $3, $4, $5,
                 (SELECT remote_status FROM kulamail_outcomes WHERE email_id = $1))",
    )
    .bind(email_id)
    .bind(actor_id)
    .bind(kind)
    .bind(basis.map(DecisionBasis::as_str))
    .bind(relay_change)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    Ok(())
}

/// Stop following a message that needs attention, without changing what is known about it.
/// `seen` is the revision of the detail the operator decided on: a fact learned since then is
/// shown before any decision covers it.
pub async fn close_email(
    pool: &sqlx::PgPool,
    email_id: Uuid,
    actor_id: Uuid,
    basis: DecisionBasis,
    seen: &str,
) -> Result<(), GelyanError> {
    if !matches!(
        basis,
        DecisionBasis::ConfirmedAtProvider | DecisionBasis::HandledOtherwise
    ) {
        return Err(super::invalid(
            "basis",
            "invalid_decision",
            "this reason does not close a message",
        ));
    }
    let mut tx = pool.begin().await.map_err(db)?;
    let row = crate::mail::outbox::load_row_tx(&mut tx, email_id)
        .await?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("email_outbox {email_id}"),
        })?;
    let (needs_attention, close_bases, revision): (bool, Vec<String>, String) = sqlx::query_as(
        "SELECT needs_attention, close_bases, revision FROM mail_delivery_states WHERE email_id = $1",
    )
    .bind(row.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    if revision != seen {
        return Err(conflict(
            "delivery_changed",
            "this message changed since it was displayed; read its new state first",
        ));
    }
    // A late message that is still queued needs attention, but it will be sent: not closable.
    if !needs_attention || close_bases.is_empty() {
        return Err(conflict(
            "not_closable",
            "this message does not need a decision",
        ));
    }
    if !close_bases.iter().any(|allowed| allowed == basis.as_str()) {
        return Err(conflict(
            "decision_not_applicable",
            "the facts recorded for this message contradict that reason",
        ));
    }
    record_decision_tx(&mut tx, email_id, actor_id, "close", Some(basis), false).await?;
    tx.commit().await.map_err(db)
}

/// A KulaMail attempt left `sending` by a stopped worker can be repeated with the same key.
pub(crate) async fn resumable_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
) -> Result<bool, GelyanError> {
    if row.transport_code.as_deref() != Some(KULAMAIL_TRANSPORT)
        || row.budget_used() >= row.max_attempts
    {
        return Ok(false);
    }
    Ok(latest(tx, row.id, true)
        .await?
        .is_some_and(|d| d.replayable(OffsetDateTime::now_utc())))
}

/// Key of the request digest. A plain hash would let the stored value confirm a guess about the
/// recipient or the content.
pub(crate) fn digest_key(config: &crate::config::ConfigService) -> [u8; 32] {
    config.master_key().derive_key("gelyan/kulamail-request/v1")
}
