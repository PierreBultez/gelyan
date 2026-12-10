//! The `email.deliver` worker handler and the Admin outbox queries.
//!
//! Dispatch flow (spec §4 « Delivery semantics »):
//! 1. claim the outbox row fenced by the `async_jobs` lease (a reclaimed lease finding an
//!    `in_progress` row marks it « à vérifier » — a crash after SMTP acceptance stays visible
//!    and is never auto-resent);
//! 2. re-check entitlement and rebuild the message from the database (identifiers only in
//!    the job; private content re-read at dispatch);
//! 3. render text + HTML (MiniJinja, escaped) and verify the sealed PDF digest;
//! 4. ONLY AFTER COMMIT, call the transport (demo mode always selects the capture transport
//!    before any SMTP connection; neither real recipients nor credentials can override it);
//! 5. record `sent` / bounded-backoff `pending` / terminal `failed` / `uncertain`, always
//!    fenced by the lease, with the stable message id, template version, attempt count,
//!    handoff time and a sanitized failure category.

use std::sync::Arc;

use async_trait::async_trait;
use gelyan_ext::{
    EmailAttachment, EmailMessage, EmailSendReceipt, EmailTransport, EmailTransportError,
    GelyanRegistry,
};
use gelyan_types::{GelyanError, Scope};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::accounting::facturx::download_pdf;
use crate::config::ConfigService;
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob, compute_backoff_seconds};

use super::outbox::{
    ClaimOutcome, EmailOutboxRow, EmailTemplateId, JOB_TYPE_EMAIL_DELIVER, claim_email_for_job_tx,
    load_row_tx, mark_failure_tx, mark_sent_tx, mark_uncertain_after_dispatch_tx, row_scope,
};
use super::render::{build_context, entitlement_of};
use super::settings::{MailSettings, resolve_mail_settings};
use super::smtp::scrub;
use super::templates::{MailTemplateVariant, MailTemplates};

/// Backoff bounds for email delivery retries (seconds), mirroring `WorkerConfig` defaults.
const BASE_BACKOFF_SECONDS: i64 = 60;
const MAX_BACKOFF_SECONDS: i64 = 3_600;

/// The mail delivery service: resolves scoped settings + transports, renders templates and
/// dispatches messages for `email.deliver` jobs.
pub struct MailService {
    pool: PgPool,
    config: Arc<ConfigService>,
    registry: Arc<GelyanRegistry>,
    templates: MailTemplates,
    /// Demo mode: the capture transport is selected BEFORE any SMTP connection, whatever the
    /// configured transport or credentials say. Zero external connections.
    demo_mode: bool,
    media_storage: Option<Arc<dyn gelyan_ext::MediaStorage>>,
}

