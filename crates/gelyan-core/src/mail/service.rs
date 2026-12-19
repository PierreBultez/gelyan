//! The `email.deliver` worker handler and the Admin outbox queries.
//!
//! Dispatch flow (spec §4 « Delivery semantics »):
//! 1. **Claim** (short transaction): verify the real `async_jobs` lease and that this job is
//!    the intent's active job; `pending`/`in_progress` → `in_progress`; a `sending` intent left
//!    by a crashed worker → « à vérifier » (never resent automatically).
//! 2. **Prepare** (no transaction, no I/O towards the recipient): resolve settings, the
//!    transport and ONE relay route; rebuild the context from the source record with the
//!    joint scope/contact/eligibility check; render; attach the digest-verified sealed PDF and
//!    the frozen terms. Every failure here settles the intent consistently: blocked or final
//!    preparation errors → `failed`; a temporary condition → `pending` + job rescheduled.
//! 3. **Begin attempt** (short transaction, last point before the handoff): re-check the
//!    lease and eligibility in SQL, then `in_progress → sending` counting the attempt and
//!    recording the relay identity.
//! 4. **Handoff** strictly after commit, bounded by the remaining lease.
//! 5. **Settle** from `sending`: accepted → `sent`; established temporary refusal → `pending`
//!    (bounded backoff) or `failed` once the budget is spent; established final refusal →
//!    `failed`; unknown acceptance → `uncertain`. Only fixed codes are stored.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use gelyan_ext::{
    EmailAttachment, EmailContentType, EmailFailureCategory, EmailMessage, EmailRoute,
    EmailSendReceipt, EmailTransport, EmailTransportError, GelyanRegistry,
};
use gelyan_types::{GelyanError, Scope};
use serde::{Deserialize, Serialize};
use sqlx::{
    Acquire, PgPool, Row,
    postgres::{PgAdvisoryLock, PgAdvisoryLockKey},
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounting::facturx::download_pdf;
use crate::config::ConfigService;
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob, WorkerConfig, compute_backoff_seconds};

use super::kulamail::KULAMAIL_TRANSPORT;
use super::kulamail::delivery::{self, Binding, DecisionBasis, HandoffFact};
use super::outbox::{
    Acceptance, ClaimOutcome, Diagnostic, EmailOutboxRow, EmailTemplateId, JOB_TYPE_EMAIL_DELIVER,
    Settlement, begin_attempt_tx, claim_email_for_job_tx, erase_recipient_tx, job_lease_held_tx,
    load_row_tx, reserve_manual_retry_tx, settle_tx,
};
use super::render::{
    PrepareError, PreparedContext, WithdrawalDestination, final_eligibility_tx, prepare_context,
    terms_filename,
};
use super::settings::{MailSettings, resolve_mail_settings};
use super::templates::{MailTemplateVariant, MailTemplates};

/// Safety margin kept between the end of a handoff and the expiry of the worker lease.
const LEASE_MARGIN: Duration = Duration::from_secs(30);
/// Below this remaining lease no handoff is started (the job is rescheduled instead).
const MIN_SEND_BUDGET: Duration = Duration::from_secs(15);

/// The mail delivery service.
pub struct MailService {
    pool: PgPool,
    config: Arc<ConfigService>,
    registry: Arc<GelyanRegistry>,
    templates: MailTemplates,
    /// Demo mode: the capture transport is selected BEFORE any SMTP connection, whatever the
    /// configured transport or credentials say. Zero external connections.
    demo_mode: bool,
    media_storage: Option<Arc<dyn gelyan_ext::MediaStorage>>,
    withdrawal: WithdrawalDestination,
    base_backoff_seconds: i64,
    max_backoff_seconds: i64,
    visibility_timeout: Duration,
}

/// How a dispatch step ended when it did not reach the handoff.
struct Stop {
    settlement: StopKind,
    diagnostic: Diagnostic,
}

enum StopKind {
    /// Final: `failed`.
    Failed,
    /// Temporary, the attempt budget is NOT consumed: `pending` + job rescheduled.
    Wait,
    /// The relay of an uncertain attempt changed: back to « à vérifier ».
    Uncertain,
}

fn stop(kind: StopKind, category: &'static str, code: &'static str) -> Stop {
    Stop {
        settlement: kind,
        diagnostic: Diagnostic {
            category,
            code,
            reply_code: None,
        },
    }
}

