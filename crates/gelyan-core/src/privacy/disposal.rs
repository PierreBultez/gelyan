//! Bounded, replayable disposal of what is no longer needed.
//!
//! Each run, in order:
//! 1. expired exports: the object is deleted from storage FIRST, then the row is marked
//!    deleted; a failed deletion is recorded (`delete_attempts`, `delete_failure_code`) and
//!    retried on the next run, so it stays observable and never silently lost;
//! 2. ordinary purpose ended: terminal, inactive orders move to the restricted archive
//!    (`GELYAN_PRIVACY_RESTRICT_AFTER_DAYS`, at least 730 days, `0` disables);
//! 3. due records: orders, invoices and credit memos past their OWN `retention_until`,
//!    withdrawal files and privacy files past their evidence period. Every record is handled
//!    in its own transaction by a SECURITY DEFINER routine that rechecks the SQL clock,
//!    holds and the deadline under lock; a failure rolls back that record only and is
//!    retried on the next run. Sealed PDFs are purged after commit by the P1.2b job queued
//!    by the anonymisation trigger.
//!
//! The erasure journal (identifiers only) is replayed after a backup restore with
//! [`replay_journal`] before the database returns to service.

use gelyan_ext::MediaStorage;
use gelyan_types::GelyanError;
use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

use super::db_error;
use super::export::PRIVACY_STORAGE_PREFIX;

/// Minimum inactivity before an order leaves ordinary operations.
pub const MIN_RESTRICT_AFTER_DAYS: i32 = 730;
/// Default inactivity before an order leaves ordinary operations (three years).
pub const DEFAULT_RESTRICT_AFTER_DAYS: i32 = 1095;

#[derive(Debug, Clone, Copy)]
pub struct DisposalConfig {
    /// `None` disables the automatic restriction of inactive orders.
    pub restrict_after_days: Option<i32>,
    pub batch_size: i32,
}

impl Default for DisposalConfig {
    fn default() -> Self {
        Self {
            restrict_after_days: Some(DEFAULT_RESTRICT_AFTER_DAYS),
            batch_size: 100,
        }
    }
}

