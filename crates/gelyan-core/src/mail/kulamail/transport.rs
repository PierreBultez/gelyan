//! [`EmailTransport`] adapter over the KulaMail API.

use std::sync::Arc;

use async_trait::async_trait;
use gelyan_ext::{EmailMessage, EmailRoute, EmailSendReceipt, EmailTransport, EmailTransportError};
use gelyan_types::Scope;
use uuid::Uuid;

use super::client::{CallError, CallOutcome, PreparedSend};
use super::connection::{TEST_SPACE_REFUSED, active_for_store, refuses_key};
use super::{KULAMAIL_TRANSPORT, KulamailService, Mode};

/// Connection selected for one attempt. The key stays in memory.
pub(crate) struct ConnectionRoute {
    pub connection_id: Uuid,
    pub space_id: String,
    pub mode: String,
    pub send_key: String,
    pub key_revision: i32,
}

/// The same connection once the attempt is recorded, with the exact request to send.
pub(crate) struct BoundRoute {
    /// Mode of the connection that this request belongs to, active or not.
    pub mode: String,
    pub send_key: String,
    pub connection_id: Uuid,
    pub key_revision: i32,
    pub request: PreparedSend,
}

#[must_use]
pub(crate) fn relay_id(connection_id: Uuid) -> String {
    format!("{KULAMAIL_TRANSPORT}:{connection_id}")
}

pub struct KulamailEmailTransport {
    service: Arc<KulamailService>,
}

impl KulamailEmailTransport {
    #[must_use]
    pub const fn new(service: Arc<KulamailService>) -> Self {
        Self { service }
    }

    /// A key refused during a real sending proves no sender any more, as in a test. The answer
    /// itself matters more: a failure here is logged and never hides it.
    async fn refuse_key(&self, bound: &BoundRoute) {
        if let Err(err) = sqlx::query(
            "UPDATE kulamail_connections SET refused_key_revision = $2
             WHERE id = $1 AND send_key_revision = $2 AND status <> 'retired'",
        )
        .bind(bound.connection_id)
        .bind(bound.key_revision)
        .execute(&self.service.pool)
        .await
        {
            tracing::error!(connection_id = %bound.connection_id, error = %err,
                "the refused KulaMail key could not be recorded");
        }
    }

    /// Last barrier before a customer message: a copied or reopened shop may still hold an active
    /// test space, or a request first made through one.
    fn require_real_space(&self, mode: &str) -> Result<(), EmailTransportError> {
        if mode == Mode::Test.as_str() && !self.service.config.kulamail_test_spaces() {
            return Err(EmailTransportError::permanent(TEST_SPACE_REFUSED));
        }
        Ok(())
    }
}

#[async_trait]
impl EmailTransport for KulamailEmailTransport {
    fn code(&self) -> &'static str {
        KULAMAIL_TRANSPORT
    }

    async fn resolve_route(&self, scope: Scope) -> Result<EmailRoute, EmailTransportError> {
        let Scope::Store(store_id) = scope else {
            return Err(EmailTransportError::permanent("config_invalid"));
        };
        let route = active_for_store(&self.service, store_id)
            .await
            .map_err(|_| EmailTransportError::transient("config_unavailable"))?
            .ok_or(EmailTransportError::permanent("kulamail_not_connected"))?;
        self.require_real_space(&route.mode)?;
        Ok(EmailRoute::with_private(
            relay_id(route.connection_id),
            Arc::new(route),
        ))
    }

    /// Accepts only a route bound by [`super::delivery::bind_attempt_tx`]: no request leaves
    /// before its idempotency key is durable.
    async fn send(
        &self,
        route: &EmailRoute,
        _message: &EmailMessage,
    ) -> Result<EmailSendReceipt, EmailTransportError> {
        if self.service.demo_mode {
            return Err(EmailTransportError::permanent("demo_mode_capture_only"));
        }
        let bound = route
            .private::<BoundRoute>()
            .ok_or(EmailTransportError::permanent("route_mismatch"))?;
        self.require_real_space(&bound.mode)?;
        match self
            .service
            .client
            .send(&bound.send_key, &bound.request)
            .await
        {
            Ok(accepted) => Ok(EmailSendReceipt {
                provider_message_id: Some(accepted.id),
                outcome: accepted.outcome,
                accepted_at: Some(accepted.created_at),
            }),
            Err(err) => {
                if refuses_key(err.code) {
                    self.refuse_key(bound).await;
                }
                Err(transport_error(err))
            }
        }
    }
}

fn transport_error(err: CallError) -> EmailTransportError {
    let mapped = match err.outcome {
        CallOutcome::NotProcessed | CallOutcome::Limited => {
            EmailTransportError::transient(err.code)
        }
        CallOutcome::Refused => EmailTransportError::permanent(err.code),
        CallOutcome::Unknown => EmailTransportError::uncertain(err.code),
    }
    .with_retry_after(err.retry_after_seconds);
    match err.status {
        Some(status) => mapped.with_reply_code(status),
        None => mapped,
    }
}