struct Ready {
    transport: Arc<dyn EmailTransport>,
    route: EmailRoute,
    message: EmailMessage,
    recipient: String,
    invoice_digest: Option<String>,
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
        let worker = WorkerConfig::default();
        Self {
            pool,
            config,
            registry,
            templates: MailTemplates::new(),
            demo_mode,
            media_storage,
            withdrawal: WithdrawalDestination::NotAnnounced,
            base_backoff_seconds: worker.base_backoff_seconds,
            max_backoff_seconds: worker.max_backoff_seconds,
            visibility_timeout: worker.visibility_timeout,
        }
    }

    /// Use the server-validated withdrawal destination (`GELYAN_WITHDRAWAL_URL`).
    #[must_use]
    pub fn with_withdrawal_destination(mut self, withdrawal: WithdrawalDestination) -> Self {
        self.withdrawal = withdrawal;
        self
    }

    /// Align backoff and lease budget with the worker that runs the jobs.
    #[must_use]
    pub fn with_worker_policy(mut self, worker: &WorkerConfig) -> Self {
        self.base_backoff_seconds = worker.base_backoff_seconds;
        self.max_backoff_seconds = worker.max_backoff_seconds;
        self.visibility_timeout = worker.visibility_timeout;
        self
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn is_demo_mode(&self) -> bool {
        self.demo_mode
    }

    /// Resolve the transport: demo mode ALWAYS selects `capture` (no SMTP connection can be
    /// opened); otherwise the scoped `core_mail.transport` code selects a registered one.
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

    async fn render(&self, prepared: &PreparedContext) -> Result<(String, String), Stop> {
        if prepared.template == EmailTemplateId::WithdrawalAcknowledgment
            || prepared.template == EmailTemplateId::PrivacyResponse
        {
            let part = |name| {
                prepared
                    .ctx
                    .get(name)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| stop(StopKind::Failed, "permanent", "render_failed"))
            };
            return Ok((part("text")?, part("html")?));
        }
        let text = self
            .templates
            .render(prepared.template, MailTemplateVariant::Text, &prepared.ctx)
            .map_err(|_| stop(StopKind::Failed, "permanent", "render_failed"))?;
        let html = self
            .templates
            .render(prepared.template, MailTemplateVariant::Html, &prepared.ctx)
            .map_err(|_| stop(StopKind::Failed, "permanent", "render_failed"))?;
        Ok((text, html))
    }

    async fn attachments(&self, prepared: &PreparedContext) -> Result<Vec<EmailAttachment>, Stop> {
        let mut out = Vec::new();
        if let Some(terms) = &prepared.terms {
            out.push(
                EmailAttachment::new(
                    terms_filename(terms),
                    EmailContentType::text_plain(),
                    terms.content_text.clone().into_bytes(),
                )
                .map_err(|_| stop(StopKind::Failed, "permanent", "attachment_invalid"))?,
            );
        }
        if let Some(artwork) = &prepared.guarantee_pdf {
            let invalid = || stop(StopKind::Failed, "permanent", "attachment_integrity");
            let pdf = STANDARD
                .decode(&artwork.content_text)
                .map_err(|_| invalid())?;
            out.push(
                EmailAttachment::new(
                    "garantie-legale.pdf".to_owned(),
                    EmailContentType::pdf(),
                    pdf,
                )
                .map_err(|_| invalid())?,
            );
        }
        if let Some((invoice_id, digest)) = &prepared.invoice {
            let storage = self
                .media_storage
                .clone()
                .ok_or_else(|| stop(StopKind::Failed, "permanent", "attachment_unavailable"))?;
            // `download_pdf` re-hashes the stored bytes against the sealed digest.
            let pdf = download_pdf(
                &self.pool,
                storage.as_ref(),
                gelyan_ext::AccountingDocumentKind::Invoice,
                *invoice_id,
            )
            .await
            .map_err(|err| match err {
                GelyanError::Conflict { code, .. } if code == "pdf_not_ready" => {
                    stop(StopKind::Wait, "transient", "pdf_not_ready")
                }
                GelyanError::Internal { message } if message.contains("integrity") => {
                    stop(StopKind::Failed, "permanent", "attachment_integrity")
                }
                GelyanError::Internal { message } if message.contains("missing") => {
                    stop(StopKind::Failed, "permanent", "attachment_missing")
                }
                _ => stop(StopKind::Wait, "transient", "attachment_unavailable"),
            })?;
            if &pdf.sha256 != digest {
                return Err(stop(StopKind::Failed, "permanent", "attachment_integrity"));
            }
            out.push(
                EmailAttachment::new(pdf.filename, EmailContentType::pdf(), pdf.bytes)
                    .map_err(|_| stop(StopKind::Failed, "permanent", "attachment_integrity"))?,
            );
        }
        Ok(out)
    }

    /// Everything before the handoff (no transaction held, no recipient I/O).
    async fn prepare(&self, row: &EmailOutboxRow) -> Result<Ready, Stop> {
        let recipient_copy: Option<String> = sqlx::query_scalar(
            "SELECT recipient_email FROM email_outbox_recipients WHERE email_id = $1",
        )
        .bind(row.id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| stop(StopKind::Wait, "transient", "internal_error"))?
        .flatten();

        let settings = resolve_mail_settings(
            &self.pool,
            self.config.as_ref(),
            Scope::Store(row.store_id),
            self.demo_mode,
        )
        .await
        .map_err(|err| match err {
            GelyanError::Validation { .. } | GelyanError::NotFound { .. } => {
                stop(StopKind::Failed, "permanent", "config_invalid")
            }
            _ => stop(StopKind::Wait, "transient", "config_unavailable"),
        })?;
        let transport = self
            .resolve_transport(&settings)
            .map_err(|_| stop(StopKind::Failed, "permanent", "transport_unavailable"))?;
        let route = transport
            .resolve_route(Scope::Store(row.store_id))
            .await
            .map_err(|err| match err.category {
                EmailFailureCategory::Transient => stop(StopKind::Wait, "transient", err.code),
                _ => stop(StopKind::Failed, "permanent", err.code),
            })?;

        // An uncertain attempt is never silently re-routed through another relay.
        let unresolved = self
            .unresolved_request(row.id)
            .await
            .map_err(|_| stop(StopKind::Wait, "transient", "internal_error"))?;
        let moved = |previous: &str| previous != route.relay_id();
        let relay_moved = row.relay_id.as_deref().is_some_and(moved);
        if !row.accept_relay_change {
            if (row.outcome_unresolved && relay_moved) || unresolved.as_deref().is_some_and(moved) {
                return Err(stop(StopKind::Uncertain, "uncertain", "relay_changed"));
            }
            // Refused for certain, but a message attempted through KulaMail keeps its space until
            // someone decides otherwise.
            if relay_moved && row.transport_code.as_deref() == Some(KULAMAIL_TRANSPORT) {
                return Err(stop(StopKind::Failed, "permanent", "relay_changed"));
            }
        }

        let template = EmailTemplateId::parse(&row.template_id);
        let prepared = if template.is_some_and(EmailTemplateId::is_privacy) {
            let key = self.config.privacy_capability_key();
            super::privacy::prepare_privacy_context(
                &self.pool,
                &settings,
                row,
                recipient_copy.as_deref(),
                &key,
            )
            .await
        } else if template.is_some_and(EmailTemplateId::is_account) {
            let key = self.config.account_token_key();
            super::account::prepare_account_context(
                &self.pool,
                &settings,
                row,
                recipient_copy.as_deref(),
                &key,
            )
            .await
        } else {
            prepare_context(
                &self.pool,
                &settings,
                row,
                recipient_copy.as_deref(),
                &self.withdrawal,
            )
            .await
        }
        .map_err(|err| match err {
            PrepareError::Blocked(code) => stop(StopKind::Failed, "permanent", code),
            PrepareError::Failed(code) => stop(StopKind::Failed, "permanent", code),
            PrepareError::NotReady(code) => stop(StopKind::Wait, "transient", code),
            PrepareError::Internal(_) => stop(StopKind::Wait, "transient", "internal_error"),
        })?;
        let (text_body, html_body) = self.render(&prepared).await?;
        let attachments = self.attachments(&prepared).await?;
        let message = EmailMessage {
            scope: Scope::Store(row.store_id),
            from: settings.from_header(),
            reply_to: prepared
                .reply_to
                .clone()
                .or_else(|| settings.reply_to.clone()),
            to: prepared.recipient.clone(),
            subject: prepared
                .ctx
                .get("subject")
                .and_then(serde_json::Value::as_str)
                .map_or_else(
                    || subject_for(prepared.template, &prepared.ctx),
                    str::to_owned,
                ),
            text_body,
            html_body: Some(html_body),
            attachments,
            message_id: row.message_id.clone(),
        };
        Ok(Ready {
            transport,
            route,
            message,
            recipient: prepared.recipient.clone(),
            invoice_digest: prepared.invoice.as_ref().map(|(_, d)| d.clone()),
        })
    }

    /// Relay of a KulaMail request that may have been accepted without proof.
    async fn unresolved_request(&self, email_id: Uuid) -> Result<Option<String>, GelyanError> {
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        Ok(delivery::latest(&mut conn, email_id, false)
            .await?
            .filter(|d| d.outcome_open)
            .map(|d| d.relay_id()))
    }

    fn backoff_for(&self, job: &ClaimedAsyncJob) -> i64 {
        compute_backoff_seconds(
            job.attempts,
            self.base_backoff_seconds,
            self.max_backoff_seconds,
        )
    }

    /// Settle a stop reached before any handoff (`from = in_progress`).
    async fn settle_stop(
        &self,
        row: &EmailOutboxRow,
        job: &ClaimedAsyncJob,
        stop: Stop,
    ) -> Result<(), GelyanError> {
        let (settlement, diagnostic, reschedule) = match stop.settlement {
            StopKind::Failed => (Settlement::Failed, stop.diagnostic, false),
            StopKind::Uncertain => (Settlement::Uncertain, stop.diagnostic, false),
            StopKind::Wait if job.attempts >= job.max_attempts => (
                Settlement::Failed,
                Diagnostic {
                    code: "retries_exhausted",
                    ..stop.diagnostic
                },
                false,
            ),
            StopKind::Wait => (
                Settlement::Retry {
                    backoff_seconds: self.backoff_for(job),
                },
                stop.diagnostic,
                true,
            ),
        };
        // Nothing was sent now, but an earlier request may have been accepted: the message is
        // « à vérifier », never reported as a definite failure.
        let (settlement, diagnostic) = if settlement == Settlement::Failed
            && self.unresolved_request(row.id).await?.is_some()
        {
            (
                Settlement::Uncertain,
                Diagnostic {
                    category: "uncertain",
                    ..diagnostic
                },
            )
        } else {
            (settlement, diagnostic)
        };
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let applied = settle_tx(
            &mut tx,
            row,
            job,
            "in_progress",
            settlement,
            Some(diagnostic),
            None,
        )
        .await?;
        if applied
            && matches!(settlement, Settlement::Failed | Settlement::Uncertain)
            && matches!(
                diagnostic.code,
                "entitlement_revoked" | "recipient_mismatch" | "scope_mismatch"
            )
        {
            // A revoked or inconsistent intent keeps no usable address copy.
            erase_recipient_tx(&mut tx, row.id).await?;
        }
        tx.commit().await.map_err(db_err)?;
        if !applied {
            tracing::warn!(email_id = %row.id, "email lease lost before settling; the new owner decides");
            return Ok(());
        }
        self.alert_delivery(row, settlement, diagnostic);
        if reschedule {
            return Err(GelyanError::ServiceUnavailable {
                message: format!("email delivery rescheduled ({})", diagnostic.code),
            });
        }
        Ok(())
    }

    fn alert_delivery(&self, row: &EmailOutboxRow, settlement: Settlement, d: Diagnostic) {
        if matches!(settlement, Settlement::Retry { .. })
            && row.template_id == EmailTemplateId::WithdrawalAcknowledgment.as_str()
            && matches!(row.budget_used(), 0 | 6 | 30 | 54)
        {
            tracing::warn!(target: "gelyan::alert", email_id = %row.id, code = d.code,
                "priority withdrawal receipt delayed");
        }
        if matches!(settlement, Settlement::Failed | Settlement::Uncertain) {
            // Operator alert (no address, no free text): surfaced by `mail_delivery_health`.
            tracing::error!(
                target: "gelyan::alert",
                email_id = %row.id,
                template = %row.template_id,
                status = if settlement == Settlement::Failed { "failed" } else { "uncertain" },
                code = d.code,
                reply_code = ?d.reply_code,
                "transactional email needs operator attention"
            );
        }
    }

    /// Dispatch one claimed `email.deliver` job.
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

        // ---- 1. Claim ----
        let outcome = {
            let mut tx = self.pool.begin().await.map_err(db_err)?;
            let outcome = claim_email_for_job_tx(&mut tx, email_id, job).await?;
            tx.commit().await.map_err(db_err)?;
            outcome
        };
        let row = match outcome {
            ClaimOutcome::Skip => return Ok(()),
            ClaimOutcome::MarkedUncertain => {
                tracing::error!(
                    target: "gelyan::alert",
                    email_id = %email_id,
                    code = "worker_interrupted_after_handoff",
                    "email handoff outcome unknown after a worker interruption; marked « à vérifier »"
                );
                return Ok(());
            }
            ClaimOutcome::Dispatch(row) => *row,
        };

        // ---- 2. Prepare ----
        let mut ready = match self.prepare(&row).await {
            Ok(ready) => ready,
            Err(stop) => return self.settle_stop(&row, job, stop).await,
        };

        // ---- 3. Begin the attempt (lease budget, final eligibility, relay recorded) ----
        let budget = self.remaining_lease(job);
        if budget < MIN_SEND_BUDGET + LEASE_MARGIN {
            return self
                .settle_stop(
                    &row,
                    job,
                    stop(StopKind::Wait, "transient", "lease_budget_exhausted"),
                )
                .await;
        }
        let send_budget = budget - LEASE_MARGIN;
        let subject = ["privacy_request_id", "withdrawal_id", "order_id"]
            .into_iter()
            .find_map(|field| row.payload_uuid(field))
            .unwrap_or(row.id);
        let mut conn = self.pool.acquire().await.map_err(db_err)?;
        let key: i64 = sqlx::query_scalar(
            "SELECT hashtextextended('gelyan:mail-eligibility:' || $1::uuid::text, 0)",
        )
        .bind(subject)
        .fetch_one(&mut *conn)
        .await
        .map_err(db_err)?;
        let lock = PgAdvisoryLock::with_key(PgAdvisoryLockKey::BigInt(key));
        let mut handoff = match lock.try_acquire(conn).await.map_err(db_err)? {
            sqlx::Either::Left(guard) => guard,
            sqlx::Either::Right(conn) => {
                drop(conn);
                return self
                    .settle_stop(
                        &row,
                        job,
                        stop(StopKind::Wait, "transient", "eligibility_busy"),
                    )
                    .await;
            }
        };
        let mut request = None;
        {
            let mut tx = handoff.as_mut().begin().await.map_err(db_err)?;
            if let Some(code) = final_eligibility_tx(
                &mut tx,
                &row,
                &ready.recipient,
                ready.invoice_digest.as_deref(),
            )
            .await?
            {
                tx.rollback().await.map_err(db_err)?;
                handoff.release_now().await.map_err(db_err)?;
                return self
                    .settle_stop(&row, job, stop(StopKind::Failed, "permanent", code))
                    .await;
            }
            let started = begin_attempt_tx(
                &mut tx,
                &row,
                job,
                ready.transport.code(),
                ready.route.relay_id(),
            )
            .await?;
            if started && ready.transport.code() == KULAMAIL_TRANSPORT {
                let key = delivery::digest_key(&self.config);
                match delivery::bind_attempt_tx(&mut tx, &key, &row, &ready.route, &ready.message)
                    .await?
                {
                    Binding::Bound(route, delivery_id) => {
                        ready.route = route;
                        let started_at: OffsetDateTime = sqlx::query_scalar("SELECT now()")
                            .fetch_one(&mut *tx)
                            .await
                            .map_err(db_err)?;
                        request = Some((delivery_id, started_at));
                    }
                    Binding::Refused(err) => {
                        // No attempt is counted: the request never left.
                        tx.rollback().await.map_err(db_err)?;
                        handoff.release_now().await.map_err(db_err)?;
                        let kind = match err.category {
                            EmailFailureCategory::Uncertain => StopKind::Uncertain,
                            _ => StopKind::Failed,
                        };
                        return self
                            .settle_stop(&row, job, stop(kind, err.category.as_str(), err.code))
                            .await;
                    }
                }
            }
            tx.commit().await.map_err(db_err)?;
            if !started {
                tracing::warn!(email_id = %email_id, "email lease lost before the handoff; nothing sent");
                return Ok(());
            }
        }

        // ---- 4. Handoff, strictly after commit, bounded by the remaining lease ----
        let result = match tokio::time::timeout(
            send_budget,
            ready.transport.send(&ready.route, &ready.message),
        )
        .await
        {
            Ok(result) => result,
            Err(_elapsed) => Err(EmailTransportError::uncertain("send_deadline_exceeded")),
        };
        handoff.release_now().await.map_err(db_err)?;

        // ---- 5. Settle from `sending` ----
        self.settle_handoff(&row, job, request, result).await
    }

    fn remaining_lease(&self, job: &ClaimedAsyncJob) -> Duration {
        let expires = job.locked_at + self.visibility_timeout;
        let left = expires - OffsetDateTime::now_utc();
        Duration::try_from(left).unwrap_or(Duration::ZERO)
    }

    /// Settlement of an established non-acceptance or an unknown outcome.
    fn after_failure(
        &self,
        row: &EmailOutboxRow,
        job: &ClaimedAsyncJob,
        err: EmailTransportError,
        replayable: bool,
    ) -> (Settlement, Diagnostic) {
        let d = Diagnostic {
            category: err.category.as_str(),
            code: err.code,
            reply_code: err.reply_code,
        };
        // This attempt was counted when the handoff started.
        let exhausted =
            row.budget_used() + 1 >= row.max_attempts || job.attempts >= job.max_attempts;
        let retry = Settlement::Retry {
            backoff_seconds: self
                .backoff_for(job)
                .max(i64::from(err.retry_after_seconds.unwrap_or(0))),
        };
        match err.category {
            EmailFailureCategory::Uncertain if replayable && !exhausted => (retry, d),
            EmailFailureCategory::Uncertain => (Settlement::Uncertain, d),
            EmailFailureCategory::Permanent => (Settlement::Failed, d),
            EmailFailureCategory::Transient if exhausted => (
                Settlement::Failed,
                Diagnostic {
                    code: "retries_exhausted",
                    ..d
                },
            ),
            EmailFailureCategory::Transient => (retry, d),
        }
    }

    async fn settle_handoff(
        &self,
        row: &EmailOutboxRow,
        job: &ClaimedAsyncJob,
        request: Option<(Uuid, OffsetDateTime)>,
        result: Result<EmailSendReceipt, EmailTransportError>,
    ) -> Result<(), GelyanError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let fact = match request {
            Some((request, started_at)) => {
                load_row_tx(&mut tx, row.id).await?;
                if !job_lease_held_tx(&mut tx, job).await? {
                    // Another worker owns the message. The answer stays a proof of this request.
                    delivery::record_answer_tx(&mut tx, request, started_at, &result).await?;
                    tx.commit().await.map_err(db_err)?;
                    tracing::warn!(email_id = %row.id, "email lease lost during the handoff; the new owner decides");
                    return Ok(());
                }
                Some(
                    delivery::settle_answer_tx(&mut tx, row.id, request, started_at, &result)
                        .await?,
                )
            }
            None => None,
        };
        let (settlement, diagnostic, accepted) = match (fact, result) {
            (Some(HandoffFact::Accepted(proof)), _) => (Settlement::Sent, None, Some(proof)),
            (Some(HandoffFact::Suppressed), _) => (
                Settlement::Failed,
                Some(Diagnostic {
                    category: "permanent",
                    code: "kulamail_suppressed",
                    reply_code: None,
                }),
                None,
            ),
            (Some(HandoffFact::Unresolved { error, replayable }), _) => {
                let error = EmailTransportError {
                    category: EmailFailureCategory::Uncertain,
                    ..error
                };
                let (settlement, d) = self.after_failure(row, job, error, replayable);
                (settlement, Some(d), None)
            }
            (Some(HandoffFact::Refused(err)), _) | (None, Err(err)) => {
                let (settlement, d) = self.after_failure(row, job, err, false);
                (settlement, Some(d), None)
            }
            (None, Ok(receipt)) => (
                Settlement::Sent,
                None,
                Some(Acceptance {
                    provider_message_id: receipt.provider_message_id,
                    at: None,
                }),
            ),
        };
        let applied = settle_tx(
            &mut tx,
            row,
            job,
            "sending",
            settlement,
            diagnostic,
            accepted.as_ref(),
        )
        .await?;
        tx.commit().await.map_err(db_err)?;
        if !applied {
            // The lease was reclaimed during the handoff: the new owner decides.
            tracing::warn!(email_id = %row.id, "email lease lost while recording the handoff outcome");
            return Ok(());
        }
        if let Some(d) = diagnostic {
            self.alert_delivery(row, settlement, d);
            if matches!(settlement, Settlement::Retry { .. }) {
                return Err(GelyanError::ServiceUnavailable {
                    message: format!("email delivery rescheduled ({})", d.code),
                });
            }
        }
        Ok(())
    }
}

