use std::sync::Arc;

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gelyan_ext::{AccountingDocumentKind, MediaStorage};
use gelyan_types::GelyanError;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgPool, postgres::PgAdvisoryLock};
use uuid::Uuid;

use crate::invoicing::db_err;
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob};

use super::{PRIVATE_STORAGE_PREFIX, document::load_document, is_invoice, render, render_error};

#[derive(sqlx::FromRow)]
struct PdfState {
    number: String,
    pdf_storage_key: Option<String>,
    pdf_sha256: Option<String>,
}

async fn pdf_state(
    conn: &mut sqlx::PgConnection,
    kind: AccountingDocumentKind,
    id: Uuid,
) -> Result<Option<PdfState>, GelyanError> {
    sqlx::query_as!(
        PdfState,
        r#"
        SELECT invoice_number AS "number!", pdf_storage_key, pdf_sha256
        FROM invoices WHERE id = $1 AND $2 AND anonymized_at IS NULL
        UNION ALL
        SELECT credit_memo_number, pdf_storage_key, pdf_sha256
        FROM credit_memos WHERE id = $1 AND NOT $2 AND anonymized_at IS NULL
        "#,
        id,
        is_invoice(kind),
    )
    .fetch_optional(conn)
    .await
    .map_err(db_err)
}

/// File payload verified against the digest sealed on the accounting document.
pub struct PrivatePdf {
    pub filename: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

/// Read a sealed document from private media and verify integrity before returning its bytes.
pub async fn download_pdf(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    kind: AccountingDocumentKind,
    id: Uuid,
) -> Result<PrivatePdf, GelyanError> {
    let state = {
        let mut conn = pool.acquire().await.map_err(db_err)?;
        pdf_state(&mut conn, kind, id).await?
    }
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("accounting PDF {id}"),
    })?;
    let file = read_sealed_pdf(storage, &state).await?;
    let unchanged = pdf_state(&mut *pool.acquire().await.map_err(db_err)?, kind, id)
        .await?
        .is_some_and(|latest| {
            latest.pdf_storage_key == state.pdf_storage_key && latest.pdf_sha256 == state.pdf_sha256
        });
    if !unchanged {
        return Err(GelyanError::NotFound {
            resource: format!("accounting PDF {id}"),
        });
    }
    Ok(file)
}

/// Read one still-retained document through the audited archive.
pub async fn download_archived_pdf(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    kind: AccountingDocumentKind,
    id: Uuid,
    admin: Uuid,
    purpose: &str,
) -> Result<PrivatePdf, GelyanError> {
    let kind = if is_invoice(kind) {
        "invoice"
    } else {
        "credit_memo"
    };
    let state = async {
        sqlx::query_as::<_, PdfState>("SELECT * FROM privacy_archive_document($1, $2, $3, $4)")
            .bind(kind)
            .bind(id)
            .bind(admin)
            .bind(purpose)
            .fetch_optional(pool)
            .await
            .map_err(crate::privacy::db_error)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: "archived accounting PDF".to_owned(),
            })
    };
    let before = state.await?;
    let file = read_sealed_pdf(storage, &before).await?;
    let after: Option<(String, String)> = sqlx::query_as(
        "SELECT pdf_storage_key, pdf_sha256 FROM privacy_archive_document($1, $2, $3, $4)",
    )
    .bind(kind)
    .bind(id)
    .bind(admin)
    .bind(purpose)
    .fetch_optional(pool)
    .await
    .map_err(crate::privacy::db_error)?;
    if !after.is_some_and(|(key, sha)| {
        Some(&key) == before.pdf_storage_key.as_ref() && sha == file.sha256
    }) {
        return Err(GelyanError::NotFound {
            resource: "archived accounting PDF".to_owned(),
        });
    }
    Ok(file)
}

