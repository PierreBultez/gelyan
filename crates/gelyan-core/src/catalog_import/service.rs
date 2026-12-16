//! Admin operations on imports (`product-csv-import.md` §2, §8). Every status change is a
//! conditional `UPDATE … WHERE status = …` (the database trigger refuses illegal
//! transitions as well), and the job it starts is enqueued in the same transaction.

use std::collections::BTreeMap;
use std::path::PathBuf;

use gelyan_types::GelyanError;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use super::context::ImportContext;
use super::files::{self, ImportFileStore};
use super::model::{
    CATALOG_IMPORT_QUEUE, CatalogImportView, IMPORT_FILE_RETENTION_DAYS, ImportCheckpoint,
    ImportCounts, ImportMappings, ImportOptions, ImportStatus,
    JOB_TYPE_CATALOG_IMPORT_ANALYSE_CHECK, JOB_TYPE_CATALOG_IMPORT_APPLY, MappingKind,
    MappingNeeds,
};
use super::report::{ReportEntry, ReportFilter, ReportPage, read_report_page, write_report_csv};
use super::runner::job_payload;
use crate::invoicing::db_err;
use crate::worker::enqueue_async_job_on;

/// Highest number of allowed errors an operator can set.
pub const MAX_ALLOWED_ERRORS: u32 = 100_000;

fn state_conflict(message: &str) -> GelyanError {
    GelyanError::Conflict {
        code: "import_state_conflict".to_owned(),
        message: message.to_owned(),
    }
}

fn already_running() -> GelyanError {
    GelyanError::Conflict {
        code: "import_already_running".to_owned(),
        message: "another catalog import is already open; finish or cancel it first".to_owned(),
    }
}

fn is_single_open_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db)
        if db.code().as_deref() == Some("23505")
            && db.constraint() == Some("idx_catalog_imports_single_open"))
}

/// Refuse a new upload while another import is open (before streaming gigabytes for nothing).
pub async fn ensure_no_open_import(pool: &PgPool) -> Result<(), GelyanError> {
    let open: bool = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM catalog_imports
            WHERE status IN ('uploaded','analysing','awaiting_mapping','checking','checked','importing')
        ) AS "open!"
        "#
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    if open { Err(already_running()) } else { Ok(()) }
}

/// A failed [`register_import`].
#[derive(Debug)]
pub struct RegisterImportError {
    pub error: GelyanError,
    /// The row certainly does not exist (the transaction never reached its COMMIT): the
    /// caller may delete the uploaded files. When `false` the row may exist, or may still be
    /// committing on the server after a lost connection: the files stay, and the orphan sweep
    /// removes them after a day if no row ever appears (P14D-064).
    pub certainly_unregistered: bool,
}

/// Record an uploaded import (files already streamed to its private folder) and start the
/// analysis.
pub async fn register_import(
    pool: &PgPool,
    id: Uuid,
    admin_id: Option<Uuid>,
    csv_bytes: u64,
    zip_bytes: Option<u64>,
) -> Result<CatalogImportView, RegisterImportError> {
    let before_commit = |error: GelyanError| RegisterImportError {
        error,
        certainly_unregistered: true,
    };
    let mut tx = pool.begin().await.map_err(db_err).map_err(before_commit)?;
    let inserted = sqlx::query!(
        r#"
        INSERT INTO catalog_imports (
            id, csv_storage_key, csv_bytes, images_storage_key, images_bytes, created_by_admin_id
        )
        VALUES ($1, $2, $3, $4, $5, $6)
        "#,
        id,
        ImportFileStore::storage_key(id, files::CSV_FILE),
        i64::try_from(csv_bytes).unwrap_or(i64::MAX),
        zip_bytes.map(|_| ImportFileStore::storage_key(id, files::ZIP_FILE)),
        zip_bytes.map(|b| i64::try_from(b).unwrap_or(i64::MAX)),
        admin_id,
    )
    .execute(&mut *tx)
    .await;
    if let Err(err) = inserted {
        return Err(before_commit(if is_single_open_violation(&err) {
            already_running()
        } else {
            db_err(err)
        }));
    }
    enqueue_async_job_on(
        &mut tx,
        CATALOG_IMPORT_QUEUE,
        JOB_TYPE_CATALOG_IMPORT_ANALYSE_CHECK,
        &job_payload(id),
        3,
    )
    .await
    .map_err(before_commit)?;
    // From the COMMIT on, a failure no longer proves the row is absent: a new connection may
    // not see it yet while the server finishes the transaction.
    let after_commit = |error: GelyanError| RegisterImportError {
        error,
        certainly_unregistered: false,
    };
    tx.commit().await.map_err(db_err).map_err(after_commit)?;
    get_import(pool, id).await.map_err(after_commit)
}