/// French subject of each contract.
fn subject_for(template: EmailTemplateId, ctx: &serde_json::Value) -> String {
    let get = |a: &str, b: &str| {
        ctx.get(a)
            .and_then(|o| o.get(b))
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_owned()
    };
    let shop = get("shop", "name");
    match template {
        EmailTemplateId::OrderConfirmation => {
            format!(
                "Confirmation de votre commande {} — {shop}",
                get("order", "number")
            )
        }
        EmailTemplateId::Invoice => format!("Votre facture {} — {shop}", get("invoice", "number")),
        EmailTemplateId::ShipmentTracking => format!(
            "Votre expédition {} a été envoyée — {shop}",
            get("shipment", "number")
        ),
        EmailTemplateId::GuestTrackingLink => {
            format!(
                "Suivi de votre commande {} — {shop}",
                get("order", "number")
            )
        }
        EmailTemplateId::PasswordReset => {
            format!("Réinitialisation de votre mot de passe — {shop}")
        }
        EmailTemplateId::WithdrawalAcknowledgment => {
            format!("Accusé de réception de votre rétractation — {shop}")
        }
        EmailTemplateId::PrivacyVerification => {
            format!("Confirmez votre demande relative à vos données — {shop}")
        }
        EmailTemplateId::PrivacyExportReady => {
            format!("Votre copie de données personnelles est prête — {shop}")
        }
        EmailTemplateId::EmailVerification => format!("Confirmez votre adresse e-mail — {shop}"),
        EmailTemplateId::AccountExists => format!("Votre compte existe déjà — {shop}"),
        EmailTemplateId::EmailChangeVerification => {
            format!("Confirmez votre nouvelle adresse e-mail — {shop}")
        }
        EmailTemplateId::EmailChangeNotice => {
            format!("Demande de changement d'adresse e-mail — {shop}")
        }
        EmailTemplateId::PasswordChanged => format!("Votre mot de passe a été modifié — {shop}"),
        EmailTemplateId::ContactMessage => {
            let subject = ctx
                .get("contact")
                .and_then(|c| c.get("subject_label"))
                .and_then(|v| v.as_str())
                .unwrap_or("Autre");
            format!("Nouveau message de contact « {subject} » — {shop}")
        }
        EmailTemplateId::PrivacyResponse => {
            if ctx.get("kind").and_then(|k| k.as_str()) == Some("extension") {
                format!("Prolongation du délai de réponse à votre demande — {shop}")
            } else {
                format!("Réponse à votre demande relative à vos données — {shop}")
            }
        }
    }
}

