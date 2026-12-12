//! P1.3c — data subject rights (GDPR Arts. 12, 15, 17, 19 and 20) and the restricted archive.
//!
//! - **Intake**: a guest or account holder files `access`, `portability` and/or `erasure` with a
//!   reply address. The answer is the same whatever exists. Receipt and the one-month response
//!   deadline are stamped by PostgreSQL.
//! - **Verification**: a 30-minute, single-use capability link proves control of the address.
//!   The link opens a neutral page; only an explicit confirmation consumes it. A privacy
//!   handler can verify through an assisted route instead, recording proportionate evidence.
//! - **Linkage**: records are linked within the request's channel. The verified address alone
//!   never attributes a guest order: the name or an order reference must also match, otherwise
//!   a handler decides.
//! - **Execution**: only a privacy handler (dedicated grant, channel-scoped) exports or erases.
//!   Exports are private, 24-hour, `no-store` downloads. Erasure runs in one SQL transaction
//!   and restricts the records the law requires us to keep.
//! - **Archive and disposal**: see [`disposal`]. Ordinary `gelyan_app` reads never see a
//!   restricted order (row-level security, migration 19, P1.3c 1/4).

mod capability;
pub mod disposal;
pub mod export;
pub mod handling;

use std::collections::BTreeMap;

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

pub use capability::{CapabilityKey, CapabilityPurpose};

use crate::mail::{
    EmailIntent, EmailTemplateId,
    outbox::{RecipientRole, stable_message_id},
    render::format_datetime_display,
    settings::{is_valid_email, parse_trusted_origin},
};
use crate::withdrawals::{bounded, default_store};

/// Lifetime of an emailed verification link (spec §3, proposed default).
pub const VERIFICATION_TTL_MINUTES: i64 = 30;
/// Lifetime of a privacy export download (spec §3, proposed default).
pub const EXPORT_TTL_HOURS: i64 = 24;

/// A right the person exercises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyRight {
    Access,
    Portability,
    Erasure,
}

impl PrivacyRight {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Access => "access",
            Self::Portability => "portability",
            Self::Erasure => "erasure",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "access" => Some(Self::Access),
            "portability" => Some(Self::Portability),
            "erasure" => Some(Self::Erasure),
            _ => None,
        }
    }
}

/// What a person files from the storefront (or a handler on their behalf).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PrivacyRequestInput {
    pub rights: Vec<PrivacyRight>,
    pub given_name: String,
    pub family_name: String,
    pub reply_email: String,
    pub order_references: Option<String>,
    pub details: Option<String>,
}

pub(crate) fn invalid(field: &str) -> GelyanError {
    GelyanError::Validation {
        code: "invalid_privacy_request".to_owned(),
        message: "a privacy request field is invalid".to_owned(),
        fields: BTreeMap::from([(field.to_owned(), vec!["invalid value".to_owned()])]),
    }
}

impl PrivacyRequestInput {
    pub(crate) fn validate(&self) -> Result<Vec<String>, GelyanError> {
        let mut rights: Vec<PrivacyRight> = self.rights.clone();
        rights.sort();
        rights.dedup();
        if rights.is_empty() || rights.len() != self.rights.len() {
            return Err(invalid("rights"));
        }
        for (field, value) in [
            ("given_name", &self.given_name),
            ("family_name", &self.family_name),
        ] {
            if !bounded(value, 100, false) {
                return Err(invalid(field));
            }
        }
        if self.reply_email.len() > 254
            || self.reply_email.trim() != self.reply_email
            || !is_valid_email(&self.reply_email)
            || self.reply_email.parse::<lettre::Address>().is_err()
        {
            return Err(invalid("reply_email"));
        }
        if self
            .order_references
            .as_ref()
            .is_some_and(|v| !bounded(v, 500, true))
        {
            return Err(invalid("order_references"));
        }
        if self
            .details
            .as_ref()
            .is_some_and(|v| !bounded(v, 2000, true))
        {
            return Err(invalid("details"));
        }
        Ok(rights.iter().map(|r| r.as_str().to_owned()).collect())
    }
}