async fn read_sealed_pdf(
    storage: &dyn MediaStorage,
    state: &PdfState,
) -> Result<PrivatePdf, GelyanError> {
    let (Some(key), Some(sha256)) = (&state.pdf_storage_key, &state.pdf_sha256) else {
        return Err(GelyanError::Conflict {
            code: "pdf_not_ready".to_owned(),
            message: "The Factur-X PDF is still being rendered".to_owned(),
        });
    };
    if !key.starts_with("accounting/") {
        return Err(render_error("invalid sealed accounting storage key"));
    }
    let bytes = storage
        .get(key)
        .await?
        .ok_or_else(|| render_error("sealed PDF is missing"))?;
    if digest(&bytes) != *sha256 {
        return Err(render_error(
            "sealed PDF failed its SHA-256 integrity check",
        ));
    }
    Ok(PrivatePdf {
        filename: format!("{}.pdf", safe_filename(&state.number)),
        sha256: sha256.clone(),
        bytes,
    })
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn safe_filename(number: &str) -> String {
    const ESCAPED: &str = ".facturx-";
    if !number.starts_with(ESCAPED)
        && number
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        number.to_owned()
    } else {
        // Encode legacy prefixes containing spaces, non-ASCII characters, or path separators.
        // Reserve the encoded prefix so a literal number cannot collide with an encoded number.
        format!("{ESCAPED}{}", URL_SAFE_NO_PAD.encode(number))
    }
}

