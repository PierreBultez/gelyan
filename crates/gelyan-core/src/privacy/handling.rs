//! Privacy handler queue and audited actions (`/api/admin/v1/privacy/*`).
//!
//! Every action requires an active `privacy_access_grants` row for the request's channel
//! (`privacy_handler_can`), takes the request's `revision` for optimistic concurrency and
//! writes `privacy_audit_events`. Filing, verification, execution (export, erasure) and the
//! response (fulfilled, partial, refused) are separate steps.

use std::sync::LazyLock;

use gelyan_types::GelyanError;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool, Postgres, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::{
    PrivacyRequestInput, Scope, db_error, enqueue_privacy_mail_tx, insert_request_tx, invalid,
    issue_challenge_tx, mark_verified_tx, scope_of_store,
};
use crate::mail::{
    EmailTemplateId, MailTemplateVariant, MailTemplates, kulamail::delivery::DecisionBasis,
    render::format_datetime_display,
};
use crate::withdrawals::bounded;

static TEMPLATES: LazyLock<MailTemplates> = LazyLock::new(MailTemplates::new);

/// The authenticated actor of a privacy action.
#[derive(Debug, Clone, Copy)]
pub struct Handler {
    pub admin_id: Uuid,
}

fn stale() -> GelyanError {
    GelyanError::Conflict {
        code: "privacy_request_changed".to_owned(),
        message: "the request changed since it was displayed; reload it".to_owned(),
    }
}

fn not_found() -> GelyanError {
    GelyanError::NotFound {
        resource: "privacy request".to_owned(),
    }
}

fn require_text(field: &str, value: &str, max: usize) -> Result<String, GelyanError> {
    if bounded(value, max, true) {
        Ok(value.trim().to_owned())
    } else {
        Err(invalid(field))
    }
}

/// Does the admin hold a privacy grant at all (any channel)?
pub async fn is_privacy_handler(pool: &PgPool, admin_id: Uuid) -> Result<bool, GelyanError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM privacy_access_grants g JOIN admin_users a ON a.id = g.admin_user_id
                        WHERE g.admin_user_id = $1 AND g.revoked_at IS NULL AND a.is_active)",
    )
    .bind(admin_id)
    .fetch_one(pool)
    .await
    .map_err(db_error)
}