impl MailService {
    #[must_use]
    pub fn new(
        pool: PgPool,
        config: Arc<ConfigService>,
        registry: Arc<GelyanRegistry>,
        demo_mode: bool,
        media_storage: Option<Arc<dyn gelyan_ext::MediaStorage>>,
    ) -> Self {
        Self {
            pool,
            config,
            registry,
            templates: MailTemplates::new(),
            demo_mode,
            media_storage,
        }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn is_demo_mode(&self) -> bool {
        self.demo_mode
    }

    /// Resolve the transport for a scope: demo mode ALWAYS selects `capture` first (no SMTP
    /// connection can be opened); otherwise the scoped `core_mail.transport` code selects a
    /// registered transport (`smtp`, `capture`, …; a P1.3e HTTP provider registers its own).
    pub fn resolve_transport(
        &self,
        settings: &MailSettings,
    ) -> Result<Arc<dyn EmailTransport>, GelyanError> {
        let code = if self.demo_mode {
            "capture"
        } else {
            settings.transport.as_str()
        };
        self.registry
            .email_transport(code)
            .ok_or_else(|| GelyanError::Internal {
                message: format!("email transport '{code}' is not registered"),
            })
    }

    async fn resolve_settings(&self, row: &EmailOutboxRow) -> Result<MailSettings, GelyanError> {
        resolve_mail_settings(
            &self.pool,
            self.config.as_ref(),
            row_scope(row),
            self.demo_mode,
        )
        .await
    }

    /// Build the full [`EmailMessage`] for an outbox row (entitlement re-checked here).
    pub async fn build_message(
        &self,
        row: &EmailOutboxRow,
        settings: &MailSettings,
    ) -> Result<EmailMessage, GelyanError> {
        let ctx_result = build_context(&self.pool, settings, row).await;
        match entitlement_of(&ctx_result) {
            super::outbox::Entitlement::Allowed => {}
            super::outbox::Entitlement::Blocked => {
                return Err(GelyanError::ForbiddenCode {
                    code: "email_entitlement_revoked".to_owned(),
                    message: "record no longer eligible for email delivery".to_owned(),
                });
            }
            super::outbox::Entitlement::Pending => {
                return Err(GelyanError::Conflict {
                    code: "pdf_not_ready".to_owned(),
                    message: "sealed PDF not ready yet".to_owned(),
                });
            }
        }
        let ctx = match ctx_result {
            Ok(ctx) => ctx,
            Err(err) => return Err(err),
        };
        let template =
            EmailTemplateId::parse(&row.template_id).ok_or_else(|| GelyanError::Internal {
                message: format!("unknown template '{}'", row.template_id),
            })?;
        let text_body = self
            .templates
            .render(template, MailTemplateVariant::Text, &ctx)?;
        let html_body = self
            .templates
            .render(template, MailTemplateVariant::Html, &ctx)?;

        // Invoice messages attach the ORIGINAL sealed Factur-X PDF, digest-verified.
        let mut attachment = None;
        if template == EmailTemplateId::Invoice {
            let invoice_id: Uuid = row
                .payload
                .get("invoice_id")
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| GelyanError::Validation {
                    code: "invalid_email_payload".to_owned(),
                    message: "invoice intent is missing invoice_id".to_owned(),
                    fields: Default::default(),
                })?;
            let storage = self
                .media_storage
                .clone()
                .ok_or_else(|| GelyanError::Internal {
                    message: "media storage is required to attach sealed PDFs".to_owned(),
                })?;
            // `download_pdf` verifies the SHA-256 of the stored bytes against the sealed digest.
            let pdf = download_pdf(
                &self.pool,
                storage.as_ref(),
                gelyan_ext::AccountingDocumentKind::Invoice,
                invoice_id,
            )
            .await?;
            attachment = Some(EmailAttachment {
                filename: pdf.filename,
                content_type: "application/pdf".to_owned(),
                bytes: pdf.bytes,
            });
        }

        let attachments: Vec<EmailAttachment> = attachment.into_iter().collect();
        let message = EmailMessage {
            scope: Scope::Store(row.store_id),
            from: settings.from_header(),
            reply_to: settings.reply_to.clone(),
            to: row.recipient_email.clone(),
            subject: subject_for(template, &ctx, settings),
            text_body,
            html_body: Some(html_body),
            attachments,
            message_id: row.message_id.clone(),
        };
        Ok(message)
    }

    /// Dispatch one claimed `email.deliver` job. Network I/O happens here, after the claim
    /// transaction has committed.
    pub async fn dispatch(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let email_id: Uuid = job
            .payload
            .get("email_id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| GelyanError::Validation {
                code: "invalid_job_payload".to_owned(),
                message: "email.deliver job is missing email_id".to_owned(),
                fields: Default::default(),
            })?;
        let manual_retry = job
            .payload
            .get("manual_retry")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // ---- Phase 1 (short tx): claim the row fenced by this job's lease ----
        let outcome = {
            let mut tx = self.pool.begin().await.map_err(db_err)?;
            let outcome = claim_email_for_job_tx(&mut tx, email_id, job, manual_retry).await?;
            tx.commit().await.map_err(db_err)?;
            outcome
        };

        let row = match outcome {
            ClaimOutcome::Skip => return Ok(()),
            ClaimOutcome::MarkUncertain => {
                tracing::warn!(
                    email_id = %email_id,
                    "email delivery outcome unknown after worker interruption; marked 'à vérifier'"
                );
                return Ok(());
            }
            ClaimOutcome::Dispatch(row) => *row,
        };

