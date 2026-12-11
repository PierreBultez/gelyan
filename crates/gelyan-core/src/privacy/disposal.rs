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
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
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
    let due: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT x.id, x.storage_key FROM privacy_exports x JOIN privacy_requests p ON p.id = x.request_id
         WHERE x.deleted_at IS NULL
           AND (x.expires_at <= statement_timestamp() OR p.disposed_at IS NOT NULL)
         ORDER BY x.expires_at, x.id LIMIT $1",
    )
    .bind(i64::from(batch))
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    for (id, key) in due {
        let outcome = match storage {
            None => Err("storage_unavailable"),
            Some(_) if !key.starts_with(&format!("{PRIVACY_STORAGE_PREFIX}/exports/")) => {
                Err("invalid_storage_key")
            }
            Some(storage) => storage.delete(&key).await.map_err(|err| {
                tracing::warn!(export_id = %id, error = %err, "privacy export deletion failed");
                "storage_error"
            }),
        };
        match outcome {
            Ok(()) => {
                let marked: bool = sqlx::query_scalar("SELECT privacy_mark_export_deleted($1)")
                    .bind(id)
                    .fetch_one(pool)
                    .await
                    .map_err(db_error)?;
                if marked {
                    report.exports_deleted += 1;
                }
            }
            Err(code) => {
                sqlx::query(
                    "UPDATE privacy_exports SET delete_attempts = delete_attempts + 1,
                            delete_failure_code = $2 WHERE id = $1 AND deleted_at IS NULL",
                )
                .bind(id)
                .bind(code)
                .execute(pool)
                .await
                .map_err(db_error)?;
                report.export_delete_failures += 1;
            }
        }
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
            Ok(false) => report.skipped += 1,
            Err(err) => {
                // Identifiers only: the diagnostic may carry personal data.
                tracing::error!(record_type = %kind, record_id = %id,
                    error_kind = ?std::mem::discriminant(&err), "disposal of a due record failed; retried next run");
                report.failures += 1;
            }
        }
    }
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

/// Export the erasure journal from `after_seq` (kept outside the database backups).
pub async fn read_journal(pool: &PgPool, after_seq: i64) -> Result<Vec<JournalEntry>, GelyanError> {
    let rows: Vec<(i64, String, Uuid)> = sqlx::query_as(
        "SELECT seq, action, target_id FROM privacy_erasure_journal WHERE seq > $1 ORDER BY seq",
    )
    .bind(after_seq)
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

/// Replay a journal exported before the restore point, in order, each entry in its own
/// transaction. Idempotent: entries already reflected are no-ops.
pub async fn replay_journal(pool: &PgPool, entries: &[JournalEntry]) -> Result<u64, GelyanError> {
    let mut applied = 0;
    for entry in entries {
        let mut tx = pool.begin().await.map_err(db_error)?;
        let changed: bool = sqlx::query_scalar("SELECT privacy_replay_journal_entry($1, $2)")
            .bind(&entry.action)
            .bind(entry.target_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        if changed {
            applied += 1;
        }
    }
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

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