/// Public subject builder (contract tests).
#[must_use]
pub fn subject_of(template: EmailTemplateId, ctx: &serde_json::Value) -> String {
    subject_for(template, ctx)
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

/// `async_jobs` handler for provider feedback. It needs the pool that sees privacy messages.
pub struct KulamailJobHandler {
    service: Arc<super::kulamail::KulamailService>,
}

impl KulamailJobHandler {
    #[must_use]
    pub const fn new(service: Arc<super::kulamail::KulamailService>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl AsyncJobHandler for KulamailJobHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        if job.job_type == super::kulamail::JOB_TYPE_KULAMAIL_SWEEP {
            return self.service.sweep().await.map(|_| ());
        }
        let event_id = job
            .payload
            .get("event_id")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| GelyanError::Validation {
                code: "invalid_job_payload".to_owned(),
                message: "a KulaMail event job is missing event_id".to_owned(),
                fields: Default::default(),
            })?;
        super::kulamail::feedback::process_event(&self.service.pool, event_id).await
    }
}

// ============================================================================
// Admin outbox queries (queue monitoring + safe retry)
// ============================================================================

/// Maximum length of the private search term (sent in a request body, never in a URL).
pub const MAIL_SEARCH_MAX_LEN: usize = 100;

/// Filter for the Admin queue (`POST /api/admin/v1/mail/outbox/search`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EmailOutboxFilter {
    pub status: Option<String>,
    pub template: Option<String>,
    /// Recipient address, message id or business reference (body only, never in a URL).
    pub q: Option<String>,
    pub store_id: Option<Uuid>,
    pub order_id: Option<Uuid>,
    /// State shown to the operator (`mail_delivery_states.state`).
    pub state: Option<String>,
    /// Only the messages that wait for an operator decision.
    pub attention: bool,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// Business reference of the record an intent belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailContext {
    /// `order` | `invoice` | `shipment` | `withdrawal` | `contact`.
    pub kind: String,
    /// Order, invoice or shipment number (never a UUID).
    pub reference: Option<String>,
    pub order_id: Option<Uuid>,
    pub withdrawal_id: Option<Uuid>,
}