        // ---- Phase 2 (read-only): re-check entitlement, resolve settings, render ----
        let settings = match self.resolve_settings(&row).await {
            Ok(s) => s,
            Err(err) => {
                // Misconfiguration is permanent: fail visibly, never loop.
                self.record_failure(
                    &row,
                    job,
                    EmailFailure::Permanent(scrub(&err.to_string(), &dummy_message(&row))),
                )
                .await?;
                return Ok(());
            }
        };
        let transport = match self.resolve_transport(&settings) {
            Ok(t) => t,
            Err(err) => {
                self.record_failure(
                    &row,
                    job,
                    EmailFailure::Permanent(scrub(&err.to_string(), &dummy_message(&row))),
                )
                .await?;
                return Ok(());
            }
        };

        let build_result = self.build_message(&row, &settings).await;
        let message = match build_result {
            Ok(parts) => parts,
            Err(err) if is_blocked(&err) => {
                // Entitlement revoked (anonymized/archived): block, never send.
                self.record_failure(
                    &row,
                    job,
                    EmailFailure::Permanent(
                        "entitlement revoked (record anonymized or archived)".to_owned(),
                    ),
                )
                .await?;
                return Ok(());
            }
            Err(err) if is_pending(&err) => {
                // Rendering pending (PDF not sealed yet): transient retry with backoff.
                self.record_failure(
                    &row,
                    job,
                    EmailFailure::Transient("sealed PDF not ready yet".to_owned()),
                )
                .await?;
                return Err(err);
            }
            Err(err) => return Err(err),
        };

        // ---- Phase 3: network I/O strictly AFTER the claim commit ----
        let send_result = transport.send(&message).await;
        match send_result {
            Ok(EmailSendReceipt {
                provider_message_id,
            }) => {
                let mut tx = self.pool.begin().await.map_err(db_err)?;
                let applied = mark_sent_tx(
                    &mut tx,
                    &row,
                    job,
                    transport.code(),
                    provider_message_id.as_deref(),
                )
                .await?;
                tx.commit().await.map_err(db_err)?;
                if !applied {
                    tracing::warn!(email_id = %email_id, "lease lost while recording sent; outcome left to the new owner");
                }
                Ok(())
            }
            Err(err) => {
                self.record_transport_failure(&row, job, &message, err)
                    .await
            }
        }
    }

    async fn record_transport_failure(
        &self,
        row: &EmailOutboxRow,
        job: &ClaimedAsyncJob,
        message: &EmailMessage,
        err: EmailTransportError,
    ) -> Result<(), GelyanError> {
        let detail = scrub(&err.detail, message);
        match err.category {
            gelyan_ext::EmailFailureCategory::Uncertain => {
                // The transport may already have accepted the message: « à vérifier »,
                // never auto-resent, never repeats the business action.
                let mut tx = self.pool.begin().await.map_err(db_err)?;
                mark_uncertain_after_dispatch_tx(&mut tx, row, job, &detail).await?;
                tx.commit().await.map_err(db_err)?;
                tracing::warn!(email_id = %row.id, "email handoff outcome uncertain; marked 'à vérifier'");
                Ok(())
            }
            category => {
                let category_str = category.as_str();
                let backoff = compute_backoff_seconds(
                    row.attempts + 1,
                    BASE_BACKOFF_SECONDS,
                    MAX_BACKOFF_SECONDS,
                );
                let terminal = {
                    let mut tx = self.pool.begin().await.map_err(db_err)?;
                    let terminal =
                        mark_failure_tx(&mut tx, row, job, category_str, &detail, backoff).await?;
                    tx.commit().await.map_err(db_err)?;
                    terminal
                };
                if terminal {
                    tracing::error!(
                        email_id = %row.id,
                        category = category_str,
                        attempts = row.attempts + 1,
                        "email delivery failed permanently; visible in the Admin queue"
                    );
                    Ok(())
                } else {
                    // Transient/permanent-but-bounded: let the worker reschedule the job.
                    Err(GelyanError::ServiceUnavailable {
                        message: format!("email transport {category_str}: {detail}"),
                    })
                }
            }
        }
    }

    async fn record_failure(
        &self,
        row: &EmailOutboxRow,
        job: &ClaimedAsyncJob,
        failure: EmailFailure,
    ) -> Result<(), GelyanError> {
        let (category, detail) = match failure {
            EmailFailure::Transient(d) => ("transient", d),
            EmailFailure::Permanent(d) => ("permanent", d),
        };
        let backoff =
            compute_backoff_seconds(row.attempts + 1, BASE_BACKOFF_SECONDS, MAX_BACKOFF_SECONDS);
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        mark_failure_tx(&mut tx, row, job, category, &detail, backoff).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }
}