/// Mask an address for queues: `l•••@example.org`.
#[must_use]
pub fn mask_email(email: &str) -> String {
    match email.split_once('@') {
        Some((local, domain)) => {
            let first: String = local.chars().take(1).collect();
            format!("{first}•••@{domain}")
        }
        None => "•••".to_owned(),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestSummary {
    pub id: Uuid,
    pub rights: Vec<String>,
    pub origin: String,
    pub status: String,
    pub identity_status: String,
    pub masked_email: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub received_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub due_at: OffsetDateTime,
    pub extended: bool,
    pub overdue: bool,
    pub erasure_executed: bool,
    pub disposed: bool,
}

fn summary_from_row(r: &sqlx::postgres::PgRow) -> Result<RequestSummary, GelyanError> {
    let email: Option<String> = r.try_get("reply_email").map_err(db_error)?;
    Ok(RequestSummary {
        id: r.try_get("id").map_err(db_error)?,
        rights: r.try_get("rights").map_err(db_error)?,
        origin: r.try_get("origin").map_err(db_error)?,
        status: r.try_get("status").map_err(db_error)?,
        identity_status: r.try_get("identity_status").map_err(db_error)?,
        masked_email: email.as_deref().map(mask_email),
        received_at: r.try_get("received_at").map_err(db_error)?,
        due_at: r.try_get("due_at").map_err(db_error)?,
        extended: r.try_get("extended").map_err(db_error)?,
        overdue: r.try_get("overdue").map_err(db_error)?,
        erasure_executed: r.try_get("erasure_executed").map_err(db_error)?,
        disposed: r.try_get("disposed").map_err(db_error)?,
    })
}

const SUMMARY_COLUMNS: &str =
    "p.id, p.rights, p.origin, p.status, p.identity_status, p.reply_email,
    p.received_at, privacy_effective_due_at(p.id, p.response_due_at, p.extended_due_at) AS due_at,
    p.extended_due_at IS NOT NULL AS extended,
    (p.closed_at IS NULL AND privacy_effective_due_at(p.id, p.response_due_at, p.extended_due_at)
         < statement_timestamp()) AS overdue,
    p.erasure_executed_at IS NOT NULL AS erasure_executed, p.disposed_at IS NOT NULL AS disposed";

/// Queue filter.
#[derive(Debug, Clone, Default)]
pub struct QueueFilter {
    pub status: Option<String>,
    pub open_only: bool,
    pub offset: i64,
}

pub async fn list_requests(
    pool: &PgPool,
    handler: Handler,
    filter: &QueueFilter,
) -> Result<Vec<RequestSummary>, GelyanError> {
    if let Some(status) = &filter.status
        && ![
            "received",
            "verified",
            "fulfilled",
            "partially_fulfilled",
            "refused",
        ]
        .contains(&status.as_str())
    {
        return Err(invalid("status"));
    }
    if !(0..=100_000).contains(&filter.offset) {
        return Err(invalid("offset"));
    }
    let rows = sqlx::query(AssertSqlSafe(format!(
        "SELECT {SUMMARY_COLUMNS} FROM privacy_requests p
         WHERE privacy_handler_can($1, p.channel_id)
           AND ($2::text IS NULL OR p.status = $2)
           AND (NOT $3 OR p.closed_at IS NULL)
         ORDER BY (p.closed_at IS NULL) DESC, due_at, p.id
         LIMIT 50 OFFSET $4"
    )))
    .bind(handler.admin_id)
    .bind(&filter.status)
    .bind(filter.open_only)
    .bind(filter.offset)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    rows.iter().map(summary_from_row).collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct RecordView {
    pub record_type: String,
    pub record_id: Uuid,
    pub basis: String,
    pub decision: String,
    pub note: Option<String>,
    pub label: Option<String>,
    pub holder_name: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub occurred_at: Option<OffsetDateTime>,
    pub archived: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportView {
    pub id: Uuid,
    pub scope: String,
    pub format_version: String,
    pub byte_size: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    pub download_count: i32,
    pub available: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub deleted_at: Option<OffsetDateTime>,
    pub delete_failure_code: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditView {
    pub action: String,
    pub actor_name: Option<String>,
    pub target_type: Option<String>,
    pub purpose: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub recorded_at: OffsetDateTime,
}

#[derive(Debug, Clone, Serialize)]
pub struct NoticeView {
    pub recipient: String,
    pub action: String,
    pub note: String,
    #[serde(with = "time::serde::rfc3339")]
    pub recorded_at: OffsetDateTime,
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageView {
    pub id: Uuid,
    pub kind: String,
    pub subject: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub delivery_status: Option<String>,
    /// Reported by a test space: no real mailbox was reached.
    pub simulated: bool,
    /// It did not leave, or perhaps not: [`retry_message`] accepts it. An expired link needs a new
    /// export instead.
    pub can_retry: bool,
}

/// One request made to KulaMail for a message about this person, to name it in an erasure
/// instruction. For the handler only: the export never contains it.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ProviderReferenceView {
    /// Template of the message.
    pub message: String,
    pub space_name: String,
    pub sent_at: OffsetDateTime,
    /// `None` when KulaMail never gave it: the tracking tag then finds the message, if it exists.
    pub provider_message_id: Option<String>,
    pub tracking_tag: Uuid,
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestDetail {
    pub summary: RequestSummary,
    pub revision: i32,
    /// The original deadline applies: the notice of the extension was refused, blocked, uncertain,
    /// late or only simulated, and no other notice given in time is recorded.
    pub extension_notice_refused: bool,
    /// The original deadline applies for now: the notice is on its way and may still arrive in time.
    pub extension_notice_pending: bool,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub reply_email: Option<String>,
    pub order_references: Option<String>,
    pub details: Option<String>,
    pub extension_reason: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub verified_at: Option<OffsetDateTime>,
    pub verification_method: Option<String>,
    pub reply_verified: bool,
    pub verification_evidence: Option<String>,
    pub outcome_reason: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub closed_at: Option<OffsetDateTime>,
    pub erasure_summary: Option<Value>,
    pub retention: Value,
    pub records: Vec<RecordView>,
    pub exports: Vec<ExportView>,
    pub messages: Vec<MessageView>,
    pub provider_references: Vec<ProviderReferenceView>,
    pub notices: Vec<NoticeView>,
    pub audit: Vec<AuditView>,
}

pub async fn get_request(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
) -> Result<RequestDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let row = sqlx::query(AssertSqlSafe(format!(
        "SELECT {SUMMARY_COLUMNS}, p.revision, p.given_name, p.family_name, p.order_references,
                p.details, p.extension_reason, p.verified_at, p.verification_method,
                p.verification_evidence, p.outcome_reason, p.closed_at, p.erasure_summary,
                p.reply_verified_at IS NOT NULL AS reply_verified
         FROM privacy_requests p WHERE p.id = $1 AND privacy_handler_can($2, p.channel_id)"
    )))
    .bind(id)
    .bind(handler.admin_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(not_found)?;
    let summary = summary_from_row(&row)?;
    let records = sqlx::query("SELECT * FROM privacy_request_record_view($1, $2)")
        .bind(id)
        .bind(handler.admin_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?
        .iter()
        .map(|r| {
            Ok(RecordView {
                record_type: r.try_get("record_type").map_err(db_error)?,
                record_id: r.try_get("record_id").map_err(db_error)?,
                basis: r.try_get("basis").map_err(db_error)?,
                decision: r.try_get("decision").map_err(db_error)?,
                note: r.try_get("note").map_err(db_error)?,
                label: r.try_get("label").map_err(db_error)?,
                holder_name: r.try_get("holder_name").map_err(db_error)?,
                occurred_at: r.try_get("occurred_at").map_err(db_error)?,
                archived: r.try_get("archived").map_err(db_error)?,
            })
        })
        .collect::<Result<Vec<_>, GelyanError>>()?;
    let retention: Value = sqlx::query_scalar("SELECT privacy_retention_summary($1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    let exports = sqlx::query(
        "SELECT id, scope, format_version, byte_size, created_at, expires_at, download_count,
                (revoked_at IS NULL AND deleted_at IS NULL AND expires_at > clock_timestamp()) AS available,
                deleted_at, delete_failure_code
         FROM privacy_exports WHERE request_id = $1 AND ready_at IS NOT NULL ORDER BY created_at",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?
    .iter()
    .map(|r| {
        Ok(ExportView {
            id: r.try_get("id").map_err(db_error)?,
            scope: r.try_get("scope").map_err(db_error)?,
            format_version: r.try_get("format_version").map_err(db_error)?,
            byte_size: r.try_get("byte_size").map_err(db_error)?,
            created_at: r.try_get("created_at").map_err(db_error)?,
            expires_at: r.try_get("expires_at").map_err(db_error)?,
            download_count: r.try_get("download_count").map_err(db_error)?,
            available: r.try_get("available").map_err(db_error)?,
            deleted_at: r.try_get("deleted_at").map_err(db_error)?,
            delete_failure_code: r.try_get("delete_failure_code").map_err(db_error)?,
        })
    })
    .collect::<Result<Vec<_>, GelyanError>>()?;
    let messages = sqlx::query(
        "SELECT m.id, m.kind, m.subject, m.created_at, s.state AS delivery_status,
                COALESCE(s.simulated, FALSE) AS simulated,
                COALESCE(e.status IN ('failed', 'uncertain') AND r.recipient_email IS NOT NULL
                         AND NOT COALESCE(e.failure_code = ANY($2), FALSE)
                         AND (m.export_id IS NULL OR EXISTS (
                             SELECT 1 FROM privacy_exports x WHERE x.id = m.export_id AND x.deleted_at IS NULL
                               AND x.revoked_at IS NULL AND x.expires_at > now())), FALSE) AS can_retry
         FROM privacy_messages m
         LEFT JOIN email_outbox e ON e.payload ->> 'privacy_message_id' = m.id::text
         LEFT JOIN email_outbox_recipients r ON r.email_id = e.id
         LEFT JOIN mail_delivery_states s ON s.email_id = e.id
         WHERE m.request_id = $1 ORDER BY m.created_at",
    )
    .bind(id)
    .bind(crate::mail::kulamail::delivery::ADDRESS_REFUSED.as_slice())
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?
    .iter()
    .map(|r| {
        Ok(MessageView {
            id: r.try_get("id").map_err(db_error)?,
            kind: r.try_get("kind").map_err(db_error)?,
            subject: r.try_get("subject").map_err(db_error)?,
            created_at: r.try_get("created_at").map_err(db_error)?,
            delivery_status: r.try_get("delivery_status").map_err(db_error)?,
            simulated: r.try_get("simulated").map_err(db_error)?,
            can_retry: r.try_get("can_retry").map_err(db_error)?,
        })
    })
    .collect::<Result<Vec<_>, GelyanError>>()?;
    let notices = sqlx::query(
        "SELECT recipient, action, note, recorded_at FROM privacy_recipient_notices
         WHERE request_id = $1 ORDER BY recorded_at",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?
    .iter()
    .map(|r| {
        Ok(NoticeView {
            recipient: r.try_get("recipient").map_err(db_error)?,
            action: r.try_get("action").map_err(db_error)?,
            note: r.try_get("note").map_err(db_error)?,
            recorded_at: r.try_get("recorded_at").map_err(db_error)?,
        })
    })
    .collect::<Result<Vec<_>, GelyanError>>()?;
    let audit = sqlx::query(
        "SELECT e.action, a.first_name || ' ' || a.last_name AS actor_name, e.target_type,
                e.purpose, e.recorded_at
         FROM privacy_audit_events e LEFT JOIN admin_users a ON a.id = e.actor_id
         WHERE e.request_id = $1 ORDER BY e.recorded_at, e.id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?
    .iter()
    .map(|r| {
        Ok(AuditView {
            action: r.try_get("action").map_err(db_error)?,
            actor_name: r.try_get("actor_name").map_err(db_error)?,
            target_type: r.try_get("target_type").map_err(db_error)?,
            purpose: r.try_get("purpose").map_err(db_error)?,
            recorded_at: r.try_get("recorded_at").map_err(db_error)?,
        })
    })
    .collect::<Result<Vec<_>, GelyanError>>()?;
    // Same messages as the export, plus those of the request itself, one line per request made.
    let provider_references: Vec<ProviderReferenceView> = sqlx::query_as(
        "SELECT e.template_id AS message, c.space_name, d.first_attempt_at AS sent_at,
                d.provider_message_id, d.correlation_id AS tracking_tag
         FROM email_outbox e JOIN kulamail_deliveries d ON d.email_id = e.id
         JOIN kulamail_connections c ON c.id = d.connection_id
         WHERE e.payload ->> 'privacy_request_id' = $1::text
            OR EXISTS (SELECT 1 FROM privacy_request_records r
                       WHERE r.request_id = $1 AND r.decision = 'included'
                         AND ((r.record_type = 'order' AND e.payload ->> 'order_id' = r.record_id::text)
                           OR (r.record_type = 'withdrawal' AND e.payload ->> 'withdrawal_id' = r.record_id::text)))
         ORDER BY d.first_attempt_at, d.id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    // The deadline in force comes from the same function as the list and the reminders.
    let (extension_notice_refused, extension_notice_pending): (bool, bool) = sqlx::query_as(
        "SELECT COALESCE(waiting AND NOT on_its_way, FALSE), COALESCE(waiting AND on_its_way, FALSE)
         FROM (SELECT p.extended_due_at IS NOT NULL AND p.closed_at IS NULL
                      AND privacy_effective_due_at(p.id, p.response_due_at, p.extended_due_at)
                          = p.response_due_at AS waiting,
                      p.response_due_at > now() AND EXISTS (
                          SELECT 1 FROM privacy_messages m
                          JOIN email_outbox e ON e.payload ->> 'privacy_message_id' = m.id::text
                          JOIN mail_delivery_states s ON s.email_id = e.id
                          WHERE m.request_id = p.id AND m.kind = 'extension'
                            AND s.state IN ('waiting', 'sending', 'accepted', 'sent', 'delayed')) AS on_its_way
               FROM privacy_requests p WHERE p.id = $1) notice",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "INSERT INTO privacy_audit_events (request_id, actor_id, action) VALUES ($1, $2, 'request_viewed')",
    )
    .bind(id)
    .bind(handler.admin_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(RequestDetail {
        summary,
        revision: row.try_get("revision").map_err(db_error)?,
        extension_notice_refused,
        extension_notice_pending,
        given_name: row.try_get("given_name").map_err(db_error)?,
        family_name: row.try_get("family_name").map_err(db_error)?,
        reply_email: row.try_get("reply_email").map_err(db_error)?,
        order_references: row.try_get("order_references").map_err(db_error)?,
        details: row.try_get("details").map_err(db_error)?,
        extension_reason: row.try_get("extension_reason").map_err(db_error)?,
        verified_at: row.try_get("verified_at").map_err(db_error)?,
        verification_method: row.try_get("verification_method").map_err(db_error)?,
        reply_verified: row.try_get("reply_verified").map_err(db_error)?,
        verification_evidence: row.try_get("verification_evidence").map_err(db_error)?,
        outcome_reason: row.try_get("outcome_reason").map_err(db_error)?,
        closed_at: row.try_get("closed_at").map_err(db_error)?,
        erasure_summary: row.try_get("erasure_summary").map_err(db_error)?,
        retention,
        records,
        exports,
        messages,
        provider_references,
        notices,
        audit,
    })
}

/// Lock the request, check the handler's grant and the displayed revision.
pub(crate) struct Locked {
    pub status: String,
    pub rights: Vec<String>,
    pub store_id: Uuid,
    pub reply_email: Option<String>,
    pub reply_verified: bool,
    pub erasure_executed: bool,
    pub closed: bool,
}

pub(crate) async fn lock_request(
    tx: &mut Transaction<'_, Postgres>,
    handler: Handler,
    id: Uuid,
    revision: Option<i32>,
) -> Result<Locked, GelyanError> {
    let row = sqlx::query(
        "SELECT id, status, rights, store_id, reply_email, reply_verified_at IS NOT NULL AS reply_verified,
                revision, disposed_at IS NOT NULL AS disposed,
                erasure_executed_at IS NOT NULL AS erasure_executed, closed_at IS NOT NULL AS closed,
                privacy_handler_can($2, channel_id) AS allowed
         FROM privacy_requests WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .bind(handler.admin_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or_else(not_found)?;
    if !row.try_get::<bool, _>("allowed").map_err(db_error)?
        || row.try_get::<bool, _>("disposed").map_err(db_error)?
    {
        return Err(not_found());
    }
    if let Some(expected) = revision
        && row.try_get::<i32, _>("revision").map_err(db_error)? != expected
    {
        return Err(stale());
    }
    Ok(Locked {
        status: row.try_get("status").map_err(db_error)?,
        rights: row.try_get("rights").map_err(db_error)?,
        store_id: row.try_get("store_id").map_err(db_error)?,
        reply_email: row.try_get("reply_email").map_err(db_error)?,
        reply_verified: row.try_get("reply_verified").map_err(db_error)?,
        erasure_executed: row.try_get("erasure_executed").map_err(db_error)?,
        closed: row.try_get("closed").map_err(db_error)?,
    })
}

pub(crate) async fn audit_tx(
    tx: &mut Transaction<'_, Postgres>,
    request_id: Option<Uuid>,
    actor: Uuid,
    action: &str,
    target: Option<(&str, Uuid)>,
    purpose: Option<&str>,
) -> Result<(), GelyanError> {
    sqlx::query(
        "INSERT INTO privacy_audit_events (request_id, actor_id, action, target_type, target_id, purpose)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(request_id)
    .bind(actor)
    .bind(action)
    .bind(target.map(|(t, _)| t))
    .bind(target.map(|(_, id)| id))
    .bind(purpose)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

async fn bump(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<(), GelyanError> {
    sqlx::query("UPDATE privacy_requests SET revision = revision + 1 WHERE id = $1")
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// A handler files a request for someone who contacted the merchant another way. The
/// verification link goes to the reply address unless the handler verifies it directly.
pub async fn file_assisted(
    pool: &PgPool,
    handler: Handler,
    input: PrivacyRequestInput,
    channel_store_id: Uuid,
) -> Result<Uuid, GelyanError> {
    let rights = input.validate()?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let scope = scope_of_store(&mut *tx, channel_store_id).await?;
    let allowed: bool = sqlx::query_scalar(
        "SELECT privacy_handler_can($1, $2)
            AND EXISTS (SELECT 1 FROM stores s JOIN channels c ON c.id = s.channel_id
                        WHERE s.id = $3 AND s.is_active AND c.is_active)",
    )
    .bind(handler.admin_id)
    .bind(scope.channel_id)
    .bind(channel_store_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if !allowed {
        return Err(not_found());
    }
    let (id, _, _) = insert_request_tx(
        &mut tx,
        &scope,
        &rights,
        &input,
        "assisted",
        Some(handler.admin_id),
    )
    .await?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "request_filed_assisted",
        None,
        None,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(id)
}

pub async fn intake_stores(
    pool: &PgPool,
    handler: Handler,
) -> Result<Vec<(Uuid, String)>, GelyanError> {
    sqlx::query_as(
        "SELECT s.id, c.name || ' · ' || s.name
         FROM stores s JOIN channels c ON c.id = s.channel_id
         WHERE s.is_active AND c.is_active AND privacy_handler_can($1, c.id)
         ORDER BY s.is_default DESC, c.name, s.name, s.id",
    )
    .bind(handler.admin_id)
    .fetch_all(pool)
    .await
    .map_err(db_error)
}

/// Send a fresh verification link (the previous one stops working).
pub async fn resend_verification(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, Some(revision)).await?;
    if locked.status != "received" {
        return Err(GelyanError::Conflict {
            code: "privacy_request_not_ready".to_owned(),
            message: "only an unverified request receives a new link".to_owned(),
        });
    }
    let scope = scope_of_store(&mut *tx, locked.store_id).await?;
    let email = locked.reply_email.ok_or_else(not_found)?;
    issue_challenge_tx(&mut tx, id, &scope, &email).await?;
    bump(&mut tx, id).await?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "verification_resent",
        None,
        None,
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// Assisted verification: the person lost access to the address, or proved control another
/// way. The evidence is proportionate (never an identity document by default).
pub async fn verify_assisted(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
    evidence: &str,
) -> Result<String, GelyanError> {
    let evidence = require_text("evidence", evidence, 2000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, Some(revision)).await?;
    if locked.status != "received" {
        return Err(GelyanError::Conflict {
            code: "privacy_request_not_ready".to_owned(),
            message: "the request is already verified or closed".to_owned(),
        });
    }
    let identity = mark_verified_tx(
        &mut tx,
        id,
        "assisted",
        Some(&evidence),
        Some(handler.admin_id),
    )
    .await?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "verified_assisted",
        None,
        Some(&evidence),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(identity)
}

/// Record independent evidence that the assisted requester controls the delivery address.
pub async fn verify_reply_address(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
    evidence: &str,
) -> Result<(), GelyanError> {
    let evidence = require_text("evidence", evidence, 2000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let request = lock_request(&mut tx, handler, id, Some(revision)).await?;
    if request.status != "verified" || request.reply_verified {
        return Err(GelyanError::Conflict {
            code: "privacy_request_not_ready".to_owned(),
            message: "only an unconfirmed reply address of a verified request can be confirmed"
                .to_owned(),
        });
    }
    sqlx::query(
        "UPDATE privacy_requests SET reply_verified_at = clock_timestamp(), reply_verified_by = $2,
            reply_verification_evidence = $3, revision = revision + 1 WHERE id = $1",
    )
    .bind(id)
    .bind(handler.admin_id)
    .bind(evidence)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "reply_address_verified",
        None,
        None,
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

async fn refresh_identity(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<(), GelyanError> {
    sqlx::query(
        "UPDATE privacy_requests SET revision = revision + 1, identity_status = CASE
             WHEN EXISTS (SELECT 1 FROM privacy_request_records WHERE request_id = $1 AND decision = 'pending') THEN 'ambiguous'
             WHEN EXISTS (SELECT 1 FROM privacy_request_records WHERE request_id = $1 AND decision = 'included') THEN 'matched'
             ELSE 'unlinked' END
         WHERE id = $1",
    )
    .bind(id)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// Include or exclude one candidate record (identity review).
/// A handler's decision on one candidate record.
#[derive(Debug, Clone)]
pub struct RecordDecision<'a> {
    pub record_type: &'a str,
    pub record_id: Uuid,
    pub include: bool,
    pub note: &'a str,
}

pub async fn decide_record(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
    decision: RecordDecision<'_>,
) -> Result<(), GelyanError> {
    let RecordDecision {
        record_type,
        record_id,
        include,
        note,
    } = decision;
    let note = require_text("note", note, 2000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, Some(revision)).await?;
    if locked.status != "verified" || locked.erasure_executed {
        return Err(GelyanError::Conflict {
            code: "privacy_request_not_ready".to_owned(),
            message: "records can be reviewed only before execution".to_owned(),
        });
    }
    let updated = sqlx::query(
        "UPDATE privacy_request_records SET decision = $4, note = $5, decided_by = $6,
                decided_at = transaction_timestamp()
         WHERE request_id = $1 AND record_type = $2 AND record_id = $3",
    )
    .bind(id)
    .bind(record_type)
    .bind(record_id)
    .bind(if include { "included" } else { "excluded" })
    .bind(&note)
    .bind(handler.admin_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if updated != 1 {
        return Err(GelyanError::NotFound {
            resource: "record".to_owned(),
        });
    }
    refresh_identity(&mut tx, id).await?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        if include {
            "record_included"
        } else {
            "record_excluded"
        },
        Some((record_type, record_id)),
        Some(&note),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// Link a record the automatic pass could not find (order number, account address, case).
pub async fn add_record(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
    record_type: &str,
    reference: &str,
    note: &str,
) -> Result<(), GelyanError> {
    let note = require_text("note", note, 2000)?;
    if ![
        "order",
        "customer",
        "withdrawal",
        "cart",
        "invoice",
        "credit_memo",
    ]
    .contains(&record_type)
    {
        return Err(invalid("record_type"));
    }
    let reference = require_text("reference", reference, 254)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, Some(revision)).await?;
    if locked.erasure_executed {
        return Err(GelyanError::Conflict {
            code: "privacy_request_not_ready".to_owned(),
            message: "records can be reviewed only before execution".to_owned(),
        });
    }
    sqlx::query("SELECT privacy_add_record($1, $2, $3, $4, $5)")
        .bind(id)
        .bind(handler.admin_id)
        .bind(record_type)
        .bind(&reference)
        .bind(&note)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    refresh_identity(&mut tx, id).await?;
    tx.commit().await.map_err(db_error)
}

fn render_frozen(
    template: EmailTemplateId,
    ctx: &Value,
) -> Result<(String, String, String), GelyanError> {
    let render = |variant| TEMPLATES.render(template, variant, ctx);
    Ok((
        crate::mail::service::subject_of(template, ctx),
        render(MailTemplateVariant::Text)?,
        render(MailTemplateVariant::Html)?,
    ))
}

async fn shop_ctx(tx: &mut Transaction<'_, Postgres>, scope: &Scope) -> Result<Value, GelyanError> {
    let (name, contact_email): (String, String) = sqlx::query_as(
        "SELECT s.name, le.contact_email FROM stores s JOIN legal_entities le ON le.id = $2
         WHERE s.id = $1",
    )
    .bind(scope.store_id)
    .bind(scope.legal_entity_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(json!({ "name": name, "contact_email": contact_email, "origin": scope.origin }))
}

/// Store a frozen response message and queue it for the reply address.
async fn queue_message_tx(
    tx: &mut Transaction<'_, Postgres>,
    request_id: Uuid,
    scope: &Scope,
    reply_email: &str,
    kind: &str,
    ctx: &Value,
) -> Result<Uuid, GelyanError> {
    let (subject, text, html) = render_frozen(EmailTemplateId::PrivacyResponse, ctx)?;
    let message_id: Uuid = sqlx::query_scalar(
        "INSERT INTO privacy_messages (request_id, kind, subject, text_body, html_body)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(request_id)
    .bind(kind)
    .bind(&subject)
    .bind(&text)
    .bind(&html)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    enqueue_privacy_mail_tx(
        tx,
        EmailTemplateId::PrivacyResponse,
        scope,
        reply_email,
        json!({ "privacy_request_id": request_id, "privacy_message_id": message_id }),
        message_id,
    )
    .await?;
    Ok(message_id)
}

/// Extend the response deadline by one or two months, notified within the first month.
pub async fn extend_deadline(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
    months: i32,
    reason: &str,
) -> Result<(), GelyanError> {
    if !(1..=2).contains(&months) {
        return Err(invalid("months"));
    }
    let reason = require_text("reason", reason, 2000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, Some(revision)).await?;
    if locked.closed || !locked.reply_verified {
        return Err(GelyanError::Conflict {
            code: "privacy_request_not_ready".to_owned(),
            message: "the request must be open and its notification address verified".to_owned(),
        });
    }
    let extended: OffsetDateTime = sqlx::query_scalar(
        "UPDATE privacy_requests
            SET extended_due_at = privacy_add_local_months(received_at, legal_entity_id, 1 + $2),
                extension_reason = $3, revision = revision + 1
          WHERE id = $1 RETURNING extended_due_at",
    )
    .bind(id)
    .bind(months)
    .bind(&reason)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let scope = scope_of_store(&mut *tx, locked.store_id).await?;
    let ctx = json!({
        "locale": "fr-FR",
        "shop": shop_ctx(&mut tx, &scope).await?,
        "kind": "extension",
        "reference": id,
        "extended_due_display": format_datetime_display(extended, &scope.timezone),
        "reason": reason,
        "outcome": Value::Null,
        "erasure_executed": false,
        "retained": Value::Null,
    });
    let email = locked.reply_email.ok_or_else(not_found)?;
    queue_message_tx(&mut tx, id, &scope, &email, "extension", &ctx).await?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "deadline_extended",
        None,
        Some(&reason),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// Record that the extension notice reached the requester another way, at its actual date.
pub async fn record_extension_handoff(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
    channel: &str,
    handed_at: OffsetDateTime,
) -> Result<(), GelyanError> {
    if !["email", "post", "in_person", "other"].contains(&channel) {
        return Err(invalid("channel"));
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, Some(revision)).await?;
    let notice: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT id, $2 BETWEEN date_trunc('minute', created_at) AND now()
         FROM privacy_messages WHERE request_id = $1 AND kind = 'extension'
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(id)
    .bind(handed_at)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some((message_id, dated)) = notice.filter(|_| !locked.closed) else {
        return Err(GelyanError::Conflict {
            code: "privacy_request_not_ready".to_owned(),
            message: "an open request with an extension is required".to_owned(),
        });
    };
    if !dated {
        return Err(GelyanError::Validation {
            code: "invalid_handoff_date".to_owned(),
            message: "the notice was handed over between its writing and now".to_owned(),
            fields: [(
                "handed_at".to_owned(),
                vec!["enter the actual date and time".to_owned()],
            )]
            .into(),
        });
    }
    sqlx::query(
        "INSERT INTO privacy_message_handoffs (message_id, actor_id, channel, handed_at)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(message_id)
    .bind(handler.admin_id)
    .bind(channel)
    .bind(handed_at)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    bump(&mut tx, id).await?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "extension_notice_handed_over",
        Some(("message", message_id)),
        None,
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// Send again a message of this case that did not leave, or perhaps not. The handler states that
/// the former relay or provider never received it: the sales queue never shows these messages.
pub async fn retry_message(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
    message_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    lock_request(&mut tx, handler, id, Some(revision)).await?;
    let email: Uuid = sqlx::query_scalar(
        "SELECT e.id FROM privacy_messages m
         JOIN email_outbox e ON e.payload ->> 'privacy_message_id' = m.id::text
         JOIN email_outbox_recipients r ON r.email_id = e.id AND r.recipient_email IS NOT NULL
         WHERE m.id = $1 AND m.request_id = $2",
    )
    .bind(message_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?
    .ok_or_else(not_found)?;
    let basis = crate::mail::kulamail::delivery::latest(&mut tx, email, false)
        .await?
        .filter(|request| request.outcome_open)
        .map(|_| DecisionBasis::NotReceivedByProvider);
    crate::mail::outbox::reserve_manual_retry_tx(&mut tx, email, handler.admin_id, true, basis)
        .await?;
    bump(&mut tx, id).await?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "message_retried",
        Some(("message", message_id)),
        None,
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// Execute the verified erasure (one SQL transaction; a replay returns the same summary).
pub async fn execute_erasure(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
) -> Result<Value, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, None).await?;
    if locked.erasure_executed {
        let summary: Value =
            sqlx::query_scalar("SELECT erasure_summary FROM privacy_requests WHERE id = $1")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        return Ok(summary);
    }
    let current: i32 = sqlx::query_scalar("SELECT revision FROM privacy_requests WHERE id = $1")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    if current != revision {
        return Err(stale());
    }
    // A combined request freezes the authorised export BEFORE anything is erased.
    let wants_copy = locked
        .rights
        .iter()
        .any(|r| r == "access" || r == "portability");
    if wants_copy {
        let exported: bool = sqlx::query_scalar("SELECT privacy_export_remitted($1)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        if !exported {
            return Err(GelyanError::Conflict {
                code: "privacy_export_required_first".to_owned(),
                message:
                    "make the requested copy available and send its notification before erasure"
                        .to_owned(),
            });
        }
    }
    // Contact messages sent from the erased address (or an included account's address) go in
    // the same transaction as the rest of the erasure.
    let mut addresses: Vec<String> = Vec::new();
    if let Some(email) = locked.reply_email.as_deref() {
        addresses.push(email.to_owned());
    }
    let account_emails: Vec<String> = sqlx::query_scalar(
        "SELECT c.email FROM privacy_request_records r JOIN customers c ON c.id = r.record_id
         WHERE r.request_id = $1 AND r.record_type = 'customer' AND r.decision = 'included'
           AND c.anonymized_at IS NULL AND c.email IS NOT NULL",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    addresses.extend(account_emails);
    let summary: Value = sqlx::query_scalar("SELECT privacy_execute_erasure($1, $2)")
        .bind(id)
        .bind(handler.admin_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    crate::contact::delete_messages_for_addresses_tx(&mut tx, id, &addresses).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(summary)
}

/// Art. 19 follow-up with a recipient (processor, carrier, payment provider…).
pub async fn record_recipient_notice(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    recipient: &str,
    action: &str,
    note: &str,
) -> Result<(), GelyanError> {
    if !["notified", "not_required", "impossible"].contains(&action) {
        return Err(invalid("action"));
    }
    let recipient = require_text("recipient", recipient, 200)?;
    let note = require_text("note", note, 2000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    lock_request(&mut tx, handler, id, None).await?;
    sqlx::query(
        "INSERT INTO privacy_recipient_notices (request_id, recipient, action, note, recorded_by)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(&recipient)
    .bind(action)
    .bind(&note)
    .bind(handler.admin_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    bump(&mut tx, id).await?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "recipient_notice_recorded",
        None,
        Some(&recipient),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// Close the request with a reasoned outcome and send the frozen response.
pub async fn close_request(
    pool: &PgPool,
    handler: Handler,
    id: Uuid,
    revision: i32,
    outcome: &str,
    reason: &str,
) -> Result<(), GelyanError> {
    if !["fulfilled", "partially_fulfilled", "refused"].contains(&outcome) {
        return Err(invalid("outcome"));
    }
    let reason = require_text("reason", reason, 4000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, Some(revision)).await?;
    if locked.closed {
        return Err(GelyanError::Conflict {
            code: "privacy_request_not_ready".to_owned(),
            message: "the request is already closed".to_owned(),
        });
    }
    if locked.status == "received" && outcome != "refused" {
        return Err(GelyanError::Conflict {
            code: "privacy_request_not_ready".to_owned(),
            message: "an unverified request can only be refused".to_owned(),
        });
    }
    if outcome == "fulfilled" {
        let exported: bool = sqlx::query_scalar("SELECT privacy_export_remitted($1)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        let copy = locked.rights.iter().any(|r| r != "erasure");
        let erase = locked.rights.iter().any(|r| r == "erasure");
        if (copy && !exported) || (erase && !locked.erasure_executed) {
            return Err(GelyanError::Conflict {
                code: "privacy_request_incomplete".to_owned(),
                message: "every requested right must be executed before a full answer".to_owned(),
            });
        }
    }
    if outcome == "refused" {
        sqlx::query(
            "UPDATE privacy_exports SET revoked_at = clock_timestamp()
             WHERE request_id = $1 AND deleted_at IS NULL AND revoked_at IS NULL",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    sqlx::query(
        "UPDATE privacy_requests SET status = $2, closed_at = transaction_timestamp(),
                closed_by = $3, outcome_reason = $4, revision = revision + 1
         WHERE id = $1",
    )
    .bind(id)
    .bind(outcome)
    .bind(handler.admin_id)
    .bind(&reason)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    let scope = scope_of_store(&mut *tx, locked.store_id).await?;
    let retained: Value = sqlx::query_scalar("SELECT privacy_retention_summary($1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    let retained = display_retention(&retained, &scope.timezone);
    let ctx = json!({
        "locale": "fr-FR",
        "shop": shop_ctx(&mut tx, &scope).await?,
        "kind": "response",
        "reference": id,
        "outcome": outcome,
        "reason": reason,
        "erasure_executed": locked.erasure_executed,
        "retained": retained,
        "extended_due_display": Value::Null,
    });
    if locked.reply_verified {
        let email = locked.reply_email.ok_or_else(not_found)?;
        queue_message_tx(&mut tx, id, &scope, &email, "response", &ctx).await?;
    }
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "request_closed",
        None,
        Some(outcome),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

/// Turn the SQL retention summary into display lines for the response.
fn display_retention(summary: &Value, tz: &str) -> Value {
    let when = |v: &Value| {
        v.as_str()
            .and_then(|s| {
                OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
            })
            .map(|t| format_datetime_display(t, tz))
            .unwrap_or_default()
    };
    let access = |v: &Value| match v["state"].as_str() {
        Some("restricted") => {
            "Archive restreinte : accès limité aux personnes habilitées, pour un motif tracé"
        }
        Some("anonymized") => "Données anonymisées",
        _ => "Données conservées pour les opérations en cours",
    };
    let mut lines = Vec::new();
    for o in summary["orders"].as_array().into_iter().flatten() {
        lines.push(json!({
            "label": format!("Commande {}", o["order_number"].as_str().unwrap_or("")),
            "ground": "Pièce comptable et preuve du contrat (Code de commerce L123-22, Code de la consommation L213-1)",
            "until": when(&o["retained_until"]),
            "access": access(o),
        }));
    }
    for d in summary["documents"].as_array().into_iter().flatten() {
        let label = if d["kind"] == "invoice" {
            "Facture"
        } else {
            "Avoir"
        };
        lines.push(json!({
            "label": format!("{label} {}", d["number"].as_str().unwrap_or("")),
            "ground": "Pièce comptable (Code de commerce L123-22)",
            "until": when(&d["retained_until"]),
            "access": access(d),
        }));
    }
    for w in summary["withdrawals"].as_array().into_iter().flatten() {
        lines.push(json!({
            "label": "Dossier de rétractation",
            "ground": "Preuve de la rétractation et de son traitement",
            "until": when(&w["retained_until"]),
            "access": "Personnes chargées des rétractations",
        }));
    }
    Value::Array(lines)
}

// --------------------------------------------------------------------------
// Archive access, holds, retention policies and grants
// --------------------------------------------------------------------------

/// Audited read of one restricted order (privacy grant + stated purpose).
pub async fn read_archived_order(
    pool: &PgPool,
    handler: Handler,
    order_id: Uuid,
    purpose: &str,
) -> Result<Value, GelyanError> {
    let purpose = require_text("purpose", purpose, 2000)?;
    let mut record: Value = sqlx::query_scalar("SELECT privacy_archive_read_order($1, $2, $3)")
        .bind(order_id)
        .bind(handler.admin_id)
        .bind(&purpose)
        .fetch_one(pool)
        .await
        .map_err(db_error)?;
    add_total_display(&mut record);
    Ok(record)
}

/// The Admin never formats money: add the server-side display string of the order total.
fn add_total_display(record: &mut Value) {
    let amount = record
        .get("grand_total")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<rust_decimal::Decimal>().ok());
    let currency = record
        .get("currency")
        .and_then(Value::as_str)
        .and_then(|c| gelyan_types::CurrencyCode::parse(c).ok());
    if let (Some(amount), Some(currency), Some(fields)) = (amount, currency, record.as_object_mut())
    {
        let minor = currency.default_minor_units();
        let display = gelyan_types::Money { amount, currency }
            .display_for_locale_with_minor_units("fr-FR", minor);
        fields.insert("grand_total_display".to_owned(), Value::String(display));
    }
}

/// Find a restricted order by its number for an audited archive read.
pub async fn find_archived_order(
    pool: &PgPool,
    handler: Handler,
    order_number: &str,
    purpose: &str,
) -> Result<Value, GelyanError> {
    find_archived_order_in_channel(pool, handler, order_number, purpose, None).await
}

pub async fn find_archived_order_in_channel(
    pool: &PgPool,
    handler: Handler,
    order_number: &str,
    purpose: &str,
    channel: Option<Uuid>,
) -> Result<Value, GelyanError> {
    let purpose = require_text("purpose", purpose, 2000)?;
    let number = require_text("order_number", order_number, 100)?;
    let matches: Vec<Uuid> = sqlx::query_scalar("SELECT privacy_archive_lookup($1, $2, $3)")
        .bind(handler.admin_id)
        .bind(&number)
        .bind(channel)
        .fetch_all(pool)
        .await
        .map_err(db_error)?;
    let id = match matches.as_slice() {
        [id] => *id,
        [] => {
            return Err(GelyanError::NotFound {
                resource: "archived order".to_owned(),
            });
        }
        _ => {
            return Err(GelyanError::Conflict {
                code: "privacy_archive_scope_required".to_owned(),
                message: "select the channel for this order number".to_owned(),
            });
        }
    };
    read_archived_order(pool, handler, id, &purpose).await
}

pub async fn open_exception(
    pool: &PgPool,
    handler: Handler,
    order_id: Uuid,
    purpose: &str,
    reason: &str,
    days: i64,
) -> Result<Uuid, GelyanError> {
    if ![
        "open_payment",
        "open_delivery",
        "open_refund",
        "document_sealing",
        "dispute",
    ]
    .contains(&purpose)
    {
        return Err(invalid("purpose"));
    }
    if !(1..=180).contains(&days) {
        return Err(invalid("days"));
    }
    let reason = require_text("reason", reason, 2000)?;
    sqlx::query_scalar(
        "SELECT privacy_open_archive_exception($1, $2, $3, $4, transaction_timestamp() + make_interval(days => $5::int))",
    )
    .bind(order_id)
    .bind(handler.admin_id)
    .bind(purpose)
    .bind(&reason)
    .bind(i32::try_from(days).unwrap_or(1))
    .fetch_one(pool)
    .await
    .map_err(db_error)
}

pub async fn close_exception(
    pool: &PgPool,
    handler: Handler,
    exception_id: Uuid,
    reason: &str,
) -> Result<(), GelyanError> {
    let reason = require_text("reason", reason, 2000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let order_id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE archive_access_exceptions x SET closed_at = transaction_timestamp(), close_reason = $3
         WHERE x.id = $1 AND x.closed_at IS NULL
           AND privacy_handler_can($2, (SELECT channel_id FROM order_fiscal_facts f WHERE f.id = x.order_id))
         RETURNING x.order_id",
    )
    .bind(exception_id)
    .bind(handler.admin_id)
    .bind(&reason)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let order_id = order_id.ok_or_else(|| GelyanError::NotFound {
        resource: "archive exception".to_owned(),
    })?;
    audit_tx(
        &mut tx,
        None,
        handler.admin_id,
        "archive_exception_closed",
        Some(("order", order_id)),
        Some(&reason),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

#[derive(Debug, Clone, Serialize)]
pub struct HoldView {
    pub id: Uuid,
    pub target_type: String,
    pub target_id: Uuid,
    pub reason: String,
    #[serde(with = "time::serde::rfc3339")]
    pub review_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    pub created_by_name: Option<String>,
    pub review_due: bool,
}

pub async fn list_holds(pool: &PgPool, handler: Handler) -> Result<Vec<HoldView>, GelyanError> {
    if !is_privacy_handler(pool, handler.admin_id).await? {
        return Err(not_found());
    }
    sqlx::query(
        "SELECT h.id, h.target_type, h.target_id, h.reason, h.review_at, h.created_at,
                a.first_name || ' ' || a.last_name AS created_by_name,
                h.review_at <= statement_timestamp() + interval '14 days' AS review_due
         FROM privacy_holds h LEFT JOIN admin_users a ON a.id = h.created_by
         WHERE h.released_at IS NULL AND h.review_at > statement_timestamp()
         ORDER BY h.review_at LIMIT 200",
    )
    .fetch_all(pool)
    .await
    .map_err(db_error)?
    .iter()
    .map(|r| {
        Ok(HoldView {
            id: r.try_get("id").map_err(db_error)?,
            target_type: r.try_get("target_type").map_err(db_error)?,
            target_id: r.try_get("target_id").map_err(db_error)?,
            reason: r.try_get("reason").map_err(db_error)?,
            review_at: r.try_get("review_at").map_err(db_error)?,
            created_at: r.try_get("created_at").map_err(db_error)?,
            created_by_name: r.try_get("created_by_name").map_err(db_error)?,
            review_due: r.try_get("review_due").map_err(db_error)?,
        })
    })
    .collect()
}

/// Place a scoped, reasoned hold that stops disposal until its review date.
pub async fn place_hold(
    pool: &PgPool,
    handler: Handler,
    target_type: &str,
    target_id: Uuid,
    reason: &str,
    review_in_days: i64,
) -> Result<Uuid, GelyanError> {
    if ![
        "order",
        "invoice",
        "credit_memo",
        "withdrawal",
        "privacy_request",
        "customer",
    ]
    .contains(&target_type)
    {
        return Err(invalid("target_type"));
    }
    if !(1..=366).contains(&review_in_days) {
        return Err(invalid("review_in_days"));
    }
    let reason = require_text("reason", reason, 2000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let channel: Option<Uuid> = sqlx::query_scalar("SELECT privacy_target_channel($1, $2)")
        .bind(target_type)
        .bind(target_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    let allowed = match channel {
        Some(channel) => sqlx::query_scalar::<_, bool>("SELECT privacy_handler_can($1, $2)")
            .bind(handler.admin_id)
            .bind(channel)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?,
        None => false,
    };
    if !allowed {
        return Err(GelyanError::NotFound {
            resource: "record".to_owned(),
        });
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO privacy_holds (target_type, target_id, reason, review_at, created_by)
         VALUES ($1, $2, $3, transaction_timestamp() + make_interval(days => $4::int), $5) RETURNING id",
    )
    .bind(target_type)
    .bind(target_id)
    .bind(&reason)
    .bind(i32::try_from(review_in_days).unwrap_or(1))
    .bind(handler.admin_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    audit_tx(
        &mut tx,
        None,
        handler.admin_id,
        "hold_placed",
        Some((target_type, target_id)),
        Some(&reason),
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(id)
}

pub async fn release_hold(
    pool: &PgPool,
    handler: Handler,
    hold_id: Uuid,
    reason: &str,
) -> Result<(), GelyanError> {
    let reason = require_text("reason", reason, 2000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let target: Option<(String, Uuid)> = sqlx::query_as(
        "UPDATE privacy_holds h SET released_at = transaction_timestamp(), released_by = $2,
                release_reason = $3
         WHERE h.id = $1 AND h.released_at IS NULL
           AND privacy_handler_can($2, privacy_target_channel(h.target_type, h.target_id))
         RETURNING h.target_type, h.target_id",
    )
    .bind(hold_id)
    .bind(handler.admin_id)
    .bind(&reason)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let (t, id) = target.ok_or_else(|| GelyanError::NotFound {
        resource: "hold".to_owned(),
    })?;
    audit_tx(
        &mut tx,
        None,
        handler.admin_id,
        "hold_released",
        Some((&t, id)),
        Some(&reason),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

#[derive(Debug, Clone, Serialize)]
pub struct RetentionPolicyView {
    pub case_type: String,
    pub retention_days: i32,
    pub justification: String,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    pub updated_by_name: Option<String>,
}

pub async fn list_retention_policies(
    pool: &PgPool,
    handler: Handler,
) -> Result<Vec<RetentionPolicyView>, GelyanError> {
    if !is_privacy_handler(pool, handler.admin_id).await? {
        return Err(not_found());
    }
    sqlx::query(
        "SELECT p.case_type, p.retention_days, p.justification, p.updated_at,
                a.first_name || ' ' || a.last_name AS updated_by_name
         FROM evidence_retention_policies p LEFT JOIN admin_users a ON a.id = p.updated_by
         ORDER BY p.case_type",
    )
    .fetch_all(pool)
    .await
    .map_err(db_error)?
    .iter()
    .map(|r| {
        Ok(RetentionPolicyView {
            case_type: r.try_get("case_type").map_err(db_error)?,
            retention_days: r.try_get("retention_days").map_err(db_error)?,
            justification: r.try_get("justification").map_err(db_error)?,
            updated_at: r.try_get("updated_at").map_err(db_error)?,
            updated_by_name: r.try_get("updated_by_name").map_err(db_error)?,
        })
    })
    .collect()
}

/// Record the merchant's justified evidence period for a case type (deployment-wide grant).
pub async fn update_retention_policy(
    pool: &PgPool,
    handler: Handler,
    case_type: &str,
    retention_days: i32,
    justification: &str,
) -> Result<(), GelyanError> {
    if !(30..=3650).contains(&retention_days) {
        return Err(invalid("retention_days"));
    }
    let justification = require_text("justification", justification, 2000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let global: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM privacy_access_grants WHERE admin_user_id = $1
                        AND revoked_at IS NULL AND channel_id IS NULL)",
    )
    .bind(handler.admin_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if !global {
        return Err(GelyanError::ForbiddenCode {
            code: "privacy_global_grant_required".to_owned(),
            message: "evidence periods apply to every channel and need a deployment-wide grant"
                .to_owned(),
        });
    }
    let updated = sqlx::query(
        "UPDATE evidence_retention_policies SET retention_days = $2, justification = $3,
                updated_by = $4, updated_at = transaction_timestamp()
         WHERE case_type = $1",
    )
    .bind(case_type)
    .bind(retention_days)
    .bind(&justification)
    .bind(handler.admin_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if updated != 1 {
        return Err(invalid("case_type"));
    }
    audit_tx(
        &mut tx,
        None,
        handler.admin_id,
        "retention_policy_updated",
        None,
        Some(&format!("{case_type}: {retention_days} days")),
    )
    .await?;
    tx.commit().await.map_err(db_error)
}

#[derive(Debug, Clone, Serialize)]
pub struct GrantView {
    pub id: Uuid,
    pub admin_user_id: Uuid,
    pub admin_name: String,
    pub admin_email: String,
    pub channel_id: Option<Uuid>,
    pub channel_name: Option<String>,
    pub reason: String,
    #[serde(with = "time::serde::rfc3339")]
    pub granted_at: OffsetDateTime,
    pub granted_by_name: String,
}

/// Grants are managed by the deployment owner (`super_admin`).
pub async fn list_grants(pool: &PgPool) -> Result<Vec<GrantView>, GelyanError> {
    sqlx::query(
        "SELECT g.id, g.admin_user_id, a.first_name || ' ' || a.last_name AS admin_name,
                a.email AS admin_email, g.channel_id, c.name AS channel_name, g.reason, g.granted_at,
                b.first_name || ' ' || b.last_name AS granted_by_name
         FROM privacy_access_grants g JOIN admin_users a ON a.id = g.admin_user_id
         JOIN admin_users b ON b.id = g.granted_by LEFT JOIN channels c ON c.id = g.channel_id
         WHERE g.revoked_at IS NULL ORDER BY g.granted_at",
    )
    .fetch_all(pool)
    .await
    .map_err(db_error)?
    .iter()
    .map(|r| {
        Ok(GrantView {
            id: r.try_get("id").map_err(db_error)?,
            admin_user_id: r.try_get("admin_user_id").map_err(db_error)?,
            admin_name: r.try_get("admin_name").map_err(db_error)?,
            admin_email: r.try_get("admin_email").map_err(db_error)?,
            channel_id: r.try_get("channel_id").map_err(db_error)?,
            channel_name: r.try_get("channel_name").map_err(db_error)?,
            reason: r.try_get("reason").map_err(db_error)?,
            granted_at: r.try_get("granted_at").map_err(db_error)?,
            granted_by_name: r.try_get("granted_by_name").map_err(db_error)?,
        })
    })
    .collect()
}

pub async fn grant_privacy_access(
    pool: &PgPool,
    granted_by: Uuid,
    admin_email: &str,
    channel_id: Option<Uuid>,
    reason: &str,
) -> Result<Uuid, GelyanError> {
    let reason = require_text("reason", reason, 1000)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let admin: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM admin_users WHERE lower(email) = lower($1) AND is_active",
    )
    .bind(admin_email.trim())
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let admin = admin.ok_or_else(|| invalid("admin_email"))?;
    let id: Option<Uuid> = sqlx::query_scalar("SELECT privacy_grant_access($1, $2, $3, $4)")
        .bind(admin)
        .bind(channel_id)
        .bind(granted_by)
        .bind(&reason)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| match &err {
            sqlx::Error::Database(db) if db.code().as_deref() == Some("23503") => {
                invalid("channel_id")
            }
            _ => db_error(err),
        })?;
    let id = id.ok_or_else(|| GelyanError::Conflict {
        code: "privacy_grant_exists".to_owned(),
        message: "this administrator already holds this grant".to_owned(),
    })?;
    tx.commit().await.map_err(db_error)?;
    Ok(id)
}

pub async fn revoke_privacy_access(
    pool: &PgPool,
    revoked_by: Uuid,
    grant_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let admin: Option<Uuid> = sqlx::query_scalar("SELECT privacy_revoke_access($1, $2)")
        .bind(grant_id)
        .bind(revoked_by)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    admin.ok_or_else(|| GelyanError::NotFound {
        resource: "grant".to_owned(),
    })?;
    tx.commit().await.map_err(db_error)
}