/// Imports, newest first.
pub async fn list_imports(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> Result<(Vec<CatalogImportView>, i64), GelyanError> {
    let total: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM catalog_imports"#)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
    let ids: Vec<Uuid> = sqlx::query_scalar!(
        "SELECT id FROM catalog_imports ORDER BY created_at DESC, id DESC LIMIT $1 OFFSET $2",
        limit.clamp(1, 100),
        offset.max(0),
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        out.push(get_import(pool, id).await?);
    }
    Ok((out, total))
}

/// One import.
pub async fn get_import(pool: &PgPool, id: Uuid) -> Result<CatalogImportView, GelyanError> {
    let r = sqlx::query!(
        r#"
        SELECT ci.id, ci.status, ci.csv_bytes, ci.images_bytes, ci.options, ci.mappings,
               ci.mapping_needs, ci.counts, ci.preview, ci.report_storage_key, ci.checkpoint,
               ci.failure_code, ci.created_by_admin_id, ci.created_at, ci.updated_at,
               ci.finished_at, ci.files_deleted_at,
               NULLIF(btrim(concat_ws(' ', au.first_name, au.last_name)), '') AS created_by_name
        FROM catalog_imports ci
        LEFT JOIN admin_users au ON au.id = ci.created_by_admin_id
        WHERE ci.id = $1
        "#,
        id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("catalog import {id}"),
    })?;
    let status = ImportStatus::parse(&r.status)?;
    let checkpoint: Option<ImportCheckpoint> =
        r.checkpoint.and_then(|c| serde_json::from_value(c).ok());
    let files_present = r.files_deleted_at.is_none();
    Ok(CatalogImportView {
        id: r.id,
        status,
        csv_bytes: r.csv_bytes,
        images_bytes: r.images_bytes,
        options: serde_json::from_value(r.options).unwrap_or_default(),
        mappings: serde_json::from_value(r.mappings).unwrap_or_default(),
        mapping_needs: serde_json::from_value(r.mapping_needs).unwrap_or_default(),
        counts: serde_json::from_value(r.counts).unwrap_or_default(),
        preview: serde_json::from_value(r.preview).unwrap_or_default(),
        has_report: files_present
            && matches!(
                status,
                ImportStatus::Checked
                    | ImportStatus::Importing
                    | ImportStatus::Completed
                    | ImportStatus::CompletedWithErrors
                    | ImportStatus::Failed
                    | ImportStatus::Canceled
            ),
        can_resume: status == ImportStatus::Failed && checkpoint.is_some() && files_present,
        failure_code: r.failure_code,
        created_by_admin_id: r.created_by_admin_id,
        created_by_name: r.created_by_name,
        created_at: r.created_at,
        updated_at: r.updated_at,
        finished_at: r.finished_at,
        files_deleted_at: r.files_deleted_at,
        created_products: checkpoint.map(|c| c.created_sample).unwrap_or_default(),
    })
}