/// Recover pre-existing unsealed documents after registering the Factur-X handler.
pub async fn recover_unsealed_documents(pool: &PgPool) -> Result<i64, GelyanError> {
    sqlx::query_scalar!(r#"SELECT enqueue_unsealed_facturx_documents() AS "enqueued!""#)
        .fetch_one(pool)
        .await
        .map_err(db_err)
}

#[derive(Deserialize)]
struct RenderJob {
    document_type: AccountingDocumentKind,
    document_id: Uuid,
    /// Legacy P1.3a field, ignored: the decision to mail a sealed invoice is the durable
    /// `invoice_seal_notifications` row written at issuance, never a job payload flag (a
    /// recovery job re-enqueued by SQL loses payload fields).
    #[serde(default, rename = "notify_on_seal")]
    _legacy_notify_on_seal: Option<bool>,
}

/// Renders and seals the immutable accounting document associated with a worker job.
pub struct FacturxRenderHandler {
    pool: PgPool,
    storage: Arc<dyn MediaStorage>,
}

impl FacturxRenderHandler {
    #[must_use]
    pub fn new(pool: PgPool, storage: Arc<dyn MediaStorage>) -> Self {
        Self { pool, storage }
    }
}

#[async_trait]
impl AsyncJobHandler for FacturxRenderHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let RenderJob {
            document_type: kind,
            document_id: id,
            ..
        } = serde_json::from_value(job.payload.clone()).map_err(render_error)?;
        let target = if is_invoice(kind) {
            "invoice"
        } else {
            "credit_memo"
        };
        let (doc, legal_entity) = {
            let mut tx = self.pool.begin().await.map_err(db_err)?;
            crate::privacy::begin_archive_work(&mut tx, id, target, "document_sealing", None)
                .await?;
            if pdf_state(&mut tx, kind, id)
                .await?
                .is_none_or(|s| s.pdf_storage_key.is_some())
            {
                return Ok(());
            }
            let result = load_document(&mut tx, kind, id).await?;
            tx.commit().await.map_err(db_err)?;
            result
        };
        let directory = if is_invoice(kind) {
            "invoices"
        } else {
            "credit-memos"
        };
        let key = format!(
            "{PRIVATE_STORAGE_PREFIX}/{legal_entity}/{directory}/{}/{}.pdf",
            doc.issue_date.year(),
            safe_filename(&doc.number),
        );
        let pdf = tokio::task::spawn_blocking(move || render(&doc))
            .await
            .map_err(render_error)??;
        let sha256 = digest(&pdf);

        // A session advisory lock spans the storage write and seal on all worker processes.
        // A worker whose lease expires must never overwrite a winner's already-sealed bytes.
        // Storage calls take place outside a SQL transaction.
        let lock = PgAdvisoryLock::new(format!("gelyan:facturx:{kind:?}:{id}"));
        let mut guard = lock
            .acquire(self.pool.acquire().await.map_err(db_err)?)
            .await
            .map_err(db_err)?;
        let result = async {
            let mut check = guard.as_mut().begin().await.map_err(db_err)?;
            crate::privacy::begin_archive_work(&mut check, id, target, "document_sealing", None)
                .await?;
            let unsealed = pdf_state(&mut check, kind, id)
                .await?
                .is_some_and(|state| state.pdf_storage_key.is_none());
            check.commit().await.map_err(db_err)?;
            if !unsealed {
                return Ok(());
            }
            self.storage.put(&key, pdf, "application/pdf").await?;
            // The seal and the P1.3a invoice-email intent are written in the SAME transaction:
            // a seal that commits always records its delivery intent; a rollback seals nothing.
            let mut tx = guard.as_mut().begin().await.map_err(db_err)?;
            crate::privacy::begin_archive_work(&mut tx, id, target, "document_sealing", None)
                .await?;
            let sealed = if is_invoice(kind) {
                sqlx::query!(
                    "UPDATE invoices SET pdf_storage_key = $1, pdf_sha256 = $2
                    WHERE id = $3 AND pdf_storage_key IS NULL AND anonymized_at IS NULL",
                    key,
                    sha256,
                    id,
                )
                .execute(&mut *tx)
                .await
            } else {
                sqlx::query!(
                    "UPDATE credit_memos SET pdf_storage_key = $1, pdf_sha256 = $2
                    WHERE id = $3 AND pdf_storage_key IS NULL AND anonymized_at IS NULL",
                    key,
                    sha256,
                    id,
                )
                .execute(&mut *tx)
                .await
            }
            .map_err(db_err)?;
            if sealed.rows_affected() == 1 && is_invoice(kind) {
                // P1.3a: the decision to mail this invoice was recorded durably at issuance
                // (`invoice_seal_notifications`); historical invoices have no row, so sealing
                // them through recovery never mails them. The row is consumed exactly once,
                // in the same transaction as the seal and the email intent.
                let pending = sqlx::query(
                    r#"SELECT i.order_id, o.customer_email, o.channel_id, o.store_id,
                              o.legal_entity_id, s.base_url AS store_base_url, n.held
                       FROM invoice_seal_notifications n
                       JOIN invoices i ON i.id = n.invoice_id
                       JOIN orders o ON o.id = i.order_id
                       JOIN stores s ON s.id = o.store_id
                       WHERE n.invoice_id = $1 AND n.consumed_at IS NULL
                       FOR UPDATE OF n"#,
                )
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;
                if let Some(order) = pending {
                    use sqlx::Row as _;
                    let email_id = crate::mail::enqueue_invoice_sealed_tx(
                        &mut tx,
                        id,
                        order.try_get("order_id").map_err(db_err)?,
                        &crate::mail::outbox::MailEventScope {
                            legal_entity_id: order.try_get("legal_entity_id").map_err(db_err)?,
                            channel_id: order.try_get("channel_id").map_err(db_err)?,
                            store_id: order.try_get("store_id").map_err(db_err)?,
                            recipient_email: order.try_get("customer_email").map_err(db_err)?,
                            origin: order.try_get("store_base_url").map_err(db_err)?,
                        },
                    )
                    .await?;
                    if let Some(email_id) = email_id
                        && order.try_get("held").map_err(db_err)?
                    {
                        crate::mail::outbox::hold_restored_tx(&mut tx, email_id).await?;
                    }
                    sqlx::query(
                        "UPDATE invoice_seal_notifications SET consumed_at = now(), email_id = $2
                         WHERE invoice_id = $1 AND consumed_at IS NULL",
                    )
                    .bind(id)
                    .bind(email_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                }
            }
            tx.commit().await.map_err(db_err)?;
            if sealed.rows_affected() == 0 {
                // Anonymization may happen while the storage write is in flight.
                self.storage.delete(&key).await?;
            }
            Ok(())
        }
        .await;
        guard.release_now().await.map_err(db_err)?;
        result
    }
}

