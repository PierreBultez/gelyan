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
    let (Some(key), Some(sha256)) = (state.pdf_storage_key, state.pdf_sha256) else {
        return Err(GelyanError::Conflict {
            code: "pdf_not_ready".to_owned(),
            message: "The Factur-X PDF is still being rendered".to_owned(),
        });
    };
    if !key.starts_with("accounting/") {
        return Err(render_error("invalid sealed accounting storage key"));
    }
    let bytes = storage
        .get(&key)
        .await?
        .ok_or_else(|| render_error("sealed PDF is missing"))?;
    if digest(&bytes) != sha256 {
        return Err(render_error(
            "sealed PDF failed its SHA-256 integrity check",
        ));
    }
    Ok(PrivatePdf {
        filename: format!("{}.pdf", safe_filename(&state.number)),
        sha256,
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
    /// P1.3a: only live-issued invoices (`issue_invoice_in_tx`) set this; recovery jobs never
    /// mail historical invoices when they seal them.
    #[serde(default)]
    notify_on_seal: bool,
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
            notify_on_seal,
        } = serde_json::from_value(job.payload.clone()).map_err(render_error)?;
        {
            let mut conn = self.pool.acquire().await.map_err(db_err)?;
            if pdf_state(&mut conn, kind, id)
                .await?
                .is_none_or(|s| s.pdf_storage_key.is_some())
            {
                return Ok(());
            }
        }

        let (doc, legal_entity) = load_document(&self.pool, kind, id).await?;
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
            if pdf_state(guard.as_mut(), kind, id)
                .await?
                .is_none_or(|state| state.pdf_storage_key.is_some())
            {
                return Ok(());
            }
            self.storage.put(&key, pdf, "application/pdf").await?;
            // The seal and the P1.3a invoice-email intent are written in the SAME transaction:
            // a seal that commits always records its delivery intent; a rollback seals nothing.
            let mut tx = guard.as_mut().begin().await.map_err(db_err)?;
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
            if sealed.rows_affected() == 1 && notify_on_seal && is_invoice(kind) {
                // Live-issued invoice: enqueue the email intent (sealed PDF attachment) in the
                // same transaction as the seal. Recovery seals never set `notify_on_seal`.
                let order = sqlx::query!(
                    r#"SELECT i.order_id, o.customer_email, o.channel_id, o.store_id,
                              o.legal_entity_id, s.base_url AS store_base_url
                       FROM invoices i
                       JOIN orders o ON o.id = i.order_id
                       JOIN stores s ON s.id = o.store_id
                       WHERE i.id = $1"#,
                    id,
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_err)?;
                if let Some(order) = order {
                    crate::mail::enqueue_invoice_sealed_tx(
                        &mut tx,
                        id,
                        order.order_id,
                        &crate::mail::outbox::MailEventScope {
                            legal_entity_id: order.legal_entity_id,
                            channel_id: order.channel_id,
                            store_id: order.store_id,
                            recipient_email: order.customer_email.clone(),
                            origin: order.store_base_url.clone(),
                        },
                    )
                    .await?;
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
            notify_on_seal: _,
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
        }
        Ok(())
    }
}