/// Save the mappings and options and run the check again (`awaiting_mapping | checked →
/// checking`). Every value found by the analysis must have a mapping.
pub async fn update_mappings(
    pool: &PgPool,
    id: Uuid,
    mappings: &ImportMappings,
    options: &ImportOptions,
) -> Result<CatalogImportView, GelyanError> {
    let row = sqlx::query!(
        "SELECT status, mapping_needs FROM catalog_imports WHERE id = $1",
        id
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("catalog import {id}"),
    })?;
    let status = ImportStatus::parse(&row.status)?;
    if !matches!(
        status,
        ImportStatus::AwaitingMapping | ImportStatus::Checked
    ) {
        return Err(state_conflict(
            "mappings can be changed only while the import waits for them or after the check",
        ));
    }
    if options.allowed_errors > MAX_ALLOWED_ERRORS {
        let mut fields = BTreeMap::new();
        fields.insert(
            "options.allowed_errors".to_owned(),
            vec![format!("must be at most {MAX_ALLOWED_ERRORS}")],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid import options".to_owned(),
            fields,
        });
    }
    let needs: MappingNeeds = serde_json::from_value(row.mapping_needs).unwrap_or_default();
    let ctx = ImportContext::load(pool).await?;
    let missing = ctx.missing_mappings(&needs, mappings);
    if !missing.is_empty() {
        let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (kind, value) in missing {
            fields
                .entry(format!("mappings.{}", kind.as_str()))
                .or_default()
                .push(value);
        }
        return Err(GelyanError::Validation {
            code: "mapping_missing".to_owned(),
            message: "every value found in the file needs a mapping".to_owned(),
            fields,
        });
    }
    // Keep only the values of this file.
    let mut kept = ImportMappings::default();
    for kind in MappingKind::ALL {
        for value in needs.values(kind).keys() {
            match kind {
                MappingKind::Website => {
                    if let Some(t) = mappings.website.get(value) {
                        kept.website.insert(value.clone(), *t);
                    }
                }
                MappingKind::StoreView => {
                    if let Some(t) = mappings.store_view.get(value) {
                        kept.store_view.insert(value.clone(), *t);
                    }
                }
                MappingKind::CategoryRoot => {
                    if let Some(t) = mappings.category_root.get(value) {
                        kept.category_root.insert(value.clone(), *t);
                    }
                }
                MappingKind::TaxClass => {
                    if let Some(t) = mappings.tax_class.get(value) {
                        kept.tax_class.insert(value.clone(), *t);
                    }
                }
                MappingKind::AttributeSet => {
                    if let Some(t) = mappings.attribute_set.get(value) {
                        kept.attribute_set.insert(value.clone(), *t);
                    }
                }
            }
        }
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    let moved = sqlx::query!(
        r#"
        UPDATE catalog_imports
        SET status = 'checking', mappings = $3, options = $4, preview = '[]'::jsonb
        WHERE id = $1 AND status = $2
        "#,
        id,
        status.as_str(),
        serde_json::to_value(&kept).map_err(ser_err)?,
        serde_json::to_value(options).map_err(ser_err)?,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    if moved.rows_affected() != 1 {
        return Err(state_conflict("the import changed state; reload it"));
    }
    // Remember the mappings for the next import (§4).
    for kind in MappingKind::ALL {
        let entries: Vec<(String, Option<Uuid>)> = match kind {
            MappingKind::Website => kept
                .website
                .iter()
                .map(|(k, v)| (k.clone(), Some(*v)))
                .collect(),
            MappingKind::StoreView => kept
                .store_view
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            MappingKind::CategoryRoot => kept
                .category_root
                .iter()
                .map(|(k, v)| (k.clone(), Some(*v)))
                .collect(),
            MappingKind::TaxClass => kept
                .tax_class
                .iter()
                .map(|(k, v)| (k.clone(), Some(*v)))
                .collect(),
            MappingKind::AttributeSet => kept
                .attribute_set
                .iter()
                .map(|(k, v)| (k.clone(), Some(*v)))
                .collect(),
        };
        for (value, target) in entries {
            if value.is_empty() || value.chars().count() > 255 {
                continue;
            }
            sqlx::query!(
                r#"
                INSERT INTO catalog_import_mappings (source_kind, source_value, target_id)
                VALUES ($1, $2, $3)
                ON CONFLICT (source_kind, source_value)
                DO UPDATE SET target_id = EXCLUDED.target_id, updated_at = now()
                "#,
                kind.as_str(),
                value,
                target,
            )
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
    }
    enqueue_async_job_on(
        &mut tx,
        CATALOG_IMPORT_QUEUE,
        JOB_TYPE_CATALOG_IMPORT_ANALYSE_CHECK,
        &job_payload(id),
        3,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;
    get_import(pool, id).await
}

/// « Importer » (`checked → importing`), allowed only when the check allows it.
pub async fn apply_import(pool: &PgPool, id: Uuid) -> Result<CatalogImportView, GelyanError> {
    let row = sqlx::query!(
        "SELECT status, counts FROM catalog_imports WHERE id = $1",
        id
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("catalog import {id}"),
    })?;
    let counts: ImportCounts = serde_json::from_value(row.counts).unwrap_or_default();
    if row.status != ImportStatus::Checked.as_str() {
        return Err(state_conflict("only a checked import can be applied"));
    }
    if !counts.can_apply {
        return Err(state_conflict(
            "the check found more errors than allowed; fix the file or the options first",
        ));
    }
    let fresh = ImportCounts {
        rows: counts.rows,
        skus: counts.skus,
        configurable_parents: counts.configurable_parents,
        can_apply: true,
        ..ImportCounts::default()
    };
    let mut tx = pool.begin().await.map_err(db_err)?;
    let moved = sqlx::query!(
        r#"
        UPDATE catalog_imports
        SET status = 'importing', counts = $2, checkpoint = NULL, failure_code = NULL
        WHERE id = $1 AND status = 'checked'
        "#,
        id,
        serde_json::to_value(&fresh).map_err(ser_err)?,
    )
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    if moved.rows_affected() != 1 {
        return Err(state_conflict("the import changed state; reload it"));
    }
    enqueue_async_job_on(
        &mut tx,
        CATALOG_IMPORT_QUEUE,
        JOB_TYPE_CATALOG_IMPORT_APPLY,
        &job_payload(id),
        3,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;
    get_import(pool, id).await
}

/// Resume a failed import from its last committed batch (`failed → importing`).
pub async fn resume_import(pool: &PgPool, id: Uuid) -> Result<CatalogImportView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let moved = sqlx::query!(
        r#"
        UPDATE catalog_imports
        SET status = 'importing', finished_at = NULL, failure_code = NULL
        WHERE id = $1 AND status = 'failed' AND checkpoint IS NOT NULL
          AND files_deleted_at IS NULL
        "#,
        id,
    )
    .execute(&mut *tx)
    .await;
    let moved = match moved {
        Ok(m) => m,
        Err(err) if is_single_open_violation(&err) => return Err(already_running()),
        Err(err) => return Err(db_err(err)),
    };
    if moved.rows_affected() != 1 {
        let exists: bool = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT 1 FROM catalog_imports WHERE id = $1) AS "e!""#,
            id
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        return Err(if exists {
            state_conflict("only a failed import that committed at least one batch can be resumed")
        } else {
            GelyanError::NotFound {
                resource: format!("catalog import {id}"),
            }
        });
    }
    enqueue_async_job_on(
        &mut tx,
        CATALOG_IMPORT_QUEUE,
        JOB_TYPE_CATALOG_IMPORT_APPLY,
        &job_payload(id),
        3,
    )
    .await?;
    tx.commit().await.map_err(db_err)?;
    get_import(pool, id).await
}

/// Cancel an import (before `importing`, or between two batches: the running batch is rolled
/// back by its own checkpoint update).
pub async fn cancel_import(pool: &PgPool, id: Uuid) -> Result<CatalogImportView, GelyanError> {
    let moved = sqlx::query!(
        r#"
        UPDATE catalog_imports
        SET status = 'canceled', finished_at = now(), lease_owner = NULL, lease_expires_at = NULL
        WHERE id = $1
          AND status IN ('uploaded','analysing','awaiting_mapping','checking','checked','importing')
        "#,
        id,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;
    if moved.rows_affected() != 1 {
        // 404 for an unknown id, 409 for a finished import.
        get_import(pool, id).await?;
        return Err(state_conflict("this import is already finished"));
    }
    get_import(pool, id).await
}

/// Status, grouped entries, whether the files are still there, and the committed length of
/// `report.jsonl` when an apply run has a checkpoint.
async fn grouped_entries(
    pool: &PgPool,
    store: &ImportFileStore,
    id: Uuid,
) -> Result<(ImportStatus, Vec<ReportEntry>, bool, Option<u64>), GelyanError> {
    let r = sqlx::query!(
        "SELECT status, checkpoint, files_deleted_at FROM catalog_imports WHERE id = $1",
        id
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("catalog import {id}"),
    })?;
    let status = ImportStatus::parse(&r.status)?;
    let checkpoint: Option<ImportCheckpoint> =
        r.checkpoint.and_then(|c| serde_json::from_value(c).ok());
    // Once an apply run has a checkpoint, it is the committed truth: `grouped.json` may still
    // hold the check's groups after a failure or a cancel (P14D-019).
    let (grouped, committed) = match checkpoint {
        Some(c) => (c.grouped, Some(c.report_offset)),
        None => match tokio::fs::read(store.file(id, files::GROUPED_FILE)).await {
            Ok(raw) => (serde_json::from_slice(&raw).unwrap_or_default(), None),
            Err(_) => (Vec::new(), None),
        },
    };
    Ok((status, grouped, r.files_deleted_at.is_none(), committed))
}

fn report_gone() -> GelyanError {
    GelyanError::NotFound {
        resource: "catalog import report".to_owned(),
    }
}

/// A page of the report for the Admin table, filtered by severity.
pub async fn report_entries(
    pool: &PgPool,
    store: &ImportFileStore,
    id: Uuid,
    filter: ReportFilter,
) -> Result<ReportPage, GelyanError> {
    let (_, grouped, present, committed) = grouped_entries(pool, store, id).await?;
    if !present {
        return Err(report_gone());
    }
    let jsonl = store.file(id, files::REPORT_JSONL_FILE);
    let filter = ReportFilter {
        limit: filter.limit.clamp(1, 500),
        ..filter
    };
    tokio::task::spawn_blocking(move || read_report_page(&jsonl, &grouped, filter, committed))
        .await
        .map_err(|e| GelyanError::Internal {
            message: format!("report task failed: {e}"),
        })?
}

/// The downloadable report file.
#[derive(Debug)]
pub struct ReportDownload {
    pub path: PathBuf,
    /// Written for this request only: the caller deletes it once it has opened it.
    pub temporary: bool,
}

/// The downloadable report: the final `report.csv`, or a copy written for this request while
/// the import is not finished (a unique name, so concurrent downloads never share a file).
pub async fn report_csv_file(
    pool: &PgPool,
    store: &ImportFileStore,
    id: Uuid,
) -> Result<ReportDownload, GelyanError> {
    let (status, grouped, present, committed) = grouped_entries(pool, store, id).await?;
    if !present {
        return Err(report_gone());
    }
    let jsonl = store.file(id, files::REPORT_JSONL_FILE);
    let final_csv = store.file(id, files::REPORT_CSV_FILE);
    if status.is_final() && status != ImportStatus::Failed && final_csv.exists() {
        return Ok(ReportDownload {
            path: final_csv,
            temporary: false,
        });
    }
    let out = store.file(id, &format!("report-download-{}.csv", Uuid::now_v7()));
    let target = out.clone();
    tokio::task::spawn_blocking(move || write_report_csv(&jsonl, &grouped, &target, committed))
        .await
        .map_err(|e| GelyanError::Internal {
            message: format!("report task failed: {e}"),
        })??;
    Ok(ReportDownload {
        path: out,
        temporary: true,
    })
}

/// Housekeeping (§2): delete the files of imports finished more than 30 days ago and record
/// `files_deleted_at`. Returns the number of imports cleaned.
pub async fn purge_expired_import_files(
    pool: &PgPool,
    store: &ImportFileStore,
) -> Result<u64, GelyanError> {
    // Reserve first, delete after: once `files_deleted_at` is set a resume is refused, so a
    // failed import cannot be resumed while its files are being removed (P14D-017). A
    // deletion that fails is retried by the orphan sweep below.
    let due: Vec<Uuid> = sqlx::query_scalar!(
        r#"
        UPDATE catalog_imports SET files_deleted_at = now()
        WHERE id IN (
            SELECT id FROM catalog_imports
            WHERE files_deleted_at IS NULL AND finished_at IS NOT NULL
              AND finished_at < now() - make_interval(days => $1)
            ORDER BY finished_at
            LIMIT 100
            FOR UPDATE SKIP LOCKED
        )
          AND files_deleted_at IS NULL AND finished_at IS NOT NULL
          AND finished_at < now() - make_interval(days => $1)
        RETURNING id
        "#,
        i32::try_from(IMPORT_FILE_RETENTION_DAYS).unwrap_or(30),
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut cleaned = 0;
    for id in due {
        if let Err(err) = store.delete_import(id).await {
            tracing::warn!(import_id = %id, error = %err, "catalog import files not deleted; retried later");
            continue;
        }
        cleaned += 1;
    }
    cleaned += purge_orphan_import_dirs(pool, store).await?;
    if cleaned > 0 {
        tracing::info!(cleaned, "catalog import files purged");
    }
    Ok(cleaned)
}

/// Upload folders untouched for this long with no import row are abandoned uploads.
pub const ORPHAN_UPLOAD_HOURS: u64 = 24;

/// Delete upload folders that never got a database row (client disconnected mid-upload,
/// crash between the upload and its registration) once they are a day old, and folders whose
/// purge was recorded but whose deletion failed.
async fn purge_orphan_import_dirs(
    pool: &PgPool,
    store: &ImportFileStore,
) -> Result<u64, GelyanError> {
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(ORPHAN_UPLOAD_HOURS * 3600))
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let stale = store.stale_import_dirs(cutoff).await?;
    if stale.is_empty() {
        return Ok(0);
    }
    // Folders still in use: an import row whose files are not purged. A folder with no row,
    // or whose row records the files as deleted (an earlier deletion failed), goes.
    let known: Vec<Uuid> = sqlx::query_scalar!(
        "SELECT id FROM catalog_imports WHERE id = ANY($1) AND files_deleted_at IS NULL",
        &stale
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut removed = 0;
    for id in stale.into_iter().filter(|id| !known.contains(id)) {
        store.delete_import(id).await?;
        removed += 1;
    }
    Ok(removed)
}

fn ser_err(e: serde_json::Error) -> GelyanError {
    GelyanError::Internal {
        message: format!("catalog import serialization failed: {e}"),
    }
}

/// Clock helper kept for tests that age an import.
#[must_use]
pub fn retention_cutoff(now: OffsetDateTime) -> OffsetDateTime {
    now - time::Duration::days(IMPORT_FILE_RETENTION_DAYS)
}