/// One outbox row for the Admin queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmailOutboxListItem {
    pub id: Uuid,
    pub store_id: Uuid,
    pub template_id: String,
    pub template_version: String,
    pub recipient_role: String,
    /// `None` once the private copy is erased or the source record anonymized.
    pub recipient_email: Option<String>,
    pub status: String,
    /// Real attempts in the current budget / attempts allowed per budget.
    pub attempts: i32,
    pub max_attempts: i32,
    pub failure_category: Option<String>,
    pub failure_code: Option<String>,
    pub smtp_reply_code: Option<i32>,
    pub transport_code: Option<String>,
    pub message_id: String,
    pub context: EmailContext,
    /// Start of the last handoff (not an acceptance).
    pub last_attempt_at: Option<OffsetDateTime>,
    /// Transport acceptance confirmed (status `sent` only).
    pub accepted_at: Option<OffsetDateTime>,
    /// Scheduled next try (status `pending` only).
    pub next_attempt_at: Option<OffsetDateTime>,
    /// The intent is « à vérifier » because the relay changed: a retry needs an explicit
    /// decision to use the new relay.
    pub requires_relay_decision: bool,
    /// Combined state: handoff, then remote outcome when the provider reports one.
    pub state: String,
    /// `transient` | `permanent` | `blocked` for a message refused after acceptance.
    pub state_reason: Option<String>,
    pub state_at: OffsetDateTime,
    /// Accepted by the provider more than an hour ago without any outcome since.
    pub unconfirmed: bool,
    /// Sent through a test space: the outcome is simulated and no customer received anything.
    pub simulated: bool,
    pub needs_attention: bool,
    pub created_at: OffsetDateTime,
}