/// The generic acknowledgment: identical whether or not any record exists.
#[derive(Debug, Clone, Serialize)]
pub struct Acknowledgement {
    #[serde(with = "time::serde::rfc3339")]
    pub received_at: OffsetDateTime,
    pub received_at_display: String,
    #[serde(with = "time::serde::rfc3339")]
    pub response_due_at: OffsetDateTime,
    pub response_due_display: String,
    pub verification_minutes: i64,
}

/// Map a PostgreSQL failure without echoing its diagnostic (it may carry personal data).
pub(crate) fn db_error(err: sqlx::Error) -> GelyanError {
    if let sqlx::Error::Database(db) = &err {
        match db.code().as_deref() {
            Some("42501") => {
                return GelyanError::NotFound {
                    resource: "privacy request".to_owned(),
                };
            }
            Some("P0002") => {
                return GelyanError::NotFound {
                    resource: "record".to_owned(),
                };
            }
            Some("55000") => {
                return GelyanError::Conflict {
                    code: "privacy_request_not_ready".to_owned(),
                    message: "the request is not in a state that allows this action".to_owned(),
                };
            }
            Some("23514") => {
                return GelyanError::Conflict {
                    code: "privacy_transition_refused".to_owned(),
                    message: "the database refused this change".to_owned(),
                };
            }
            Some("22023") => {
                return GelyanError::Validation {
                    code: "invalid_privacy_action".to_owned(),
                    message: "the action parameters are invalid".to_owned(),
                    fields: BTreeMap::new(),
                };
            }
            _ => {}
        }
    }
    tracing::error!(error_kind = ?std::mem::discriminant(&err), "privacy database operation failed");
    GelyanError::Internal {
        message: "privacy database operation failed".to_owned(),
    }
}

pub(crate) fn unavailable() -> GelyanError {
    GelyanError::ServiceUnavailable {
        message: "privacy request intake is unavailable".to_owned(),
    }
}

/// The capability link is unknown, used, superseded or expired (one generic answer).
pub(crate) fn link_unavailable() -> GelyanError {
    GelyanError::Conflict {
        code: "privacy_link_unavailable".to_owned(),
        message: "this link is no longer valid; file a new request or ask for a new link"
            .to_owned(),
    }
}

pub(crate) struct Scope {
    pub legal_entity_id: Uuid,
    pub channel_id: Uuid,
    pub store_id: Uuid,
    pub origin: String,
    pub timezone: String,
}