/// Remove `accounting/` blobs that no accounting row references anymore: a render job that
/// died or dead-lettered between `storage.put` and the seal UPDATE leaves its blob orphaned.
/// Only unsealed, non-anonymized documents without an active render job are swept, under the
/// same per-document advisory lock the render handler holds across put + seal.
pub async fn sweep_orphaned_facturx_blobs(
    pool: &PgPool,
    storage: &dyn MediaStorage,
) -> Result<u64, GelyanError> {
    let candidates: Vec<(String, Uuid, Uuid, String, i32)> = sqlx::query_as(
        r#"
        SELECT 'invoice' AS kind, i.id, i.legal_entity_id, i.invoice_number AS number,
               EXTRACT(YEAR FROM (i.issued_at AT TIME ZONE COALESCE(i.seller_snapshot->>'timezone', le.timezone))::date)::int AS year
        FROM invoices i
        JOIN legal_entities le ON le.id = i.legal_entity_id
        WHERE i.pdf_storage_key IS NULL
          AND i.anonymized_at IS NULL
          AND NOT EXISTS (
              SELECT 1 FROM async_jobs j
              WHERE j.job_type = 'accounting.render_facturx_pdf'
                AND j.status IN ('pending', 'processing')
                AND j.payload->>'document_type' = 'invoice'
                AND j.payload->>'document_id' = i.id::text
          )
        UNION ALL
        SELECT 'credit_memo', c.id, c.legal_entity_id, c.credit_memo_number,
               EXTRACT(YEAR FROM (c.issued_at AT TIME ZONE COALESCE(c.seller_snapshot->>'timezone', le.timezone))::date)::int
        FROM credit_memos c
        JOIN legal_entities le ON le.id = c.legal_entity_id
        WHERE c.pdf_storage_key IS NULL
          AND c.anonymized_at IS NULL
          AND NOT EXISTS (
              SELECT 1 FROM async_jobs j
              WHERE j.job_type = 'accounting.render_facturx_pdf'
                AND j.status IN ('pending', 'processing')
                AND j.payload->>'document_type' = 'credit_memo'
                AND j.payload->>'document_id' = c.id::text
          )
        "#,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut removed = 0u64;
    for (kind, id, entity, number, year) in candidates {
        let kind = if kind == "invoice" {
            AccountingDocumentKind::Invoice
        } else {
            AccountingDocumentKind::CreditMemo
        };
        let directory = if is_invoice(kind) {
            "invoices"
        } else {
            "credit-memos"
        };
        let key = format!(
            "{PRIVATE_STORAGE_PREFIX}/{entity}/{directory}/{year}/{}.pdf",
            safe_filename(&number),
        );
        let lock = PgAdvisoryLock::new(format!("gelyan:facturx:{kind:?}:{id}"));
        let mut guard = lock
            .acquire(pool.acquire().await.map_err(db_err)?)
            .await
            .map_err(db_err)?;
        let still_unsealed = pdf_state(guard.as_mut(), kind, id)
            .await?
            .is_none_or(|state| state.pdf_storage_key.is_none());
        if still_unsealed && storage.get(&key).await?.is_some() {
            storage.delete(&key).await?;
            removed += 1;
        }
        guard.release_now().await.map_err(db_err)?;
    }
    Ok(removed)
}

pub(crate) const JOB_TYPE_ACCOUNTING_PURGE_FACTURX_PDF: &str = "accounting.purge_facturx_pdf";

pub(crate) struct FacturxPurgeHandler {
    pub pool: PgPool,
    pub storage: Arc<dyn MediaStorage>,
}

#[async_trait]
impl AsyncJobHandler for FacturxPurgeHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let RenderJob {
            document_type,
            document_id,
            ..
        } = serde_json::from_value(job.payload.clone()).map_err(render_error)?;
        let key = sqlx::query_scalar!(
            r#"
            SELECT pdf_storage_key FROM invoices WHERE id = $1 AND $2 AND anonymized_at IS NOT NULL
            UNION ALL
            SELECT pdf_storage_key FROM credit_memos WHERE id = $1 AND NOT $2 AND anonymized_at IS NOT NULL
            "#,
            document_id, is_invoice(document_type),
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?
        .flatten();
        if let Some(key) = key {
            if !key.starts_with("accounting/") {
                return Err(render_error("invalid sealed accounting storage key"));
            }
            self.storage.delete(&key).await?;
            sqlx::query("SELECT privacy_finish_facturx_purge($1, $2)")
                .bind(if is_invoice(document_type) {
                    "invoice"
                } else {
                    "credit_memo"
                })
                .bind(document_id)
                .execute(&self.pool)
                .await
                .map_err(db_err)?;
        }
        Ok(())
    }
}