enum EmailFailure {
    Transient(String),
    Permanent(String),
}

fn is_blocked(err: &GelyanError) -> bool {
    matches!(err, GelyanError::ForbiddenCode { code, .. } if code == "email_entitlement_revoked")
}

fn is_pending(err: &GelyanError) -> bool {
    matches!(err, GelyanError::Conflict { code, .. } if code == "pdf_not_ready")
}

fn dummy_message(row: &EmailOutboxRow) -> EmailMessage {
    EmailMessage {
        scope: row_scope(row),
        from: String::new(),
        reply_to: None,
        to: row.recipient_email.clone(),
        subject: String::new(),
        text_body: String::new(),
        html_body: None,
        attachments: Vec::new(),
        message_id: row.message_id.clone(),
    }
}

fn subject_for(
    template: EmailTemplateId,
    ctx: &serde_json::Value,
    settings: &MailSettings,
) -> String {
    let fr = settings.locale.starts_with("fr");
    let shop = ctx
        .get("shop")
        .and_then(|s| s.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or("Boutique");
    match template {
        EmailTemplateId::OrderConfirmation => {
            let number = ctx
                .get("order")
                .and_then(|o| o.get("number"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            if fr {
                format!("Confirmation de votre commande {number} — {shop}")
            } else {
                format!("Order confirmation {number} — {shop}")
            }
        }
        EmailTemplateId::Invoice => {
            let number = ctx
                .get("invoice")
                .and_then(|o| o.get("number"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            if fr {
                format!("Votre facture {number} — {shop}")
            } else {
                format!("Your invoice {number} — {shop}")
            }
        }
        EmailTemplateId::ShipmentTracking => {
            let number = ctx
                .get("shipment")
                .and_then(|o| o.get("number"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            if fr {
                format!("Votre expédition {number} a été envoyée — {shop}")
            } else {
                format!("Your shipment {number} has been sent — {shop}")
            }
        }
        EmailTemplateId::GuestTrackingLink => {
            let number = ctx
                .get("order")
                .and_then(|o| o.get("number"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            if fr {
                format!("Suivi de votre commande {number} — {shop}")
            } else {
                format!("Track your order {number} — {shop}")
            }
        }
        EmailTemplateId::PasswordReset => {
            if fr {
                format!("Réinitialisation de votre mot de passe — {shop}")
            } else {
                format!("Password reset — {shop}")
            }
        }
        EmailTemplateId::WithdrawalAcknowledgment => {
            if fr {
                format!("Accusé de réception de votre rétractation — {shop}")
            } else {
                format!("Withdrawal acknowledgment — {shop}")
            }
        }
    }
}

/// `async_jobs` handler for `email.deliver`.
pub struct MailJobHandler {
    service: Arc<MailService>,
}

impl MailJobHandler {
    #[must_use]
    pub fn new(service: Arc<MailService>) -> Self {
        Self { service }
    }

    #[must_use]
    pub fn service(&self) -> &Arc<MailService> {
        &self.service
    }
}

#[async_trait]
impl AsyncJobHandler for MailJobHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        if job.job_type != JOB_TYPE_EMAIL_DELIVER {
            return Err(GelyanError::Internal {
                message: format!("MailJobHandler cannot handle job type '{}'", job.job_type),
            });
        }
        self.service.dispatch(job).await
    }
}

// ============================================================================
// Admin outbox queries (queue monitoring + safe retry)
// ============================================================================

/// Filter for `GET /api/admin/v1/mail/outbox`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EmailOutboxFilter {
    pub status: Option<String>,
    pub template: Option<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// One outbox row for the Admin queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmailOutboxListItem {
    pub id: Uuid,
    pub template_id: String,
    pub template_version: String,
    pub recipient_role: String,
    pub recipient_email: String,
    pub status: String,
    pub attempts: i32,
    pub max_attempts: i32,
    pub failure_category: Option<String>,
    pub transport_code: Option<String>,
    pub message_id: String,
    /// Scrubbed short failure detail (no recipient, no credential).
    pub last_error: Option<String>,
    /// Resolved human context: order/shipment/invoice number when derivable.
    pub context_label: Option<String>,
    pub handed_off_at: Option<time::OffsetDateTime>,
    pub run_at: time::OffsetDateTime,
    pub created_at: time::OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmailOutboxListResponse {
    pub items: Vec<EmailOutboxListItem>,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmailOutboxDetail {
    pub item: EmailOutboxListItem,
    pub idempotency_key: String,
    pub payload: serde_json::Value,
    pub provider_message_id: Option<String>,
    pub last_error: Option<String>,
    pub updated_at: time::OffsetDateTime,
}

/// List the delivery queue (newest first), optionally filtered.
pub async fn list_email_outbox(
    pool: &PgPool,
    filter: &EmailOutboxFilter,
) -> Result<EmailOutboxListResponse, GelyanError> {
    let limit = filter.limit.unwrap_or(50).clamp(1, 200);
    let offset = filter.offset.unwrap_or(0).max(0);
    let status = filter
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let template = filter
        .template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let q = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let rows = sqlx::query!(
        r#"
        SELECT id, template_id, template_version, recipient_role, recipient_email, status,
               attempts, max_attempts, failure_category, transport_code, message_id, payload,
               last_error, handed_off_at, run_at, created_at
        FROM email_outbox
        WHERE ($1::text IS NULL OR status = $1)
          AND ($2::text IS NULL OR template_id = $2)
          AND ($3::text IS NULL OR recipient_email ILIKE '%' || $3 || '%' OR message_id ILIKE '%' || $3 || '%')
        ORDER BY created_at DESC, id DESC
        LIMIT $4 OFFSET $5
        "#,
        status,
        template,
        q,
        limit,
        offset,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let total: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM email_outbox
        WHERE ($1::text IS NULL OR status = $1)
          AND ($2::text IS NULL OR template_id = $2)
          AND ($3::text IS NULL OR recipient_email ILIKE '%' || $3 || '%' OR message_id ILIKE '%' || $3 || '%')
        "#,
    )
    .bind(status)
    .bind(template)
    .bind(q)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;

    let items = rows
        .into_iter()
        .map(|r| EmailOutboxListItem {
            id: r.id,
            template_id: r.template_id,
            template_version: r.template_version,
            recipient_role: r.recipient_role,
            recipient_email: r.recipient_email,
            status: r.status,
            attempts: r.attempts,
            max_attempts: r.max_attempts,
            failure_category: r.failure_category,
            transport_code: r.transport_code,
            message_id: r.message_id,
            last_error: r.last_error,
            context_label: context_label(&r.payload),
            handed_off_at: r.handed_off_at,
            run_at: r.run_at,
            created_at: r.created_at,
        })
        .collect();

    Ok(EmailOutboxListResponse { items, total })
}

/// Fetch one row for the Admin detail view.
pub async fn get_email_outbox_detail(
    pool: &PgPool,
    id: Uuid,
) -> Result<EmailOutboxDetail, GelyanError> {
    let row = sqlx::query!(
        r#"
        SELECT id, message_id, idempotency_key, template_id, template_version, recipient_role,
               recipient_email, payload, status, attempts, max_attempts, run_at,
               handed_off_at, transport_code, provider_message_id, failure_category,
               last_error, created_at, updated_at
        FROM email_outbox WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("email_outbox {id}"),
    })?;
    Ok(EmailOutboxDetail {
        item: EmailOutboxListItem {
            id: row.id,
            template_id: row.template_id,
            template_version: row.template_version,
            recipient_role: row.recipient_role,
            recipient_email: row.recipient_email,
            status: row.status,
            attempts: row.attempts,
            max_attempts: row.max_attempts,
            failure_category: row.failure_category,
            transport_code: row.transport_code,
            message_id: row.message_id,
            last_error: row.last_error.clone(),
            context_label: context_label(&row.payload),
            handed_off_at: row.handed_off_at,
            run_at: row.run_at,
            created_at: row.created_at,
        },
        idempotency_key: row.idempotency_key,
        payload: row.payload,
        provider_message_id: row.provider_message_id,
        last_error: row.last_error,
        updated_at: row.updated_at,
    })
}

/// Safe manual retry (Admin): only `failed` / `uncertain` rows, re-dispatched with the SAME
/// stable `message_id` (transport-side dedup on uncertain handoffs); the business action is
/// never repeated. Returns `409` for terminal `sent` rows or rows still in flight.
pub async fn retry_email_outbox(pool: &PgPool, id: Uuid) -> Result<EmailOutboxDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let row = load_row_tx(&mut tx, id).await?;
    let Some(row) = row else {
        return Err(GelyanError::NotFound {
            resource: format!("email_outbox {id}"),
        });
    };
    match row.status.as_str() {
        "failed" | "uncertain" => {}
        "sent" => {
            return Err(GelyanError::Conflict {
                code: "already_sent".to_owned(),
                message: "this message was already handed to the transport; it cannot be resent"
                    .to_owned(),
            });
        }
        _ => {
            return Err(GelyanError::Conflict {
                code: "not_retryable".to_owned(),
                message: "only a failed or « à vérifier » message can be manually retried"
                    .to_owned(),
            });
        }
    }
    // A fresh identifier-only job; the handler resets the row (fenced by the new lease).
    sqlx::query(
        r#"
        INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
        VALUES ('default', $1, jsonb_build_object('email_id', $2, 'manual_retry', true), $3)
        "#,
    )
    .bind(JOB_TYPE_EMAIL_DELIVER)
    .bind(id)
    .bind(row.max_attempts)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    get_email_outbox_detail(pool, id).await
}

fn context_label(payload: &serde_json::Value) -> Option<String> {
    payload
        .get("order_id")
        .and_then(|v| v.as_str())
        .map(|id| format!("order {id}"))
        .or_else(|| {
            payload
                .get("shipment_id")
                .and_then(|v| v.as_str())
                .map(|id| format!("shipment {id}"))
        })
        .or_else(|| {
            payload
                .get("invoice_id")
                .and_then(|v| v.as_str())
                .map(|id| format!("invoice {id}"))
        })
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "mail service database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolve_transport_forces_capture_in_demo_mode() {
        // Demo mode selects the capture transport BEFORE any SMTP connection, whatever the
        // configured transport or credentials say: zero external connections.
        let pool = PgPool::connect_lazy("postgres://127.0.0.1:1/none").expect("lazy pool");
        let config = Arc::new(
            ConfigService::new_with_metadata(
                pool.clone(),
                crate::config::MasterKey::generate(),
                vec![],
            )
            .expect("config"),
        );
        let registry = Arc::new(
            gelyan_ext::GelyanBuilder::new()
                .with_email_transport(Arc::new(gelyan_ext::CaptureEmailTransport::new()))
                .build()
                .expect("registry"),
        );
        let service = MailService::new(pool, config, registry, true, None);
        let settings = MailSettings {
            sender_name: "Kopang".to_owned(),
            sender_email: "no-reply@kopang.example".to_owned(),
            reply_to: None,
            locale: "fr-FR".to_owned(),
            transport: "smtp".to_owned(), // even with smtp configured and credentials set…
            links_base_url: "http://127.0.0.1:4200".to_owned(),
            smtp: Some(crate::mail::settings::SmtpSettings {
                host: "smtp.example.fr".to_owned(),
                port: 587,
                security: crate::mail::SmtpSecurity::StartTls,
                timeout_seconds: 30,
                username: Some("user".to_owned()),
                password: Some("secret".to_owned()),
            }),
            guest_tracking_email_enabled: false,
            password_reset_email_enabled: false,
        };
        let transport = service
            .resolve_transport(&settings)
            .expect("demo mode must resolve the capture transport");
        assert_eq!(transport.code(), "capture");
    }
}