pub(crate) async fn begin_archive_work(
    tx: &mut Transaction<'_, Postgres>,
    target: Uuid,
    kind: &str,
    purpose: &str,
    actor: Option<Uuid>,
) -> Result<(), GelyanError> {
    let can_open: bool = sqlx::query_scalar(
        "SELECT has_function_privilege('privacy_begin_archive_target(uuid,text,text,uuid)', 'EXECUTE')",
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    if can_open {
        sqlx::query("SELECT privacy_begin_archive_target($1, $2, $3, $4)")
            .bind(target)
            .bind(kind)
            .bind(purpose)
            .bind(actor)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

/// Open a new verification challenge and queue its message in the caller's transaction.
pub(crate) async fn issue_challenge_tx(
    tx: &mut Transaction<'_, Postgres>,
    request_id: Uuid,
    scope: &Scope,
    reply_email: &str,
) -> Result<Uuid, GelyanError> {
    sqlx::query(
        "UPDATE privacy_verification_challenges SET superseded_at = transaction_timestamp()
         WHERE request_id = $1 AND consumed_at IS NULL AND superseded_at IS NULL",
    )
    .bind(request_id)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    let challenge_id: Uuid = sqlx::query_scalar(
        "INSERT INTO privacy_verification_challenges (request_id, expires_at)
         VALUES ($1, transaction_timestamp() + interval '30 minutes') RETURNING id",
    )
    .bind(request_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    enqueue_privacy_mail_tx(
        tx,
        EmailTemplateId::PrivacyVerification,
        scope,
        reply_email,
        json!({ "privacy_request_id": request_id, "challenge_id": challenge_id }),
        challenge_id,
    )
    .await?;
    Ok(challenge_id)
}

pub(crate) async fn enqueue_privacy_mail_tx(
    tx: &mut Transaction<'_, Postgres>,
    template: EmailTemplateId,
    scope: &Scope,
    reply_email: &str,
    payload: serde_json::Value,
    event_id: Uuid,
) -> Result<(), GelyanError> {
    crate::mail::enqueue_email_tx(
        tx,
        &EmailIntent {
            template,
            recipient_role: RecipientRole::PrivacyRequester,
            recipient_email: reply_email.to_owned(),
            legal_entity_id: scope.legal_entity_id,
            channel_id: scope.channel_id,
            store_id: scope.store_id,
            payload,
            event_id,
            message_id: stable_message_id(
                template.as_str().replace('_', "-").as_str(),
                event_id,
                &scope.origin,
            ),
        },
    )
    .await?;
    Ok(())
}

pub(crate) async fn scope_of_store(
    db: impl sqlx::PgExecutor<'_>,
    store_id: Uuid,
) -> Result<Scope, GelyanError> {
    let row: Option<(Uuid, Uuid, String, String)> = sqlx::query_as(
        "SELECT c.legal_entity_id, c.id, s.base_url, le.timezone
         FROM stores s JOIN channels c ON c.id = s.channel_id
         JOIN legal_entities le ON le.id = c.legal_entity_id WHERE s.id = $1",
    )
    .bind(store_id)
    .fetch_optional(db)
    .await
    .map_err(db_error)?;
    let (legal_entity_id, channel_id, base_url, timezone) = row.ok_or_else(unavailable)?;
    Ok(Scope {
        legal_entity_id,
        channel_id,
        store_id,
        origin: parse_trusted_origin(&base_url).map_err(|_| unavailable())?,
        timezone,
    })
}

pub(crate) async fn insert_request_tx(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    rights: &[String],
    input: &PrivacyRequestInput,
    origin: &str,
    filed_by: Option<Uuid>,
) -> Result<(Uuid, OffsetDateTime, OffsetDateTime), GelyanError> {
    sqlx::query_as(
        "INSERT INTO privacy_requests (legal_entity_id, channel_id, store_id, rights, origin, filed_by,
             given_name, family_name, reply_email, order_references, details, response_due_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, transaction_timestamp())
         RETURNING id, received_at, response_due_at",
    )
    .bind(scope.legal_entity_id)
    .bind(scope.channel_id)
    .bind(scope.store_id)
    .bind(rights)
    .bind(origin)
    .bind(filed_by)
    .bind(input.given_name.trim())
    .bind(input.family_name.trim())
    .bind(&input.reply_email)
    .bind(input.order_references.as_deref().map(str::trim))
    .bind(input.details.as_deref().map(str::trim))
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)
}

/// The store that receives requests from the first-party storefront (as for withdrawals: the
/// server's default active store; neither the body nor the Host header chooses the scope).
pub async fn default_intake_store_id(pool: &PgPool) -> Result<Option<Uuid>, GelyanError> {
    Ok(default_store(pool)
        .await?
        .filter(|s| parse_trusted_origin(&s.base_url).is_ok())
        .map(|s| s.store_id))
}

/// File a request from the storefront. Always the same acknowledgment: no lookup happens here.
pub async fn submit_request(
    pool: &PgPool,
    input: PrivacyRequestInput,
) -> Result<Acknowledgement, GelyanError> {
    let store_id = default_intake_store_id(pool)
        .await?
        .ok_or_else(unavailable)?;
    submit_request_for_store(pool, input, store_id).await
}

/// Resolve a storefront origin only against the merchant's persisted active stores.
pub async fn intake_store_for_origin(pool: &PgPool, origin: &str) -> Result<Uuid, GelyanError> {
    let origin = parse_trusted_origin(origin).map_err(|_| unavailable())?;
    let stores: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT s.id, s.channel_id, s.base_url FROM stores s JOIN channels c ON c.id = s.channel_id
         WHERE s.is_active AND c.is_active ORDER BY s.is_default DESC, s.created_at, s.id",
    )
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    let mut matching = stores
        .into_iter()
        .filter(|(_, _, base)| parse_trusted_origin(base).is_ok_and(|base| base == origin));
    let (id, channel, _) = matching.next().ok_or_else(unavailable)?;
    if matching.any(|(_, other, _)| other != channel) {
        return Err(unavailable());
    }
    Ok(id)
}

pub async fn submit_request_for_store(
    pool: &PgPool,
    input: PrivacyRequestInput,
    store_id: Uuid,
) -> Result<Acknowledgement, GelyanError> {
    let rights = input.validate()?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let scope = scope_of_store(&mut *tx, store_id).await?;
    let (request_id, received_at, response_due_at) =
        insert_request_tx(&mut tx, &scope, &rights, &input, "storefront", None).await?;
    issue_challenge_tx(&mut tx, request_id, &scope, &input.reply_email).await?;
    sqlx::query(
        "INSERT INTO privacy_audit_events (request_id, action) VALUES ($1, 'request_received')",
    )
    .bind(request_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Acknowledgement {
        received_at,
        received_at_display: format_datetime_display(received_at, &scope.timezone),
        response_due_at,
        response_due_display: format_datetime_display(response_due_at, &scope.timezone),
        verification_minutes: VERIFICATION_TTL_MINUTES,
    })
}

/// Result of an explicit confirmation on the neutral verification page.
#[derive(Debug, Clone, Serialize)]
pub struct VerificationOutcome {
    pub status: &'static str,
}

/// Consume a verification challenge after the person explicitly confirmed it.
pub async fn confirm_verification(
    pool: &PgPool,
    key: &CapabilityKey,
    token: &str,
) -> Result<VerificationOutcome, GelyanError> {
    let challenge_id = key
        .open(CapabilityPurpose::Verify, token)
        .ok_or_else(link_unavailable)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    // Take the request lock before the challenge lock, as resend and assisted verification do.
    let request_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT p.id FROM privacy_requests p JOIN privacy_verification_challenges c ON c.request_id = p.id
         WHERE c.id = $1 AND p.status = 'received' AND p.disposed_at IS NULL FOR UPDATE OF p",
    )
    .bind(challenge_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some(request_id) = request_id else {
        return Err(link_unavailable());
    };
    let consumed = sqlx::query(
        "UPDATE privacy_verification_challenges SET consumed_at = clock_timestamp()
         WHERE id = $1 AND consumed_at IS NULL AND superseded_at IS NULL
           AND expires_at > clock_timestamp()",
    )
    .bind(challenge_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| {
        if error
            .as_database_error()
            .and_then(|db| db.code())
            .as_deref()
            == Some("23514")
        {
            link_unavailable()
        } else {
            db_error(error)
        }
    })?
    .rows_affected();
    if consumed != 1 {
        return Err(link_unavailable());
    }
    mark_verified_tx(&mut tx, request_id, "email_link", None, None).await?;
    sqlx::query(
        "INSERT INTO privacy_audit_events (request_id, action, target_type, target_id)
         VALUES ($1, 'verified_by_email_link', 'challenge', $2)",
    )
    .bind(request_id)
    .bind(challenge_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(VerificationOutcome { status: "verified" })
}

/// Record verification and link the candidate records within the request's channel.
pub(crate) async fn mark_verified_tx(
    tx: &mut Transaction<'_, Postgres>,
    request_id: Uuid,
    method: &str,
    evidence: Option<&str>,
    actor: Option<Uuid>,
) -> Result<String, GelyanError> {
    sqlx::query(
        "UPDATE privacy_requests SET status = 'verified', verified_at = transaction_timestamp(),
                verification_method = $2, verification_evidence = $3, verified_by = $4,
                reply_verified_at = CASE WHEN $2 = 'email_link' THEN clock_timestamp() ELSE reply_verified_at END,
                revision = revision + 1
         WHERE id = $1 AND status = 'received'",
    )
    .bind(request_id)
    .bind(method)
    .bind(evidence)
    .bind(actor)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE privacy_verification_challenges SET superseded_at = transaction_timestamp()
         WHERE request_id = $1 AND consumed_at IS NULL AND superseded_at IS NULL",
    )
    .bind(request_id)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    let identity: String = sqlx::query_scalar("SELECT privacy_link_records($1)")
        .bind(request_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    sqlx::query(
        "UPDATE privacy_requests SET identity_status = $2, revision = revision + 1 WHERE id = $1",
    )
    .bind(request_id)
    .bind(&identity)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(identity)
}