impl DisposalConfig {
    /// Parse `GELYAN_PRIVACY_RESTRICT_AFTER_DAYS` (`0` disables; below 730 is refused).
    pub fn from_restrict_after(raw: Option<&str>) -> Result<Self, GelyanError> {
        let restrict_after_days = match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None => Some(DEFAULT_RESTRICT_AFTER_DAYS),
            Some("0") => None,
            Some(v) => match v.parse::<i32>() {
                Ok(days) if days >= MIN_RESTRICT_AFTER_DAYS => Some(days),
                _ => {
                    return Err(GelyanError::Validation {
                        code: "invalid_config".to_owned(),
                        message: format!(
                            "GELYAN_PRIVACY_RESTRICT_AFTER_DAYS must be 0 or at least {MIN_RESTRICT_AFTER_DAYS}"
                        ),
                        fields: std::collections::BTreeMap::new(),
                    });
                }
            },
        };
        Ok(Self {
            restrict_after_days,
            ..Self::default()
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct DisposalReport {
    pub exports_deleted: u64,
    pub export_delete_failures: u64,
    pub orders_restricted: u64,
    pub orders_anonymized: u64,
    pub documents_anonymized: u64,
    pub withdrawals_disposed: u64,
    pub privacy_requests_disposed: u64,
    pub skipped: u64,
    pub failures: u64,
}

/// Delete expired export objects, then mark them deleted.
pub async fn expire_exports(
    pool: &PgPool,
    storage: Option<&dyn MediaStorage>,
    batch: i32,
    report: &mut DisposalReport,
) -> Result<(), GelyanError> {
    let due: Vec<Uuid> = sqlx::query_scalar(
        "SELECT x.id FROM privacy_exports x JOIN privacy_requests p ON p.id = x.request_id
         WHERE x.deleted_at IS NULL
           AND (x.delete_retry_at IS NULL OR x.delete_retry_at <= statement_timestamp())
           AND (x.expires_at <= statement_timestamp() OR x.revoked_at IS NOT NULL
                OR (x.ready_at IS NULL AND x.created_at <= statement_timestamp() - interval '5 minutes')
                OR p.disposed_at IS NOT NULL)
         ORDER BY COALESCE(x.delete_retry_at, x.revoked_at, x.expires_at), x.id LIMIT $1",
    )
    .bind(i64::from(batch))
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    for id in due {
        let lock = super::export::export_storage_lock(id);
        let mut guard = lock
            .acquire(pool.acquire().await.map_err(db_error)?)
            .await
            .map_err(db_error)?;
        let key: Option<String> = sqlx::query_scalar(
            "SELECT x.storage_key FROM privacy_exports x JOIN privacy_requests p ON p.id = x.request_id
             WHERE x.id = $1 AND x.deleted_at IS NULL
               AND (x.expires_at <= statement_timestamp() OR x.revoked_at IS NOT NULL
                    OR (x.ready_at IS NULL AND x.created_at <= statement_timestamp() - interval '5 minutes')
                    OR p.disposed_at IS NOT NULL)",
        )
        .bind(id)
        .fetch_optional(guard.as_mut())
        .await
        .map_err(db_error)?;
        let Some(key) = key else {
            guard.release_now().await.map_err(db_error)?;
            continue;
        };
        let outcome = match storage {
            None => Err("storage_unavailable"),
            Some(_) if !key.starts_with(&format!("{PRIVACY_STORAGE_PREFIX}/exports/")) => {
                Err("invalid_storage_key")
            }
            Some(storage) => storage.delete(&key).await.map_err(|_| {
                tracing::warn!(export_id = %id, "privacy export deletion failed");
                "storage_error"
            }),
        };
        match outcome {
            Ok(()) => {
                let marked: bool = sqlx::query_scalar("SELECT privacy_mark_export_deleted($1)")
                    .bind(id)
                    .fetch_one(guard.as_mut())
                    .await
                    .map_err(db_error)?;
                if marked {
                    report.exports_deleted += 1;
                }
            }
            Err(code) => {
                sqlx::query(
                    "UPDATE privacy_exports SET delete_attempts = delete_attempts + 1,
                            delete_failure_code = $2,
                            delete_retry_at = clock_timestamp() + interval '1 minute'
                       WHERE id = $1 AND deleted_at IS NULL",
                )
                .bind(id)
                .bind(code)
                .execute(guard.as_mut())
                .await
                .map_err(db_error)?;
                report.export_delete_failures += 1;
            }
        }
        guard.release_now().await.map_err(db_error)?;
    }
    Ok(())
}

/// Anonymise or dispose of every due record, each in its own transaction.
pub async fn dispose_due_records(
    pool: &PgPool,
    batch: i32,
    report: &mut DisposalReport,
) -> Result<(), GelyanError> {
    let due: Vec<(String, Uuid)> = sqlx::query_as("SELECT * FROM privacy_due_records($1)")
        .bind(batch)
        .fetch_all(pool)
        .await
        .map_err(db_error)?;
    // Orders before their documents: an order's own deadline is never later than theirs.
    for (kind, id) in due {
        let sql = match kind.as_str() {
            "order" => "SELECT privacy_anonymize_order($1)",
            "invoice" => "SELECT privacy_anonymize_document('invoice', $1)",
            "credit_memo" => "SELECT privacy_anonymize_document('credit_memo', $1)",
            "withdrawal" => "SELECT privacy_dispose_withdrawal($1)",
            "privacy_request" => "SELECT privacy_dispose_request($1)",
            _ => continue,
        };
        let result: Result<bool, sqlx::Error> = async {
            let mut tx = pool.begin().await?;
            let done: bool = sqlx::query_scalar(sql).bind(id).fetch_one(&mut *tx).await?;
            if done {
                sqlx::query("DELETE FROM privacy_disposal_retries WHERE record_type = $1 AND record_id = $2")
                    .bind(&kind).bind(id).execute(&mut *tx).await?;
            }
            tx.commit().await?;
            Ok(done)
        }
        .await;
        match result {
            Ok(true) => match kind.as_str() {
                "order" => report.orders_anonymized += 1,
                "invoice" | "credit_memo" => report.documents_anonymized += 1,
                "withdrawal" => report.withdrawals_disposed += 1,
                _ => report.privacy_requests_disposed += 1,
            },
            Ok(false) => {
                report.skipped += 1;
                postpone(pool, &kind, id).await?;
            }
            Err(err) => {
                // Identifiers only: the diagnostic may carry personal data.
                tracing::error!(record_type = %kind, record_id = %id,
                    error_kind = ?std::mem::discriminant(&err), "disposal of a due record failed; retried next run");
                report.failures += 1;
                postpone(pool, &kind, id).await?;
            }
        }
    }
    Ok(())
}

async fn postpone(pool: &PgPool, kind: &str, id: Uuid) -> Result<(), GelyanError> {
    sqlx::query(
        "INSERT INTO privacy_disposal_retries (record_type, record_id, retry_at)
         VALUES ($1, $2, clock_timestamp() + interval '10 minutes')
         ON CONFLICT (record_type, record_id) DO UPDATE SET retry_at = EXCLUDED.retry_at",
    )
    .bind(kind)
    .bind(id)
    .execute(pool)
    .await
    .map_err(db_error)?;
    Ok(())
}

/// One bounded disposal run.
pub async fn run_disposal(
    pool: &PgPool,
    storage: Option<&dyn MediaStorage>,
    config: DisposalConfig,
) -> Result<DisposalReport, GelyanError> {
    let mut report = DisposalReport::default();
    let batch = config.batch_size.clamp(1, 1000);
    expire_exports(pool, storage, batch, &mut report).await?;
    sqlx::query("SELECT privacy_purge_challenges($1)")
        .bind(batch)
        .execute(pool)
        .await
        .map_err(db_error)?;
    if let Some(days) = config.restrict_after_days {
        let restricted: i64 = sqlx::query_scalar("SELECT privacy_restrict_inactive_orders($1, $2)")
            .bind(days.max(MIN_RESTRICT_AFTER_DAYS))
            .bind(batch)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
        report.orders_restricted = u64::try_from(restricted).unwrap_or(0);
    }
    dispose_due_records(pool, batch, &mut report).await?;
    sqlx::query("SELECT privacy_recover_facturx_purges($1)")
        .bind(batch)
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(report)
}

/// Counts for the Admin disposal panel.
pub async fn disposal_health(pool: &PgPool) -> Result<Value, GelyanError> {
    sqlx::query_scalar("SELECT privacy_disposal_health()")
        .fetch_one(pool)
        .await
        .map_err(db_error)
}

/// One journal entry (identifiers only).
#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct JournalEntry {
    pub seq: i64,
    pub action: String,
    pub target_id: Uuid,
}

#[derive(Serialize, serde::Deserialize)]
struct JournalDocument {
    entries: Vec<JournalEntry>,
    authentication: Vec<u8>,
}

fn journal_mac(
    key: &crate::MasterKey,
    entries: &[JournalEntry],
) -> Result<Hmac<sha2::Sha256>, GelyanError> {
    let key = key.derive_key("gelyan/privacy-erasure-journal/v1");
    let mut mac =
        <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(&key).map_err(|_| journal_invalid())?;
    let payload = serde_json::to_vec(entries).map_err(|_| journal_invalid())?;
    mac.update(&payload);
    Ok(mac)
}

/// Authenticate the complete snapshot with a dedicated key derived from the deployment key.
pub fn encode_journal(
    key: &crate::MasterKey,
    entries: Vec<JournalEntry>,
) -> Result<String, GelyanError> {
    let authentication = journal_mac(key, &entries)?.finalize().into_bytes().to_vec();
    serde_json::to_string(&JournalDocument {
        entries,
        authentication,
    })
    .map_err(|_| journal_invalid())
}

/// Check the provenance and integrity of every entry before starting restore operations.
pub fn decode_journal(
    key: &crate::MasterKey,
    input: &str,
) -> Result<Vec<JournalEntry>, GelyanError> {
    let document: JournalDocument = serde_json::from_str(input).map_err(|_| journal_invalid())?;
    journal_mac(key, &document.entries)?
        .verify_slice(&document.authentication)
        .map_err(|_| journal_invalid())?;
    Ok(document.entries)
}

fn journal_invalid() -> GelyanError {
    GelyanError::Validation {
        code: "invalid_privacy_journal".to_owned(),
        message: "the erasure journal is malformed or its authentication could not be verified"
            .to_owned(),
        fields: std::collections::BTreeMap::new(),
    }
}

/// Export the complete erasure journal. Sequence values are allocated before commit.
pub async fn read_journal(pool: &PgPool) -> Result<Vec<JournalEntry>, GelyanError> {
    let rows: Vec<(i64, String, Uuid)> =
        sqlx::query_as("SELECT seq, action, target_id FROM privacy_erasure_journal ORDER BY seq")
            .fetch_all(pool)
            .await
            .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .map(|(seq, action, target_id)| JournalEntry {
            seq,
            action,
            target_id,
        })
        .collect())
}

/// Replay the complete journal on an offline restoration, including private storage.
pub async fn replay_journal(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    entries: &[JournalEntry],
) -> Result<u64, GelyanError> {
    if entries.windows(2).any(|pair| pair[0].seq >= pair[1].seq) {
        return Err(GelyanError::Conflict {
            code: "privacy_journal_out_of_order".to_owned(),
            message: "the erasure journal is not in increasing sequence order".to_owned(),
        });
    }
    let mut applied = 0;
    for entry in entries {
        if entry.action == "export_deleted" {
            let key: Option<String> =
                sqlx::query_scalar("SELECT storage_key FROM privacy_exports WHERE id = $1")
                    .bind(entry.target_id)
                    .fetch_optional(pool)
                    .await
                    .map_err(db_error)?;
            let key = key.unwrap_or_else(|| {
                format!("{PRIVACY_STORAGE_PREFIX}/exports/{}.json", entry.target_id)
            });
            storage.delete(&key).await?;
        }
        let mut tx = pool.begin().await.map_err(db_error)?;
        let changed: bool = sqlx::query_scalar("SELECT privacy_replay_journal_entry($1, $2)")
            .bind(&entry.action)
            .bind(entry.target_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        let satisfied: bool = sqlx::query_scalar("SELECT privacy_replay_satisfied($1, $2)")
            .bind(&entry.action)
            .bind(entry.target_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        if !satisfied {
            return Err(GelyanError::Conflict {
                code: "privacy_restore_incomplete".to_owned(),
                message: format!("erasure journal entry {} remains blocked", entry.seq),
            });
        }
        tx.commit().await.map_err(db_error)?;
        if entry.action == "order_restricted" {
            // The journal restores the restriction, but a backup taken before the erasure may
            // also have restored label PDFs (and orphan rows from a failed cleanup). Purge them
            // offline so reopening never exposes them; a storage failure stops the replay and
            // is retried on the next run. The function is idempotent.
            purge_restored_order_label_files(pool, storage, entry.target_id).await?;
        }
        let select_key = match entry.action.as_str() {
            "invoice_anonymized" => Some(
                "SELECT pdf_storage_key FROM invoices WHERE id = $1 AND anonymized_at IS NOT NULL",
            ),
            "credit_memo_anonymized" => Some(
                "SELECT pdf_storage_key FROM credit_memos WHERE id = $1 AND anonymized_at IS NOT NULL",
            ),
            _ => None,
        };
        if let Some(sql) = select_key {
            let key: Option<String> = sqlx::query_scalar(sql)
                .bind(entry.target_id)
                .fetch_optional(pool)
                .await
                .map_err(db_error)?
                .flatten();
            if let Some(key) = key {
                storage.delete(&key).await?;
            }
        }
        if changed {
            applied += 1;
        }
    }
    Ok(applied)
}

/// Delete every private label object of an order restored from a backup, then clear the label
/// keys and orphan rows. A missing object is already satisfied; a storage error propagates so
/// the replay cannot report success while a PDF may remain on disk.
async fn purge_restored_order_label_files(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    order_id: Uuid,
) -> Result<u64, GelyanError> {
    let labels: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT l.id, l.label_storage_key
           FROM shipment_labels l
           JOIN shipments s ON s.id = l.shipment_id
          WHERE s.order_id = $1 AND l.label_storage_key IS NOT NULL
          ORDER BY l.id",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    let orphan_keys: Vec<String> = sqlx::query_scalar(
        "SELECT o.storage_key
           FROM label_orphan_files o
           JOIN shipment_labels l ON l.id = o.label_id
           JOIN shipments s ON s.id = l.shipment_id
          WHERE s.order_id = $1
          ORDER BY o.storage_key",
    )
    .bind(order_id)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;

    let mut keys = BTreeSet::new();
    for (_, key) in &labels {
        if !key.starts_with("shipping-labels/") {
            return Err(GelyanError::Internal {
                message: "restored label key is outside the private label prefix".to_owned(),
            });
        }
        keys.insert(key.clone());
    }
    for key in &orphan_keys {
        if !key.starts_with("shipping-labels/") {
            return Err(GelyanError::Internal {
                message: "restored orphan label key is outside the private label prefix".to_owned(),
            });
        }
        keys.insert(key.clone());
    }

    let mut deleted = 0_u64;
    for key in &keys {
        storage.delete(key).await?;
        deleted += 1;
    }

    let mut tx = pool.begin().await.map_err(db_error)?;
    for (label_id, key) in &labels {
        sqlx::query(
            "UPDATE shipment_labels
                SET label_storage_key = NULL, file_deleted_at = COALESCE(file_deleted_at, now()),
                    updated_at = now()
              WHERE id = $1 AND label_storage_key = $2",
        )
        .bind(label_id)
        .bind(key)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    if !orphan_keys.is_empty() {
        sqlx::query("DELETE FROM label_orphan_files WHERE storage_key = ANY($1)")
            .bind(&orphan_keys)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_authentication_detects_an_entry_removed_before_restore() {
        let key = crate::MasterKey::generate();
        let entries = vec![JournalEntry {
            seq: 1,
            action: "customer_erased".to_owned(),
            target_id: Uuid::now_v7(),
        }];
        let signed = encode_journal(&key, entries.clone()).unwrap();
        assert_eq!(decode_journal(&key, &signed).unwrap(), entries);
        assert!(decode_journal(&crate::MasterKey::generate(), &signed).is_err());
        let mut modified: JournalDocument = serde_json::from_str(&signed).unwrap();
        modified.entries.clear();
        assert!(decode_journal(&key, &serde_json::to_string(&modified).unwrap()).is_err());
    }

    #[test]
    fn restriction_window_is_bounded() {
        assert_eq!(
            DisposalConfig::from_restrict_after(None)
                .map(|c| c.restrict_after_days)
                .ok(),
            Some(Some(DEFAULT_RESTRICT_AFTER_DAYS))
        );
        assert_eq!(
            DisposalConfig::from_restrict_after(Some("0"))
                .map(|c| c.restrict_after_days)
                .ok(),
            Some(None)
        );
        assert!(DisposalConfig::from_restrict_after(Some("30")).is_err());
        assert!(DisposalConfig::from_restrict_after(Some("abc")).is_err());
        assert_eq!(
            DisposalConfig::from_restrict_after(Some("800"))
                .map(|c| c.restrict_after_days)
                .ok(),
            Some(Some(800))
        );
    }
}
