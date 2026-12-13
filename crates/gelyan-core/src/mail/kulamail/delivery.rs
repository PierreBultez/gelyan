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
use crate::mail::outbox::EmailOutboxRow;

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
    Bound(EmailRoute),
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
    match reusable {
        Some(d) if d.outcome_open && d.request_digest.as_deref() != Some(digest.as_str()) => {
            return Ok(Binding::Refused(EmailTransportError::uncertain(
                "kulamail_request_changed",
            )));
        }
        Some(d) if d.outcome_open => {}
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
        }
        None => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO kulamail_deliveries
                    (email_id, generation, connection_id, space_id, mode, idempotency_key,
                     correlation_id, request_digest, next_check_at)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now() + interval '{FIRST_CHECK}')"
            )))
            .bind(row.id)
            .bind(generation)
            .bind(connection.connection_id)
            .bind(&connection.space_id)
            .bind(&connection.mode)
            .bind(&idempotency_key)
            .bind(correlation_id)
            .bind(&digest)
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        }
    }
    Ok(Binding::Bound(EmailRoute::with_private(
        route.relay_id().to_owned(),
        std::sync::Arc::new(BoundRoute {
            send_key: connection.send_key.clone(),
            request,
        }),
    )))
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
    Accepted(String),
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

/// Combine the HTTP answer with what callbacks already proved, in the settling transaction.
/// The caller holds the outbox row lock.
pub(crate) async fn settle_answer_tx(
    tx: &mut Transaction<'_, Postgres>,
    email_id: Uuid,
    result: &Result<EmailSendReceipt, EmailTransportError>,
) -> Result<HandoffFact, GelyanError> {
    let Some(d) = latest(tx, email_id, true).await? else {
        return Err(GelyanError::Internal {
            message: "a KulaMail handoff has no recorded request".to_owned(),
        });
    };
    if let Ok(receipt) = result
        && let Some(id) = receipt.provider_message_id.as_deref()
    {
        if d.provider_message_id
            .as_deref()
            .is_some_and(|known| known != id)
        {
            return Ok(HandoffFact::Unresolved {
                error: EmailTransportError::uncertain("kulamail_response_mismatch"),
                replayable: false,
            });
        }
        let accepted_at = receipt.accepted_at.unwrap_or_else(OffsetDateTime::now_utc);
        // The answer dates the acceptance only. A later outcome is known as of now.
        let (kind, occurred_at) = match receipt.outcome {
            EmailReceiptOutcome::Accepted => (RemoteStatus::Accepted, accepted_at),
            EmailReceiptOutcome::Suppressed => (RemoteStatus::Suppressed, accepted_at),
            EmailReceiptOutcome::Delivered => (RemoteStatus::Delivered, OffsetDateTime::now_utc()),
            EmailReceiptOutcome::Bounced => (RemoteStatus::Bounced, OffsetDateTime::now_utc()),
            EmailReceiptOutcome::Complained => {
                (RemoteStatus::Complained, OffsetDateTime::now_utc())
            }
            EmailReceiptOutcome::Failed => (RemoteStatus::Failed, OffsetDateTime::now_utc()),
            EmailReceiptOutcome::Cancelled => (RemoteStatus::Cancelled, OffsetDateTime::now_utc()),
        };
        let event = ProviderEvent {
            connection_id: d.connection_id,
            source: EventSource::Response,
            dedupe_key: format!("response:{id}:{}", kind.as_str()),
            status: kind,
            reason: None,
            provider_message_id: id.to_owned(),
            correlation_id: Some(d.correlation_id),
            occurred_at,
        };
        if let Some(event_id) = record_event_tx(tx, &event).await? {
            link_and_apply_tx(tx, event_id).await?;
        }
        // Callbacks received before this answer are waiting for the provider id.
        link_waiting_tx(tx, d.connection_id, id).await?;
    }
    let current = latest(tx, email_id, true).await?.unwrap_or(d);
    if current.remote_status.as_deref() == Some("suppressed") {
        return Ok(HandoffFact::Suppressed);
    }
    if let Some(id) = current.provider_message_id {
        return Ok(HandoffFact::Accepted(id));
    }
    let error = match result {
        Ok(_) => EmailTransportError::uncertain("kulamail_response_mismatch"),
        Err(error) => error.clone(),
    };
    let first_attempt: bool = sqlx::query_scalar(
        "SELECT d.first_attempt_at = e.last_attempt_at FROM kulamail_deliveries d
         JOIN email_outbox e ON e.id = d.email_id WHERE d.id = $1",
    )
    .bind(current.id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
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
}

/// The provider will never send to this address: KulaMail blocks a transactional message only
/// after a hard bounce, and that suppression cannot be removed.
#[must_use]
pub fn address_refused(failure_code: &str) -> bool {
    matches!(
        failure_code,
        "kulamail_invalid_recipient" | "kulamail_suppressed"
    )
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
pub async fn close_email(
    pool: &sqlx::PgPool,
    email_id: Uuid,
    actor_id: Uuid,
    basis: DecisionBasis,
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
    let needs_attention: bool =
        sqlx::query_scalar("SELECT needs_attention FROM mail_delivery_states WHERE email_id = $1")
            .bind(row.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    // A late message that is still queued needs attention, but it will be sent: not closable.
    if !needs_attention || !matches!(row.status.as_str(), "failed" | "uncertain" | "sent") {
        return Err(conflict(
            "not_closable",
            "this message does not need a decision",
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