/// One dated fact about a message. `source` tells who established it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct DeliveryFact {
    /// `gelyan` | `provider` | `operator`.
    pub source: String,
    pub code: String,
    pub detail: Option<String>,
    pub actor_name: Option<String>,
    pub at: OffsetDateTime,
}

/// What an operator may do now with a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeliveryActions {
    pub can_retry: bool,
    /// Confirmation required with a retry, if any.
    pub required_basis: Option<DecisionBasis>,
    /// Reasons that the recorded facts allow to stop following this message. Empty when there is
    /// nothing to close.
    pub close_bases: Vec<DecisionBasis>,
    /// A status lookup is possible (full-access key stored, address not erased).
    pub can_check: bool,
    /// Without that key, the operator checks this message in the provider's own interface.
    pub check_at_provider: bool,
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
    pub provider_message_id: Option<String>,
    /// Non-secret relay identity recorded with the last attempt.
    pub relay_id: Option<String>,
    pub provider_space: Option<String>,
    pub provider_test_mode: bool,
    pub last_checked_at: Option<OffsetDateTime>,
    pub last_check_code: Option<String>,
    pub timeline: Vec<DeliveryFact>,
    pub actions: DeliveryActions,
    /// State shown to the operator, to send back with a decision.
    pub revision: String,
    pub updated_at: OffsetDateTime,
}

/// Every value of `mail_delivery_states.state`.
pub const DELIVERY_STATES: [&str; 14] = [
    "waiting",
    "sending",
    "relayed",
    "captured",
    "accepted",
    "sent",
    "delayed",
    "delivered",
    "bounced",
    "complained",
    "blocked",
    "cancelled",
    "failed",
    "to_check",
];

const LIST_SELECT: &str = r#"
    SELECT e.id, e.store_id, e.template_id, e.template_version, e.recipient_role, e.status,
           e.attempts, e.attempt_base, e.max_attempts, e.failure_category, e.failure_code,
           e.smtp_reply_code, e.transport_code, e.message_id, e.last_attempt_at, e.accepted_at,
           e.run_at, e.created_at, e.updated_at, e.idempotency_key, e.provider_message_id,
           e.relay_id, e.payload->>'withdrawal_id' AS withdrawal_id,
           ds.state, ds.reason AS state_reason, ds.state_at, ds.unconfirmed, ds.simulated, ds.needs_attention,
           CASE WHEN e.payload ? 'order_id' AND o.id IS NULL THEN NULL
                WHEN o.anonymized_at IS NULL THEN r.recipient_email END AS recipient_email,
           o.id AS order_id, o.order_number, i.invoice_number, s.shipment_number
    FROM email_outbox e
    JOIN mail_delivery_states ds ON ds.email_id = e.id
    LEFT JOIN email_outbox_recipients r ON r.email_id = e.id
    LEFT JOIN orders o ON o.id = (e.payload->>'order_id')::uuid
    LEFT JOIN invoices i ON i.id = (e.payload->>'invoice_id')::uuid
    LEFT JOIN shipments s ON s.id = (e.payload->>'shipment_id')::uuid
"#;

const LIST_WHERE: &str = r#"
    WHERE ($1::text IS NULL OR e.status = $1)
      AND left(e.template_id, 8) <> 'privacy_'
      AND ($2::text IS NULL OR e.template_id = $2)
      AND ($3::uuid IS NULL OR e.store_id = $3)
      AND ($4::text IS NULL
           OR (o.anonymized_at IS NULL AND (NOT e.payload ? 'order_id' OR o.id IS NOT NULL)
               AND r.recipient_email ILIKE '%' || $4 || '%')
           OR e.message_id ILIKE '%' || $4 || '%'
           OR o.order_number ILIKE '%' || $4 || '%'
           OR i.invoice_number ILIKE '%' || $4 || '%'
           OR s.shipment_number ILIKE '%' || $4 || '%')
      AND ($5::uuid IS NULL OR e.payload->>'order_id' = $5::text)
      AND ($6::text IS NULL OR ds.state = $6)
      AND (NOT $7 OR ds.needs_attention)
"#;

