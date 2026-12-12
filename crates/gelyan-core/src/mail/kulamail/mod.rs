//! Native KulaMail delivery (`docs/specs/kulamail-integration.md`).
//!
//! - [`client`]: the bounded HTTPS client for the published API;
//! - [`connection`]: merchant connections, their encrypted keys, tests and activation;
//! - [`transport`]: the [`gelyan_ext::EmailTransport`] adapter;
//! - [`delivery`]: the durable provider binding of an outbox row and its replay rules;
//! - [`feedback`]: signed callbacks, events and the remote state derived from them;
//! - [`reconcile`]: bounded status lookups with the optional full-access key.

pub mod client;
pub mod connection;
pub mod delivery;
pub mod feedback;
pub mod reconcile;
pub mod transport;

use std::sync::Arc;

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::config::ConfigService;

pub use client::KulamailClient;
pub use transport::KulamailEmailTransport;

/// Code of the transport in `core_mail.transport` and `email_outbox.transport_code`.
pub const KULAMAIL_TRANSPORT: &str = "kulamail";
/// Background work of the integration. Payloads carry identifiers only.
pub const JOB_TYPE_KULAMAIL_EVENT: &str = "mail.kulamail_event";
pub const JOB_TYPE_KULAMAIL_SWEEP: &str = "mail.kulamail_sweep";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Live,
    Test,
}

impl Mode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Test => "test",
        }
    }
}

/// Everything the integration needs besides the database row it works on.
#[derive(Clone)]
pub struct KulamailService {
    pub(crate) pool: PgPool,
    pub(crate) config: Arc<ConfigService>,
    pub(crate) client: KulamailClient,
    /// Demo mode refuses every operation that could reach the network.
    pub(crate) demo_mode: bool,
}

impl KulamailService {
    #[must_use]
    pub const fn new(
        pool: PgPool,
        config: Arc<ConfigService>,
        client: KulamailClient,
        demo_mode: bool,
    ) -> Self {
        Self {
            pool,
            config,
            client,
            demo_mode,
        }
    }

    #[must_use]
    pub const fn is_demo_mode(&self) -> bool {
        self.demo_mode
    }

    pub(crate) fn require_network(&self) -> Result<(), GelyanError> {
        if self.demo_mode {
            return Err(conflict(
                "demo_mode_capture_only",
                "demo mode keeps every message local",
            ));
        }
        Ok(())
    }
}

pub(crate) fn conflict(code: &str, message: &str) -> GelyanError {
    GelyanError::Conflict {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

pub(crate) fn invalid(field: &str, code: &str, message: &str) -> GelyanError {
    GelyanError::Validation {
        code: code.to_owned(),
        message: message.to_owned(),
        fields: [(field.to_owned(), vec![message.to_owned()])].into(),
    }
}

/// Database failure. The text can quote a bound value, so only its SQLSTATE is kept.
pub(crate) fn db(err: sqlx::Error) -> GelyanError {
    let code = err
        .as_database_error()
        .and_then(|e| e.code().map(std::borrow::Cow::into_owned));
    GelyanError::Internal {
        message: match code {
            Some(code) => format!("KulaMail storage failed (SQLSTATE {code})"),
            None => "KulaMail storage failed".to_owned(),
        },
    }
}