fn item_from_row(r: &sqlx::postgres::PgRow) -> Result<EmailOutboxListItem, GelyanError> {
    let template_id: String = r.try_get("template_id").map_err(db_err)?;
    let status: String = r.try_get("status").map_err(db_err)?;
    let invoice_number: Option<String> = r.try_get("invoice_number").map_err(db_err)?;
    let shipment_number: Option<String> = r.try_get("shipment_number").map_err(db_err)?;
    let order_number: Option<String> = r.try_get("order_number").map_err(db_err)?;
    let withdrawal_id = r
        .try_get::<Option<String>, _>("withdrawal_id")
        .map_err(db_err)?
        .and_then(|id| Uuid::parse_str(&id).ok());
    let (kind, reference) = match template_id.as_str() {
        "invoice" => ("invoice", invoice_number),
        "shipment_tracking" => ("shipment", shipment_number),
        "withdrawal_acknowledgment" => ("withdrawal", None),
        "contact_message" => ("contact", None),
        _ => ("order", order_number),
    };
    let context = EmailContext {
        kind: kind.to_owned(),
        reference,
        order_id: r.try_get("order_id").map_err(db_err)?,
        withdrawal_id,
    };
    let attempts: i32 = r.try_get("attempts").map_err(db_err)?;
    let attempt_base: i32 = r.try_get("attempt_base").map_err(db_err)?;
    let failure_code: Option<String> = r.try_get("failure_code").map_err(db_err)?;
    let run_at: OffsetDateTime = r.try_get("run_at").map_err(db_err)?;
    Ok(EmailOutboxListItem {
        id: r.try_get("id").map_err(db_err)?,
        store_id: r.try_get("store_id").map_err(db_err)?,
        template_version: r.try_get("template_version").map_err(db_err)?,
        recipient_role: r.try_get("recipient_role").map_err(db_err)?,
        recipient_email: r.try_get("recipient_email").map_err(db_err)?,
        attempts: attempts - attempt_base,
        max_attempts: r.try_get("max_attempts").map_err(db_err)?,
        failure_category: r.try_get("failure_category").map_err(db_err)?,
        requires_relay_decision: matches!(status.as_str(), "failed" | "uncertain")
            && failure_code.as_deref() == Some("relay_changed"),
        failure_code,
        smtp_reply_code: r.try_get("smtp_reply_code").map_err(db_err)?,
        transport_code: r.try_get("transport_code").map_err(db_err)?,
        message_id: r.try_get("message_id").map_err(db_err)?,
        context,
        last_attempt_at: r.try_get("last_attempt_at").map_err(db_err)?,
        accepted_at: r.try_get("accepted_at").map_err(db_err)?,
        next_attempt_at: (status == "pending").then_some(run_at),
        state: r.try_get("state").map_err(db_err)?,
        state_reason: r.try_get("state_reason").map_err(db_err)?,
        state_at: r.try_get("state_at").map_err(db_err)?,
        unconfirmed: r.try_get("unconfirmed").map_err(db_err)?,
        simulated: r.try_get("simulated").map_err(db_err)?,
        needs_attention: r.try_get("needs_attention").map_err(db_err)?,
        created_at: r.try_get("created_at").map_err(db_err)?,
        template_id,
        status,
    })
}

fn invalid_filter(field: &str, message: &str) -> GelyanError {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(field.to_owned(), vec![message.to_owned()]);
    GelyanError::Validation {
        code: "validation_failed".to_owned(),
        message: message.to_owned(),
        fields,
    }
}

/// List the delivery queue (newest first), optionally filtered.
pub async fn list_email_outbox(
    pool: &PgPool,
    filter: &EmailOutboxFilter,
) -> Result<EmailOutboxListResponse, GelyanError> {
    let limit = filter.limit.unwrap_or(25).clamp(1, 100);
    let offset = filter.offset.unwrap_or(0).clamp(0, 1_000_000);
    let status = filter
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(status) = status
        && !matches!(
            status,
            "pending" | "in_progress" | "sending" | "sent" | "failed" | "uncertain"
        )
    {
        return Err(invalid_filter("status", "unknown delivery status"));
    }
    let state = filter
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(state) = state
        && !DELIVERY_STATES.contains(&state)
    {
        return Err(invalid_filter("state", "unknown delivery state"));
    }
    let template = filter
        .template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(template) = template
        && EmailTemplateId::parse(template).is_none()
    {
        return Err(invalid_filter("template", "unknown message template"));
    }
    let q = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(q) = q
        && q.chars().count() > MAIL_SEARCH_MAX_LEN
    {
        return Err(invalid_filter(
            "q",
            "search term is limited to 100 characters",
        ));
    }
    // LIKE metacharacters are matched literally.
    let q = q.map(|q| {
        q.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    });

    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{LIST_SELECT} {LIST_WHERE} ORDER BY e.created_at DESC, e.id DESC LIMIT $8 OFFSET $9"
    )))
    .bind(status)
    .bind(template)
    .bind(filter.store_id)
    .bind(q.as_deref())
    .bind(filter.order_id)
    .bind(state)
    .bind(filter.attention)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*) FROM email_outbox e
           JOIN mail_delivery_states ds ON ds.email_id = e.id
           LEFT JOIN email_outbox_recipients r ON r.email_id = e.id
           LEFT JOIN orders o ON o.id = (e.payload->>'order_id')::uuid
           LEFT JOIN invoices i ON i.id = (e.payload->>'invoice_id')::uuid
           LEFT JOIN shipments s ON s.id = (e.payload->>'shipment_id')::uuid
           {LIST_WHERE}"#
    )))
    .bind(status)
    .bind(template)
    .bind(filter.store_id)
    .bind(q.as_deref())
    .bind(filter.order_id)
    .bind(state)
    .bind(filter.attention)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    let items = rows
        .iter()
        .map(item_from_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(EmailOutboxListResponse { items, total })
}

/// Fetch one row for the Admin detail view. One snapshot for the state, its revision, the possible
/// decisions and the timeline: a decision must not cover a fact that the page does not show.
pub async fn get_email_outbox_detail(
    pool: &PgPool,
    id: Uuid,
) -> Result<EmailOutboxDetail, GelyanError> {
    let mut conn = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .map_err(db_err)?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{LIST_SELECT} WHERE e.id = $1 AND left(e.template_id, 8) <> 'privacy_'"
    )))
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("email_outbox {id}"),
    })?;
    let item = item_from_row(&row)?;
    let request = delivery::latest(&mut conn, id, false).await?;
    type ProviderRow = (String, bool, bool, Option<OffsetDateTime>, Option<String>);
    let provider: Option<ProviderRow> = sqlx::query_as(
        "SELECT c.space_name, c.mode = 'test', c.full_key IS NOT NULL,
                    d.last_checked_at, d.last_check_code
             FROM kulamail_deliveries d JOIN kulamail_connections c ON c.id = d.connection_id
             WHERE d.email_id = $1 ORDER BY d.generation DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    let (close_bases, revision): (Vec<DecisionBasis>, String) = {
        let (bases, revision): (Vec<String>, String) = sqlx::query_as(
            "SELECT close_bases, revision FROM mail_delivery_states WHERE email_id = $1",
        )
        .bind(id)
        .fetch_one(&mut *conn)
        .await
        .map_err(db_err)?;
        let bases = bases
            .iter()
            .filter_map(|basis| DecisionBasis::parse(basis))
            .collect();
        (bases, revision)
    };
    let timeline = sqlx::query_as(TIMELINE)
        .bind(id)
        .fetch_all(&mut *conn)
        .await
        .map_err(db_err)?;
    conn.commit().await.map_err(db_err)?;
    let retryable = matches!(item.status.as_str(), "failed" | "uncertain")
        && !item
            .failure_code
            .as_deref()
            .is_some_and(delivery::address_refused)
        && item.recipient_email.is_some();
    let followed = request.as_ref().is_some_and(|d| d.request_digest.is_some());
    let has_key = provider.as_ref().is_some_and(|(_, _, key, ..)| *key);
    let actions = DeliveryActions {
        can_retry: retryable,
        required_basis: request
            .as_ref()
            .filter(|_| retryable)
            .and_then(|d| delivery::needed_basis(d, item.failure_code.as_deref(), false)),
        close_bases: if item.needs_attention {
            close_bases
        } else {
            Vec::new()
        },
        can_check: followed && has_key,
        check_at_provider: followed
            && !has_key
            && (item.unconfirmed || request.as_ref().is_some_and(|d| d.outcome_open)),
    };
    let (provider_space, provider_test_mode, last_checked_at, last_check_code) = provider
        .map_or((None, false, None, None), |(space, test, _, at, code)| {
            (Some(space), test, at, code)
        });
    Ok(EmailOutboxDetail {
        item,
        idempotency_key: row.try_get("idempotency_key").map_err(db_err)?,
        provider_message_id: row
            .try_get::<Option<String>, _>("provider_message_id")
            .map_err(db_err)?
            .or(request.and_then(|d| d.provider_message_id)),
        relay_id: row.try_get("relay_id").map_err(db_err)?,
        provider_space,
        provider_test_mode,
        last_checked_at,
        last_check_code,
        timeline,
        actions,
        revision,
        updated_at: row.try_get("updated_at").map_err(db_err)?,
    })
}

/// Handoff, remote and operator facts of one message in a single order. A stage reported by
/// several sources appears once, at its earliest provider time.
const TIMELINE: &str = r#"
    SELECT source, code, detail, actor_name, at FROM (
        SELECT 'gelyan' AS source, 'created' AS code, NULL AS detail, NULL AS actor_name,
               e.created_at AS at, 0 AS n
        FROM email_outbox e WHERE e.id = $1
        UNION ALL
        SELECT 'gelyan', CASE WHEN e.transport_code = 'capture' THEN 'captured' ELSE 'relayed' END,
               NULL, NULL, e.accepted_at, 1
        FROM email_outbox e
        WHERE e.id = $1 AND e.status = 'sent' AND e.transport_code IS DISTINCT FROM 'kulamail'
        UNION ALL
        SELECT 'gelyan', CASE e.status WHEN 'uncertain' THEN 'to_check' WHEN 'failed' THEN 'failed'
                              ELSE 'retry_planned' END,
               e.failure_code, NULL, COALESCE(e.last_attempt_at, e.updated_at), 3
        FROM email_outbox e
        WHERE e.id = $1 AND e.failure_code IS NOT NULL AND e.failure_code <> 'kulamail_suppressed'
        UNION ALL
        SELECT 'provider', v.event_type, v.reason, NULL, v.occurred_at, 2
        FROM (SELECT DISTINCT ON (n.delivery_id, n.event_type,
                                  CASE WHEN n.event_type = 'delayed' THEN n.occurred_at END)
                     n.event_type, n.reason, n.occurred_at
              FROM kulamail_events n JOIN kulamail_deliveries d ON d.id = n.delivery_id
              WHERE d.email_id = $1
              ORDER BY n.delivery_id, n.event_type,
                       CASE WHEN n.event_type = 'delayed' THEN n.occurred_at END, n.occurred_at, n.id) v
        UNION ALL
        SELECT 'operator', m.kind, m.basis, concat_ws(' ', u.first_name, u.last_name), m.recorded_at, 4
        FROM mail_delivery_decisions m JOIN admin_users u ON u.id = m.actor_id WHERE m.email_id = $1
        UNION ALL
        SELECT 'operator', 'handed_over', h.channel, concat_ws(' ', u.first_name, u.last_name),
               h.handed_at, 5
        FROM email_outbox e JOIN withdrawal_receipt_handoffs h
             ON h.withdrawal_id = (e.payload ->> 'withdrawal_id')::uuid
        JOIN admin_users u ON u.id = h.actor_id
        WHERE e.id = $1 AND e.template_id = 'withdrawal_acknowledgment'
    ) facts ORDER BY at, n
"#;

/// Safe manual retry (Admin): atomically reserves a `failed` / `uncertain` intent for ONE new
/// job with a fresh attempt budget and the SAME stable `message_id`. Concurrent requests get
/// `409 not_retryable`; `sent` rows get `409 already_sent`. `accept_relay_change` is the
/// explicit decision required to retry an uncertain delivery through a different relay.
pub async fn retry_email_outbox(
    pool: &PgPool,
    id: Uuid,
    actor_id: Uuid,
    accept_relay_change: bool,
    basis: Option<DecisionBasis>,
) -> Result<EmailOutboxDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let ordinary: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM email_outbox WHERE id = $1 AND left(template_id, 8) <> 'privacy_')",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if !ordinary {
        return Err(GelyanError::NotFound {
            resource: "email delivery".to_owned(),
        });
    }
    reserve_manual_retry_tx(&mut tx, id, actor_id, accept_relay_change, basis).await?;
    tx.commit().await.map_err(db_err)?;
    get_email_outbox_detail(pool, id).await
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
            transport: "smtp".to_owned(),
            links_base_url: "http://127.0.0.1:4200".to_owned(),
        };
        let transport = service
            .resolve_transport(&settings)
            .expect("demo mode must resolve the capture transport");
        assert_eq!(transport.code(), "capture");
    }
}
